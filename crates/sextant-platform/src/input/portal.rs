//! The `org.freedesktop.portal.RemoteDesktop` conversation that yields an
//! EIS socket: CreateSession, SelectDevices (keyboard), Start (the desktop
//! shows its permission dialog here), ConnectToEIS.
//!
//! Written against the portal's D-Bus API documentation (RemoteDesktop
//! version 2, xdg-desktop-portal 1.17.0 and later; `ConnectToEIS`,
//! `persist_mode` and `restore_token` all arrived in version 2). Each
//! request method returns a request object whose `Response(u, a{sv})` signal
//! carries the result: 0 success, 1 cancelled by the user, 2 other failure.

use std::collections::HashMap;
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::channel;
use std::time::Duration;

use zbus::blocking::{Connection, Proxy};
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

use crate::error::{Error, Result};

const DEST: &str = "org.freedesktop.portal.Desktop";
const PATH: &str = "/org/freedesktop/portal/desktop";
const IFACE: &str = "org.freedesktop.portal.RemoteDesktop";
/// `DeviceType` bit for keyboards.
const KEYBOARD: u32 = 1;
/// `persist_mode`: the permission lasts until the user revokes it.
const PERSIST_UNTIL_REVOKED: u32 = 2;
/// Time allowed for the non-interactive parts of the conversation.
const BUS_SLACK: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 10 });

pub(crate) const PORTAL_HINT: &str = "install xdg-desktop-portal 1.17 or newer and your desktop's portal backend \
     (xdg-desktop-portal-gnome 45+, xdg-desktop-portal-kde 6.1+), or allow /dev/uinput instead";

static NEXT_TOKEN: AtomicU32 = AtomicU32::new(1);

fn token() -> String {
    format!(
        "sextant_{}_{}",
        std::process::id(),
        NEXT_TOKEN.fetch_add(1, Ordering::Relaxed)
    )
}

/// Whether a D-Bus error means "there is no RemoteDesktop portal here"
/// rather than a failed conversation.
///
/// xdg-desktop-portal without a backend implementing the interface answers
/// `InvalidArgs: No such interface “org.freedesktop.portal.RemoteDesktop”`
/// (observed with xdg-desktop-portal on a session whose backends lack it);
/// a bus without the portal answers `ServiceUnknown`.
fn means_missing(name: &str, message: &str) -> bool {
    ["ServiceUnknown", "UnknownInterface", "UnknownMethod", "NameHasNoOwner", "UnknownObject"]
        .iter()
        .any(|kind| name.ends_with(kind))
        || (name.ends_with("InvalidArgs") && message.contains("No such interface"))
}

fn bus(what: &str) -> impl Fn(zbus::Error) -> Error + '_ {
    move |err| match &err {
        zbus::Error::MethodError(name, message, _)
            if means_missing(name.as_str(), message.as_deref().unwrap_or_default()) =>
        {
            Error::unsupported(
                "RemoteDesktop portal",
                format!("{what}: {err}; {PORTAL_HINT}"),
            )
        }
        _ => Error::Ipc(format!("RemoteDesktop portal, {what}: {err}")),
    }
}

/// An open RemoteDesktop session; closing it (drop) ends the EIS connection.
pub(crate) struct Session {
    conn: Connection,
    handle: OwnedObjectPath,
    /// Token that restores this permission without a dialog next time.
    pub(crate) restore_token: Option<String>,
}

impl Drop for Session {
    fn drop(&mut self) {
        if let Ok(session) = Proxy::new(
            &self.conn,
            DEST,
            self.handle.clone(),
            "org.freedesktop.portal.Session",
        ) {
            let _ = session.call_method("Close", &());
        }
    }
}

fn text(results: &HashMap<String, OwnedValue>, key: &str) -> Option<String> {
    results
        .get(key)
        .and_then(|value| value.downcast_ref::<&str>().ok())
        .map(str::to_string)
}

/// Calls a request-style portal method and waits for its `Response`.
fn request(
    conn: &Connection,
    what: &str,
    call: impl FnOnce(&Proxy<'_>, &str) -> zbus::Result<OwnedObjectPath>,
) -> Result<HashMap<String, OwnedValue>> {
    let token = token();
    let sender = conn
        .unique_name()
        .ok_or_else(|| Error::Ipc("the D-Bus connection has no unique name".into()))?
        .trim_start_matches(':')
        .replace('.', "_");
    // Subscribing before the call closes the race with a fast answer; the
    // path is predictable for that purpose.
    let expected = format!("{PATH}/request/{sender}/{token}");
    let waiting = Proxy::new(
        conn,
        DEST,
        expected.clone(),
        "org.freedesktop.portal.Request",
    )
    .map_err(bus(what))?;
    let mut responses = waiting.receive_signal("Response").map_err(bus(what))?;
    let portal = Proxy::new(conn, DEST, PATH, IFACE).map_err(bus(what))?;
    let actual = call(&portal, &token).map_err(bus(what))?;
    let message = if actual.as_str() == expected {
        responses.next()
    } else {
        // Portals older than 0.9 chose the path themselves.
        let other = Proxy::new(conn, DEST, actual, "org.freedesktop.portal.Request")
            .map_err(bus(what))?;
        other
            .receive_signal("Response")
            .map_err(bus(what))?
            .next()
    };
    let message = message.ok_or_else(|| {
        Error::Disconnected(format!(
            "the D-Bus connection closed while waiting for the portal to answer {what}"
        ))
    })?;
    let (code, results): (u32, HashMap<String, OwnedValue>) = message
        .body()
        .deserialize()
        .map_err(|err| Error::Ipc(format!("RemoteDesktop portal, {what}: bad response: {err}")))?;
    match code {
        0 => Ok(results),
        1 => Err(Error::denied(
            "keyboard access through the RemoteDesktop portal",
            "the request was declined or dismissed in the desktop's dialog; retry and allow \
             Sextant to control the keyboard",
        )),
        other => Err(Error::Ipc(format!(
            "RemoteDesktop portal, {what}: the portal reported failure (response {other})"
        ))),
    }
}

/// Runs the whole conversation on `conn`. Blocks while the dialog is open.
///
/// Once the desktop granted the session it is returned even when there is no EIS socket:
/// the old restore token is spent by then, and the session holds the new one.
pub(crate) fn negotiate(
    conn: &Connection,
    restore_token: Option<&str>,
) -> Result<(Session, Result<UnixStream>)> {
    let properties = Proxy::new(conn, DEST, PATH, "org.freedesktop.DBus.Properties")
        .map_err(bus("connecting"))?;
    let version: OwnedValue = properties
        .call("Get", &(IFACE, "version"))
        .map_err(bus("reading the interface version"))?;
    let version = u32::try_from(version)
        .map_err(|err| Error::Ipc(format!("RemoteDesktop portal: unexpected version: {err}")))?;
    if version < 2 {
        return Err(Error::unsupported(
            "RemoteDesktop portal with ConnectToEIS",
            format!("the portal offers RemoteDesktop version {version}, libei needs 2; {PORTAL_HINT}"),
        ));
    }

    let session_token = token();
    let results = request(conn, "CreateSession", |portal, handle_token| {
        let options: HashMap<&str, Value<'_>> = HashMap::from([
            ("handle_token", Value::from(handle_token)),
            ("session_handle_token", Value::from(session_token.as_str())),
        ]);
        portal.call("CreateSession", &(options,))
    })?;
    let handle = text(&results, "session_handle")
        .and_then(|path| OwnedObjectPath::try_from(path).ok())
        .ok_or_else(|| {
            Error::Ipc("RemoteDesktop portal: CreateSession returned no session handle".into())
        })?;
    // From here on the session is closed again if anything fails.
    let mut session = Session {
        conn: conn.clone(),
        handle: handle.clone(),
        restore_token: None,
    };

    request(conn, "SelectDevices", |portal, handle_token| {
        let mut options: HashMap<&str, Value<'_>> = HashMap::from([
            ("handle_token", Value::from(handle_token)),
            ("types", Value::from(KEYBOARD)),
            ("persist_mode", Value::from(PERSIST_UNTIL_REVOKED)),
        ]);
        if let Some(token) = restore_token {
            options.insert("restore_token", Value::from(token));
        }
        portal.call("SelectDevices", &(&handle, options))
    })?;

    let results = request(conn, "Start", |portal, handle_token| {
        let options: HashMap<&str, Value<'_>> =
            HashMap::from([("handle_token", Value::from(handle_token))]);
        portal.call("Start", &(&handle, "", options))
    })?;
    let devices = results
        .get("devices")
        .and_then(|value| value.downcast_ref::<u32>().ok())
        .unwrap_or(0);
    if devices & KEYBOARD == 0 {
        return Err(Error::denied(
            "keyboard access through the RemoteDesktop portal",
            "the desktop granted the session without the keyboard; retry and tick the keyboard \
             in the dialog",
        ));
    }
    session.restore_token = text(&results, "restore_token");

    let stream = Proxy::new(conn, DEST, PATH, IFACE)
        .and_then(|portal| {
            portal.call::<_, _, zbus::zvariant::OwnedFd>(
                "ConnectToEIS",
                &(&handle, HashMap::<&str, Value<'_>>::new()),
            )
        })
        .map(|fd| UnixStream::from(std::os::fd::OwnedFd::from(fd)))
        .map_err(bus("ConnectToEIS"));
    Ok((session, stream))
}

/// Opens a session on the session bus, giving the user `dialog_timeout` to
/// answer the permission dialog.
pub(crate) fn open(
    restore_token: Option<String>,
    dialog_timeout: Duration,
) -> Result<(Session, Result<UnixStream>)> {
    let conn = Connection::session().map_err(|err| {
        Error::unsupported(
            "RemoteDesktop portal",
            format!("no D-Bus session bus ({err}); {PORTAL_HINT}"),
        )
    })?;
    open_on(conn, restore_token, dialog_timeout)
}

/// [`open`] on a given bus connection (which is closed on timeout).
pub(crate) fn open_on(
    conn: Connection,
    restore_token: Option<String>,
    dialog_timeout: Duration,
) -> Result<(Session, Result<UnixStream>)> {
    let (tx, rx) = channel();
    let worker = conn.clone();
    std::thread::Builder::new()
        .name("sextant-portal".into())
        .spawn(move || {
            let _ = tx.send(negotiate(&worker, restore_token.as_deref()));
        })?;
    match rx.recv_timeout(dialog_timeout + BUS_SLACK) {
        Ok(result) => result,
        Err(_) => {
            // Closing the connection ends the worker's wait for a signal.
            let _ = conn.close();
            Err(Error::Timeout(format!(
                "the desktop's keyboard-access dialog was not answered within {} s",
                dialog_timeout.as_secs()
            )))
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader};
    use std::os::fd::OwnedFd;
    use std::process::{Child, Command, Stdio};
    use std::sync::atomic::AtomicBool;
    use std::sync::{Arc, Mutex};

    use zbus::zvariant::ObjectPath;

    use super::*;
    use crate::input::libei::fake_eis::{Seen, serve};
    use crate::input::{KeySender, LibeiOptions, LibeiSender, Timing};

    /// A private session bus, so that the test never talks to a real portal.
    struct Bus {
        daemon: Child,
        address: String,
        _dir: tempfile::TempDir,
    }

    impl Bus {
        fn start() -> Option<Bus> {
            let dir = tempfile::tempdir().unwrap();
            // A configuration without service directories: nothing on the
            // machine (a real xdg-desktop-portal, say) can be activated.
            let config = dir.path().join("bus.conf");
            std::fs::write(
                &config,
                format!(
                    "<!DOCTYPE busconfig PUBLIC \"-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN\" \
                     \"http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd\">\n\
                     <busconfig><type>session</type><listen>unix:path={}</listen>\
                     <policy context=\"default\"><allow send_destination=\"*\" eavesdrop=\"true\"/>\
                     <allow eavesdrop=\"true\"/><allow own=\"*\"/></policy></busconfig>\n",
                    dir.path().join("bus").display()
                ),
            )
            .unwrap();
            let mut daemon = Command::new("dbus-daemon")
                .args(["--nofork", "--print-address=1", "--config-file"])
                .arg(&config)
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .ok()?;
            let mut address = String::new();
            BufReader::new(daemon.stdout.take()?)
                .read_line(&mut address)
                .ok()?;
            Some(Bus {
                daemon,
                address: address.trim().to_string(),
                _dir: dir,
            })
        }

        fn connect(&self) -> zbus::blocking::connection::Builder<'static> {
            zbus::blocking::connection::Builder::address(self.address.as_str()).unwrap()
        }
    }

    impl Drop for Bus {
        fn drop(&mut self) {
            let _ = self.daemon.kill();
            let _ = self.daemon.wait();
        }
    }

    /// How the stand-in portal behaves.
    #[derive(Clone, Copy, PartialEq)]
    enum Behaviour {
        Grant,
        /// The user dismisses the dialog.
        Decline,
        /// The dialog is never answered.
        Ignore,
        /// A portal from before ConnectToEIS.
        Old,
    }

    #[derive(Default)]
    struct Record {
        /// `restore_token` passed to SelectDevices.
        restore_token: Option<String>,
        types: u32,
        persist_mode: u32,
        closed: Arc<AtomicBool>,
    }

    struct FakePortal {
        behaviour: Behaviour,
        eis: Mutex<Option<OwnedFd>>,
        record: Arc<Mutex<Record>>,
    }

    struct FakeSession {
        closed: Arc<AtomicBool>,
    }

    #[zbus::interface(name = "org.freedesktop.portal.Session")]
    impl FakeSession {
        fn close(&self) {
            self.closed.store(true, Ordering::SeqCst);
        }
    }

    type Options = HashMap<String, OwnedValue>;

    /// Emits the `Response` for the request the caller named in `options`.
    async fn respond(
        conn: &zbus::Connection,
        header: &zbus::message::Header<'_>,
        options: &Options,
        code: u32,
        results: HashMap<&str, Value<'_>>,
    ) -> zbus::fdo::Result<OwnedObjectPath> {
        let failed = |err: zbus::Error| zbus::fdo::Error::Failed(err.to_string());
        let sender = header.sender().expect("calls have a sender").to_owned();
        let token = text(options, "handle_token").expect("handle_token");
        let path = format!(
            "{PATH}/request/{}/{token}",
            sender.trim_start_matches(':').replace('.', "_")
        );
        conn.emit_signal(
            Some(sender),
            path.as_str(),
            "org.freedesktop.portal.Request",
            "Response",
            &(code, results),
        )
        .await
        .map_err(failed)?;
        Ok(ObjectPath::try_from(path).unwrap().into())
    }

    #[zbus::interface(name = "org.freedesktop.portal.RemoteDesktop")]
    impl FakePortal {
        #[zbus(property, name = "version")]
        fn version(&self) -> u32 {
            if self.behaviour == Behaviour::Old { 1 } else { 2 }
        }

        async fn create_session(
            &self,
            options: Options,
            #[zbus(header)] header: zbus::message::Header<'_>,
            #[zbus(connection)] conn: &zbus::Connection,
        ) -> zbus::fdo::Result<OwnedObjectPath> {
            let sender = header.sender().unwrap().trim_start_matches(':').replace('.', "_");
            let session = format!(
                "{PATH}/session/{sender}/{}",
                text(&options, "session_handle_token").expect("session_handle_token")
            );
            let closed = Arc::clone(&self.record.lock().unwrap().closed);
            conn.object_server()
                .at(session.as_str(), FakeSession { closed })
                .await
                .map_err(|err| zbus::fdo::Error::Failed(err.to_string()))?;
            let results = HashMap::from([("session_handle", Value::from(session.as_str()))]);
            respond(conn, &header, &options, 0, results).await
        }

        async fn select_devices(
            &self,
            _session: OwnedObjectPath,
            options: Options,
            #[zbus(header)] header: zbus::message::Header<'_>,
            #[zbus(connection)] conn: &zbus::Connection,
        ) -> zbus::fdo::Result<OwnedObjectPath> {
            {
                let mut record = self.record.lock().unwrap();
                record.restore_token = text(&options, "restore_token");
                let number = |key: &str| {
                    options
                        .get(key)
                        .and_then(|v| v.downcast_ref::<u32>().ok())
                        .unwrap_or(0)
                };
                record.types = number("types");
                record.persist_mode = number("persist_mode");
            }
            respond(conn, &header, &options, 0, HashMap::new()).await
        }

        async fn start(
            &self,
            _session: OwnedObjectPath,
            _parent_window: String,
            options: Options,
            #[zbus(header)] header: zbus::message::Header<'_>,
            #[zbus(connection)] conn: &zbus::Connection,
        ) -> zbus::fdo::Result<OwnedObjectPath> {
            match self.behaviour {
                Behaviour::Decline => respond(conn, &header, &options, 1, HashMap::new()).await,
                Behaviour::Ignore => {
                    // The method returns its request handle; no Response follows.
                    let sender = header.sender().unwrap().trim_start_matches(':').replace('.', "_");
                    let token = text(&options, "handle_token").unwrap();
                    let path = format!("{PATH}/request/{sender}/{token}");
                    Ok(ObjectPath::try_from(path).unwrap().into())
                }
                _ => {
                    let results = HashMap::from([
                        ("devices", Value::from(KEYBOARD)),
                        ("restore_token", Value::from("token-for-next-time")),
                    ]);
                    respond(conn, &header, &options, 0, results).await
                }
            }
        }

        #[zbus(name = "ConnectToEIS")]
        fn connect_to_eis(
            &self,
            _session: OwnedObjectPath,
            _options: Options,
        ) -> zbus::fdo::Result<zbus::zvariant::OwnedFd> {
            self.eis
                .lock()
                .unwrap()
                .take()
                .map(zbus::zvariant::OwnedFd::from)
                .ok_or_else(|| zbus::fdo::Error::Failed("already connected".into()))
        }
    }

    struct Portal {
        bus: Bus,
        _service: Connection,
        record: Arc<Mutex<Record>>,
        /// The compositor's end of the EIS socket.
        eis_server: Option<UnixStream>,
    }

    fn portal(behaviour: Behaviour) -> Option<Portal> {
        let Some(bus) = Bus::start() else {
            eprintln!("skipping: dbus-daemon is not installed");
            return None;
        };
        let (eis_server, eis_client) = UnixStream::pair().unwrap();
        let record = Arc::new(Mutex::new(Record::default()));
        let service = bus
            .connect()
            .name(DEST)
            .unwrap()
            .serve_at(
                PATH,
                FakePortal {
                    behaviour,
                    eis: Mutex::new(Some(eis_client.into())),
                    record: Arc::clone(&record),
                },
            )
            .unwrap()
            .build()
            .unwrap();
        Some(Portal {
            bus,
            _service: service,
            record,
            eis_server: Some(eis_server),
        })
    }

    #[test]
    fn granted_session_yields_a_working_keyboard_and_a_stored_token() {
        let Some(mut portal) = portal(Behaviour::Grant) else {
            return;
        };
        let keymap = crate::layout::Layout::us().unwrap().keymap_text().to_string();
        let eis = serve(portal.eis_server.take().unwrap(), Some(keymap));
        let dir = tempfile::tempdir().unwrap();
        let options = LibeiOptions {
            token_file: Some(dir.path().join("state").join("libei-token")),
            ..LibeiOptions::default()
        };
        let restore_token = Some("token-from-last-time".into());
        let client = portal.bus.connect().build().unwrap();
        let (session, stream) = open_on(client, restore_token, Duration::from_secs(5)).unwrap();
        let mut sender = LibeiSender::with_session(session, stream, &options).unwrap();
        {
            let record = portal.record.lock().unwrap();
            assert_eq!(record.restore_token.as_deref(), Some("token-from-last-time"));
            assert_eq!(record.types, KEYBOARD);
            assert_eq!(record.persist_mode, PERSIST_UNTIL_REVOKED);
        }
        // The new token is offered to the caller and kept in the file, privately.
        assert_eq!(sender.restore_token(), Some("token-for-next-time"));
        let file = options.token_file.as_ref().unwrap();
        assert_eq!(std::fs::read_to_string(file).unwrap(), "token-for-next-time");
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(file).unwrap().permissions().mode() & 0o777, 0o600);

        sender.set_timing(Timing::INSTANT);
        sender.tap(&"f5".parse().unwrap()).unwrap();
        // KEY_F5 = 63.
        assert_eq!(
            eis.wait_for(3),
            [Seen::StartEmulating, Seen::Key(63, true), Seen::Key(63, false)]
        );
        // Dropping the sender closes the portal session.
        let closed = Arc::clone(&portal.record.lock().unwrap().closed);
        drop(sender);
        assert!(closed.load(Ordering::SeqCst));
    }

    #[test]
    fn a_granted_session_without_a_keyboard_still_keeps_the_new_token() {
        // The compositor never speaks EI; then the portal hands out no socket at all.
        for socket in [true, false] {
            let Some(portal) = portal(Behaviour::Grant) else {
                return;
            };
            let dir = tempfile::tempdir().unwrap();
            let file = dir.path().join("libei-token");
            std::fs::write(&file, "token-from-last-time").unwrap();
            let options = LibeiOptions { token_file: Some(file.clone()), ..LibeiOptions::default() };
            let client = portal.bus.connect().build().unwrap();
            if !socket {
                negotiate(&client, None).unwrap().1.unwrap();
            }
            let (session, stream) = open_on(client, None, Duration::from_secs(5)).unwrap();
            assert_eq!(stream.is_ok(), socket);
            assert!(LibeiSender::with_session(session, stream, &options).is_err());
            assert_eq!(std::fs::read_to_string(&file).unwrap(), "token-for-next-time");
        }
    }

    #[test]
    fn declined_dialog_is_a_permission_error() {
        let Some(portal) = portal(Behaviour::Decline) else {
            return;
        };
        let client = portal.bus.connect().build().unwrap();
        let err = open_on(client, None, Duration::from_secs(5))
            .map(|_| ())
            .unwrap_err();
        let Error::PermissionDenied { hint, .. } = &err else {
            panic!("expected a permission error, got {err:?}")
        };
        assert!(hint.contains("declined"));
        // The half-made session was closed again.
        assert!(portal.record.lock().unwrap().closed.load(Ordering::SeqCst));
    }

    #[test]
    fn unanswered_dialog_times_out() {
        let Some(portal) = portal(Behaviour::Ignore) else {
            return;
        };
        let client = portal.bus.connect().build().unwrap();
        let started = std::time::Instant::now();
        let err = open_on(client, None, Duration::from_millis(300))
            .map(|_| ())
            .unwrap_err();
        assert!(matches!(err, Error::Timeout(_)), "{err:?}");
        assert!(started.elapsed() < Duration::from_secs(4));
    }

    #[test]
    fn old_or_missing_portals_say_what_to_install() {
        let Some(portal) = portal(Behaviour::Old) else {
            return;
        };
        let client = portal.bus.connect().build().unwrap();
        let err = negotiate(&client, None).map(|_| ()).unwrap_err();
        let Error::Unsupported { hint, .. } = &err else {
            panic!("expected unsupported, got {err:?}")
        };
        assert!(hint.contains("version 1") && hint.contains("xdg-desktop-portal"));

        // No portal service on the bus at all.
        let Some(bus) = Bus::start() else { return };
        let client = bus.connect().build().unwrap();
        let err = negotiate(&client, None).map(|_| ()).unwrap_err();
        assert!(matches!(err, Error::Unsupported { .. }), "{err:?}");
    }

    #[test]
    fn missing_portal_answers_are_recognised() {
        assert!(means_missing(
            "org.freedesktop.DBus.Error.InvalidArgs",
            "No such interface “org.freedesktop.portal.RemoteDesktop”"
        ));
        assert!(means_missing("org.freedesktop.DBus.Error.ServiceUnknown", ""));
        assert!(!means_missing("org.freedesktop.DBus.Error.InvalidArgs", "bad option"));
        assert!(!means_missing("org.freedesktop.DBus.Error.Failed", "No such interface"));
    }
}
