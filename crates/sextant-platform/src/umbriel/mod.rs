//! Typed client for the Umbriel compositor's IPC socket.
//!
//! The protocol is newline-delimited JSON over a UNIX socket
//! (`$UMBRIEL_SOCKET`, else `$XDG_RUNTIME_DIR/umbriel-$WAYLAND_DISPLAY.sock`).
//! Each connection answers one request with `{"ok": ...}` or `{"err": "..."}`.
//! A `{"cmd":"subscribe","events":[...]}` request is not acknowledged;
//! instead the connection immediately streams one full snapshot per family
//! as `{"event":"<family>","data":...}` and a new snapshot on every change.
//!
//! ```no_run
//! use sextant_platform::umbriel::{EventFamily, UmbrielClient, UmbrielEvent};
//!
//! let Some(umbriel) = UmbrielClient::detect() else { return Ok(()) };
//! if let Some(window) = umbriel.focused_window()? {
//!     println!("{} at {},{} {}x{} on {}", window.app_id, window.x, window.y, window.w, window.h, window.output);
//! }
//! let mut events = umbriel.subscribe(&[EventFamily::Windows])?;
//! while let Some(event) = events.next_event()? {
//!     if let UmbrielEvent::Windows(windows) = event {
//!         println!("{} windows", windows.len());
//!     }
//! }
//! # Ok::<(), sextant_platform::Error>(())
//! ```

mod config;

use std::io::{BufRead, BufReader, Write};
#[cfg(unix)]
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Map, Value, json};

pub use config::{ConfigRequest, FallbackKeybind, ShortcutOverride, generate_config};

use crate::error::{Error, Result};

/// The IPC connection: a Unix socket. Umbriel is a Linux compositor, so on
/// Windows there is no connection type and every request fails with
/// [`Error::Unsupported`] before anything is sent.
#[cfg(unix)]
type Stream = UnixStream;
#[cfg(windows)]
type Stream = NoSocket;

/// Stands in for the Unix socket on Windows; it has no values.
#[cfg(windows)]
#[derive(Debug)]
enum NoSocket {}

#[cfg(windows)]
impl NoSocket {
    fn set_read_timeout(&self, _: Option<Duration>) -> std::io::Result<()> {
        match *self {}
    }
    fn set_write_timeout(&self, _: Option<Duration>) -> std::io::Result<()> {
        match *self {}
    }
}

#[cfg(windows)]
impl std::io::Read for NoSocket {
    fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
        match *self {}
    }
}

#[cfg(windows)]
impl Write for NoSocket {
    fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
        match *self {}
    }
    fn flush(&mut self) -> std::io::Result<()> {
        match *self {}
    }
}

/// The socket path Umbriel's documentation prescribes, whether or not it exists.
pub fn socket_path() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("UMBRIEL_SOCKET").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(path));
    }
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty())?;
    let display = std::env::var("WAYLAND_DISPLAY")
        .ok()
        .filter(|v| !v.is_empty())?;
    // WAYLAND_DISPLAY may be an absolute path; the socket is named after its last component.
    let display = Path::new(&display)
        .file_name()?
        .to_string_lossy()
        .into_owned();
    Some(PathBuf::from(runtime).join(format!("umbriel-{display}.sock")))
}

/// One `windows` listing entry (also the `focused-window` reply).
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Window {
    /// Stable window identifier (`ext-foreign-toplevel` identifier).
    pub id: String,
    /// Workspace id, empty for scratchpad windows.
    pub workspace: String,
    /// Scratchpad name, empty outside scratchpads.
    pub scratchpad: String,
    /// Seat-global activation: this is the window with keyboard focus.
    pub active: bool,
    /// Workspace-local remembered focus (not "has keyboard focus").
    pub focused: bool,
    /// Application id (X11 class for XWayland windows).
    pub app_id: String,
    /// Window title.
    pub title: String,
    /// Outside the tiled layout.
    pub floating: bool,
    /// Real fullscreen: covers the whole output.
    pub fullscreen: bool,
    /// Told it is fullscreen while keeping its tile.
    pub windowed_fullscreen: bool,
    /// Maximized.
    pub maximized: bool,
    /// Pinned above other windows.
    pub pinned: bool,
    /// On the active workspace and not hidden.
    pub visible: bool,
    /// Hidden by minimize.
    pub minimized: bool,
    /// Demands attention.
    pub urgent: bool,
    /// XWayland window.
    pub xwayland: bool,
    /// Process id, `-1` when unknown.
    pub pid: i64,
    /// Output (connector) name.
    pub output: String,
    /// Parent window id, or empty.
    pub parent: String,
    /// Left edge in layout coordinates.
    pub x: i32,
    /// Top edge in layout coordinates.
    pub y: i32,
    /// Width of the window's content.
    pub w: i32,
    /// Height of the window's content.
    pub h: i32,
}

/// A width/height pair.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct Size {
    /// Width.
    pub width: i32,
    /// Height.
    pub height: i32,
}

/// A position.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct Position {
    /// X.
    pub x: i32,
    /// Y.
    pub y: i32,
}

/// A box in layout coordinates.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct Area {
    /// X.
    pub x: i32,
    /// Y.
    pub y: i32,
    /// Width.
    pub width: i32,
    /// Height.
    pub height: i32,
}

/// One `outputs` listing entry.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Output {
    /// Connector name (`DP-1`).
    pub name: String,
    /// Human-readable description.
    pub description: String,
    /// Manufacturer.
    pub make: String,
    /// Model.
    pub model: String,
    /// Part of the desktop.
    pub enabled: bool,
    /// Enabled and not switched off by DPMS.
    pub powered: bool,
    /// Holds the pointer / keyboard focus.
    pub focused: bool,
    /// Id of the workspace it shows.
    pub active_workspace: String,
    /// Top-left corner in layout coordinates.
    pub position: Position,
    /// Size in logical pixels (zero while disabled).
    pub logical_size: Size,
    /// The part left over by layer-shell exclusive zones.
    pub usable_area: Area,
    /// Scale factor.
    pub scale: f64,
    /// Transform name.
    pub transform: String,
    /// HDR is active.
    pub hdr_active: bool,
}

/// Margins of a layer surface.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
#[allow(missing_docs)]
pub struct Margin {
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    pub left: i32,
}

/// One `layers` listing entry: a layer-shell surface.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct Layer {
    /// `background`, `bottom`, `top` or `overlay`.
    pub layer: String,
    /// The surface's namespace.
    pub namespace: String,
    /// Output name.
    pub output: String,
    /// Mapped (visible).
    pub mapped: bool,
    /// Owning process.
    pub pid: i64,
    /// `none`, `exclusive` or `on_demand`.
    pub keyboard_interactivity: String,
    /// Holds the keyboard right now.
    pub focused: bool,
    /// Exclusive zone.
    pub exclusive_zone: i32,
    /// Anchored edges.
    pub anchor: Vec<String>,
    /// Margins.
    pub margin: Margin,
    /// Arranged geometry in layout coordinates.
    pub x: i32,
    #[allow(missing_docs)]
    pub y: i32,
    #[allow(missing_docs)]
    pub w: i32,
    #[allow(missing_docs)]
    pub h: i32,
}

/// One application's global shortcuts, from `global-shortcuts`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct ShortcutApplication {
    /// Exact application id the shortcuts were registered under.
    pub application: String,
    /// Has an open portal session right now.
    pub live: bool,
    /// Its shortcuts.
    pub shortcuts: Vec<Shortcut>,
}

/// One registered or remembered global shortcut.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct Shortcut {
    /// Requester-supplied id.
    pub id: String,
    /// Requester-supplied description.
    pub description: String,
    /// Assigned chord (`Ctrl+Alt+D`), or `None` when unassigned.
    pub trigger: Option<String>,
    /// Chord resolved before conflict handling.
    pub candidate: Option<String>,
    /// `config`, `stored`, `preferred` or `none`.
    pub source: String,
    /// `none`, `unassigned`, `disabled`, `reserved` or `in_use`.
    pub conflict: String,
    /// Live session number, `None` for remembered entries.
    pub session: Option<u64>,
    /// Awaiting physical approval.
    pub pending: bool,
}

/// Event families a subscription can follow.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[allow(missing_docs)]
pub enum EventFamily {
    Theme,
    Overview,
    KeyboardLayout,
    Windows,
    Workspaces,
    Submap,
    Screencast,
    Layers,
    Outputs,
}

impl EventFamily {
    /// The family's wire name.
    pub fn name(self) -> &'static str {
        match self {
            EventFamily::Theme => "theme",
            EventFamily::Overview => "overview",
            EventFamily::KeyboardLayout => "keyboard_layout",
            EventFamily::Windows => "windows",
            EventFamily::Workspaces => "workspaces",
            EventFamily::Submap => "submap",
            EventFamily::Screencast => "screencast",
            EventFamily::Layers => "layers",
            EventFamily::Outputs => "outputs",
        }
    }
}

/// One line of an event subscription. Payloads are full snapshots.
#[derive(Clone, Debug, PartialEq)]
pub enum UmbrielEvent {
    /// Every mapped window.
    Windows(Vec<Window>),
    /// Every connected output.
    Outputs(Vec<Output>),
    /// Every layer-shell surface.
    Layers(Vec<Layer>),
    /// A family this client does not model; `data` is passed through.
    Other {
        /// Family name.
        event: String,
        /// Raw payload.
        data: Value,
    },
}

impl UmbrielEvent {
    fn parse(line: &str) -> Result<UmbrielEvent> {
        let mut value: Value = serde_json::from_str(line)?;
        if let Some(err) = value.get("err").and_then(Value::as_str) {
            return Err(Error::Ipc(format!("umbriel: {err}")));
        }
        let event = value
            .get("event")
            .and_then(Value::as_str)
            .ok_or_else(|| Error::Ipc(format!("umbriel: not an event: {line}")))?
            .to_string();
        let data = value
            .get_mut("data")
            .map(Value::take)
            .unwrap_or(Value::Null);
        Ok(match event.as_str() {
            "windows" => UmbrielEvent::Windows(serde_json::from_value(data)?),
            "outputs" => UmbrielEvent::Outputs(serde_json::from_value(data)?),
            "layers" => UmbrielEvent::Layers(serde_json::from_value(data)?),
            _ => UmbrielEvent::Other { event, data },
        })
    }
}

/// A live event subscription.
#[derive(Debug)]
pub struct Subscription {
    reader: BufReader<Stream>,
}

impl Subscription {
    /// Blocks for the next event. `Ok(None)` when Umbriel closed the stream.
    /// With a read timeout set, a timeout surfaces as [`Error::Timeout`].
    pub fn next_event(&mut self) -> Result<Option<UmbrielEvent>> {
        loop {
            let mut line = String::new();
            match self.reader.read_line(&mut line) {
                Ok(0) => return Ok(None),
                Ok(_) if line.trim().is_empty() => continue,
                Ok(_) => return UmbrielEvent::parse(line.trim()).map(Some),
                Err(err)
                    if matches!(
                        err.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) =>
                {
                    return Err(Error::Timeout("waiting for an Umbriel event".into()));
                }
                Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(err) => return Err(err.into()),
            }
        }
    }

    /// Limits how long [`next_event`](Self::next_event) blocks.
    pub fn set_read_timeout(&self, timeout: Option<Duration>) -> Result<()> {
        Ok(self.reader.get_ref().set_read_timeout(timeout)?)
    }

    /// A second handle to the socket; shutting it down unblocks `next_event`
    /// from another thread. (Unix only: there is no Umbriel on Windows.)
    #[cfg(unix)]
    pub fn try_clone_stream(&self) -> Result<UnixStream> {
        Ok(self.reader.get_ref().try_clone()?)
    }
}

/// Client for one Umbriel instance.
#[derive(Clone, Debug)]
pub struct UmbrielClient {
    socket: PathBuf,
    timeout: Duration,
}

impl UmbrielClient {
    /// Returns a client when the session's Umbriel socket exists.
    /// Always `None` on Windows.
    pub fn detect() -> Option<UmbrielClient> {
        if cfg!(windows) {
            return None;
        }
        let socket = socket_path()?;
        socket.exists().then(|| UmbrielClient::with_socket(socket))
    }

    /// A client for an explicit socket path.
    pub fn with_socket(socket: impl Into<PathBuf>) -> UmbrielClient {
        UmbrielClient {
            socket: socket.into(),
            timeout: Duration::from_secs(5),
        }
    }

    /// The socket this client talks to.
    pub fn socket(&self) -> &Path {
        &self.socket
    }

    /// Sets the per-request time limit (default 5 s).
    pub fn set_timeout(&mut self, timeout: Duration) {
        self.timeout = timeout;
    }

    #[cfg(windows)]
    fn open(&self) -> Result<Stream> {
        Err(Error::unsupported(
            "Umbriel IPC",
            "Umbriel is a Linux (Wayland) compositor; there is nothing to connect to on Windows",
        ))
    }

    #[cfg(unix)]
    fn open(&self) -> Result<Stream> {
        UnixStream::connect(&self.socket).map_err(|err| {
            Error::unsupported(
                "Umbriel IPC socket",
                format!("cannot connect to {}: {err}", self.socket.display()),
            )
        })
    }

    /// Sends one raw request and returns the `ok` payload.
    pub fn request(&self, request: &Value) -> Result<Value> {
        let mut stream = self.open()?;
        stream.set_read_timeout(Some(self.timeout))?;
        stream.set_write_timeout(Some(self.timeout))?;
        let mut line = serde_json::to_string(request)?;
        line.push('\n');
        stream.write_all(line.as_bytes())?;
        let mut reply = String::new();
        BufReader::new(stream)
            .read_line(&mut reply)
            .map_err(|err| match err.kind() {
                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut => {
                    Error::Timeout("waiting for Umbriel's reply".into())
                }
                _ => Error::Io(err),
            })?;
        if reply.trim().is_empty() {
            return Err(Error::Ipc(
                "umbriel closed the connection without replying".into(),
            ));
        }
        let mut reply: Value = serde_json::from_str(reply.trim())?;
        if let Some(err) = reply.get("err") {
            let text = err
                .as_str()
                .map(str::to_string)
                .unwrap_or_else(|| err.to_string());
            return Err(Error::Ipc(format!("umbriel: {text}")));
        }
        match reply.get_mut("ok") {
            Some(ok) => Ok(ok.take()),
            None => Err(Error::Ipc(format!("umbriel: unexpected reply {reply}"))),
        }
    }

    /// Sends `{"cmd": <cmd>}` with optional string arguments.
    pub fn command(&self, cmd: &str, args: &[&str]) -> Result<Value> {
        let mut request = json!({ "cmd": cmd });
        if !args.is_empty() {
            request["args"] = json!(args);
        }
        self.request(&request)
    }

    /// Every connected output.
    pub fn outputs(&self) -> Result<Vec<Output>> {
        Ok(serde_json::from_value(self.command("outputs", &[])?)?)
    }

    /// Every mapped window.
    pub fn windows(&self) -> Result<Vec<Window>> {
        Ok(serde_json::from_value(self.command("windows", &[])?)?)
    }

    /// The window that window actions would act on, or `None` when nothing is focused.
    pub fn focused_window(&self) -> Result<Option<Window>> {
        match self.command("focused-window", &[]) {
            Ok(value) => Ok(Some(serde_json::from_value(value)?)),
            Err(Error::Ipc(message)) if message.contains("no focused window") => Ok(None),
            Err(err) => Err(err),
        }
    }

    /// Every layer-shell surface.
    pub fn layers(&self) -> Result<Vec<Layer>> {
        Ok(serde_json::from_value(self.command("layers", &[])?)?)
    }

    /// Live and remembered global shortcuts, grouped by application id.
    pub fn global_shortcuts(&self) -> Result<Vec<ShortcutApplication>> {
        Ok(serde_json::from_value(
            self.command("global-shortcuts", &[])?,
        )?)
    }

    /// Runs a compositor action with typed fields, e.g.
    /// `action("window-focus", [("window", json!(id))])`.
    pub fn action<'a>(
        &self,
        action: &str,
        fields: impl IntoIterator<Item = (&'a str, Value)>,
    ) -> Result<()> {
        let mut request = Map::new();
        request.insert("cmd".into(), json!("action"));
        request.insert("action".into(), json!(action));
        for (key, value) in fields {
            request.insert(key.to_string(), value);
        }
        self.request(&Value::Object(request)).map(|_| ())
    }

    /// Runs a shell command through Umbriel's `spawn` action.
    pub fn spawn(&self, command: &str) -> Result<()> {
        self.action("spawn", [("command", json!(command))])
    }

    /// Focuses a window by id.
    pub fn focus_window(&self, id: &str) -> Result<()> {
        self.action("window-focus", [("window", json!(id))])
    }

    /// Opens an event stream for the given families. The current state of
    /// each family arrives first.
    pub fn subscribe(&self, families: &[EventFamily]) -> Result<Subscription> {
        let mut stream = self.open()?;
        let names: Vec<&str> = families.iter().map(|f| f.name()).collect();
        let mut line = serde_json::to_string(&json!({ "cmd": "subscribe", "events": names }))?;
        line.push('\n');
        stream.write_all(line.as_bytes())?;
        Ok(Subscription {
            reader: BufReader::new(stream),
        })
    }
}

#[cfg(all(test, unix))]
pub(crate) mod testing {
    //! A fake Umbriel speaking the documented protocol, for unit tests.

    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::PathBuf;
    use std::sync::mpsc::{Receiver, Sender, channel};
    use std::sync::{Arc, Mutex};

    use serde_json::{Value, json};

    pub(crate) const WINDOWS: &str =
        include_str!("../../../../testdata/platform/umbriel_windows.json");
    pub(crate) const OUTPUTS: &str =
        include_str!("../../../../testdata/platform/umbriel_outputs.json");
    pub(crate) const LAYERS: &str =
        include_str!("../../../../testdata/platform/umbriel_layers.json");
    pub(crate) const SHORTCUTS: &str =
        include_str!("../../../../testdata/platform/umbriel_global_shortcuts.json");

    pub(crate) struct FakeUmbriel {
        _dir: tempfile::TempDir,
        pub(crate) socket: PathBuf,
        /// Every request line received, parsed.
        pub(crate) requests: Arc<Mutex<Vec<Value>>>,
        /// Lines pushed here are written to the (single) subscriber; `None` closes it.
        pub(crate) push: Sender<Option<String>>,
    }

    fn fixture(text: &str) -> Value {
        serde_json::from_str(text).expect("fixture parses")
    }

    fn reply(request: &Value) -> Value {
        match request["cmd"].as_str().unwrap_or_default() {
            "windows" => json!({ "ok": fixture(WINDOWS) }),
            "outputs" => json!({ "ok": fixture(OUTPUTS) }),
            "layers" => json!({ "ok": fixture(LAYERS) }),
            "global-shortcuts" => json!({ "ok": fixture(SHORTCUTS) }),
            "focused-window" => json!({ "ok": fixture(WINDOWS)[0] }),
            "focused-window-none" => json!({ "err": "no focused window" }),
            "action" => match request["action"].as_str() {
                Some("spawn") | Some("window-focus") => json!({ "ok": null }),
                other => json!({ "err": format!("unknown action: {}", other.unwrap_or("")) }),
            },
            _ => json!({ "err": "unknown command" }),
        }
    }

    fn serve(
        mut stream: UnixStream,
        requests: &Mutex<Vec<Value>>,
        push: &Mutex<Receiver<Option<String>>>,
    ) {
        let mut line = String::new();
        if BufReader::new(stream.try_clone().unwrap())
            .read_line(&mut line)
            .unwrap_or(0)
            == 0
        {
            return;
        }
        let Ok(request) = serde_json::from_str::<Value>(&line) else {
            let _ = stream.write_all(b"{\"err\":\"malformed request\"}\n");
            return;
        };
        requests.lock().unwrap().push(request.clone());
        if request["cmd"] != "subscribe" {
            let _ = stream.write_all(format!("{}\n", reply(&request)).as_bytes());
            return;
        }
        // Like the real server: no acknowledgement, initial snapshots in a
        // fixed order (windows before outputs), then changes.
        let families: Vec<&str> = request["events"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        for (family, data) in [
            ("windows", WINDOWS),
            ("layers", LAYERS),
            ("outputs", OUTPUTS),
        ] {
            if families.contains(&family) {
                let event = json!({ "event": family, "data": fixture(data) });
                let _ = stream.write_all(format!("{event}\n").as_bytes());
            }
        }
        if let Some(unknown) = families
            .iter()
            .find(|f| !["windows", "layers", "outputs", "submap"].contains(f))
        {
            let err = json!({ "err": format!("unknown subscription event: {unknown}") });
            let _ = stream.write_all(format!("{err}\n").as_bytes());
            return;
        }
        let push = push.lock().unwrap();
        while let Ok(Some(line)) = push.recv() {
            if stream.write_all(format!("{line}\n").as_bytes()).is_err() {
                break;
            }
        }
    }

    impl FakeUmbriel {
        pub(crate) fn start() -> FakeUmbriel {
            let dir = tempfile::tempdir().unwrap();
            let socket = dir.path().join("umbriel-wayland-test.sock");
            let listener = UnixListener::bind(&socket).unwrap();
            let requests = Arc::new(Mutex::new(Vec::new()));
            let (push, pushed) = channel();
            let pushed = Arc::new(Mutex::new(pushed));
            let log = Arc::clone(&requests);
            std::thread::spawn(move || {
                for stream in listener.incoming().flatten() {
                    let (log, pushed) = (Arc::clone(&log), Arc::clone(&pushed));
                    std::thread::spawn(move || serve(stream, &log, &pushed));
                }
            });
            FakeUmbriel {
                _dir: dir,
                socket,
                requests,
                push,
            }
        }

        pub(crate) fn client(&self) -> super::UmbrielClient {
            super::UmbrielClient::with_socket(&self.socket)
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::testing::FakeUmbriel;
    use super::*;

    #[test]
    fn queries_decode_documented_shapes() {
        let fake = FakeUmbriel::start();
        let client = fake.client();

        let windows = client.windows().unwrap();
        assert_eq!(windows.len(), 2);
        let game = &windows[0];
        assert_eq!(
            (game.app_id.as_str(), game.title.as_str()),
            ("steam_app_2694490", "Path of Exile 2")
        );
        assert!(game.active && game.fullscreen && game.xwayland && game.visible);
        assert_eq!((game.x, game.y, game.w, game.h), (1920, 0, 2560, 1440));
        assert_eq!((game.pid, game.output.as_str()), (48211, "DP-2"));
        assert!(!windows[1].active && windows[1].focused);

        let outputs = client.outputs().unwrap();
        assert_eq!(outputs[1].name, "DP-2");
        assert_eq!(outputs[1].position, Position { x: 1920, y: 0 });
        assert_eq!(
            outputs[1].logical_size,
            Size {
                width: 2560,
                height: 1440
            }
        );
        assert_eq!(
            outputs[0].usable_area,
            Area {
                x: 0,
                y: 36,
                width: 1920,
                height: 1044
            }
        );
        assert!((outputs[1].scale - 1.5).abs() < f64::EPSILON);

        let layers = client.layers().unwrap();
        assert_eq!(layers[0].namespace, "sextant-price-check");
        assert_eq!(layers[0].keyboard_interactivity, "on_demand");
        assert_eq!(layers[0].anchor, vec!["top", "left"]);
        assert_eq!((layers[0].margin.top, layers[0].margin.left), (120, 2200));

        let shortcuts = client.global_shortcuts().unwrap();
        assert_eq!(shortcuts[0].application, "dev.sextant.Sextant");
        assert_eq!(shortcuts[0].shortcuts[0].trigger.as_deref(), Some("Alt+D"));
        assert_eq!(shortcuts[0].shortcuts[1].trigger, None);
        assert_eq!(shortcuts[0].shortcuts[1].conflict, "unassigned");
        assert_eq!(shortcuts[0].shortcuts[2].session, None);

        assert_eq!(
            client.focused_window().unwrap().unwrap().app_id,
            "steam_app_2694490"
        );
    }

    #[test]
    fn requests_use_the_documented_wire_format() {
        let fake = FakeUmbriel::start();
        let client = fake.client();
        client.spawn("sextant trigger price-check").unwrap();
        client.focus_window("abc").unwrap();
        client
            .command("global-shortcuts-revoke", &["dev.sextant.Sextant"])
            .unwrap_err();
        let requests = fake.requests.lock().unwrap().clone();
        assert_eq!(
            requests[0],
            json!({"cmd": "action", "action": "spawn", "command": "sextant trigger price-check"})
        );
        assert_eq!(
            requests[1],
            json!({"cmd": "action", "action": "window-focus", "window": "abc"})
        );
        assert_eq!(
            requests[2],
            json!({"cmd": "global-shortcuts-revoke", "args": ["dev.sextant.Sextant"]})
        );
    }

    #[test]
    fn errors_are_typed() {
        let fake = FakeUmbriel::start();
        let client = fake.client();
        assert!(
            matches!(client.action("no-such-action", []), Err(Error::Ipc(m)) if m.contains("unknown action"))
        );
        // "no focused window" is an answer, not a failure.
        let none = match client.command("focused-window-none", &[]) {
            Err(Error::Ipc(message)) => message.contains("no focused window"),
            _ => false,
        };
        assert!(none);
        let missing = UmbrielClient::with_socket("/nonexistent/umbriel.sock");
        assert!(matches!(missing.windows(), Err(Error::Unsupported { .. })));
    }

    #[test]
    fn subscription_streams_snapshots() {
        let fake = FakeUmbriel::start();
        let mut events = fake
            .client()
            .subscribe(&[EventFamily::Windows, EventFamily::Outputs])
            .unwrap();
        assert!(
            matches!(events.next_event().unwrap(), Some(UmbrielEvent::Windows(w)) if w.len() == 2)
        );
        assert!(
            matches!(events.next_event().unwrap(), Some(UmbrielEvent::Outputs(o)) if o.len() == 2)
        );
        assert_eq!(
            fake.requests.lock().unwrap()[0],
            json!({"cmd": "subscribe", "events": ["windows", "outputs"]})
        );

        fake.push
            .send(Some(r#"{"event":"windows","data":[]}"#.into()))
            .unwrap();
        assert_eq!(
            events.next_event().unwrap(),
            Some(UmbrielEvent::Windows(Vec::new()))
        );
        fake.push
            .send(Some(r#"{"event":"submap","data":"resize"}"#.into()))
            .unwrap();
        assert_eq!(
            events.next_event().unwrap(),
            Some(UmbrielEvent::Other {
                event: "submap".into(),
                data: json!("resize")
            })
        );

        events
            .set_read_timeout(Some(Duration::from_millis(30)))
            .unwrap();
        assert!(matches!(events.next_event(), Err(Error::Timeout(_))));
        events.set_read_timeout(None).unwrap();
        fake.push.send(None).unwrap();
        assert_eq!(events.next_event().unwrap(), None);
    }

    #[test]
    fn unknown_family_is_reported() {
        let fake = FakeUmbriel::start();
        let mut events = fake.client().subscribe(&[EventFamily::Theme]).unwrap();
        assert!(
            matches!(events.next_event(), Err(Error::Ipc(m)) if m.contains("unknown subscription event"))
        );
    }
}
