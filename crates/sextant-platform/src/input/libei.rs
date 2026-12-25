//! libei backend: an emulated keyboard on the compositor's EIS socket,
//! obtained through `org.freedesktop.portal.RemoteDesktop`.
//!
//! This is the injection path that needs no special permission on GNOME and
//! KDE, which lack the Wayland virtual keyboard protocol: the desktop asks
//! the user once, and a restore token makes later connections silent.
//!
//! The EI protocol is spoken with the pure-Rust `reis` crate on a worker
//! thread, which also answers the server's pings and follows the device
//! being paused and resumed. The portal conversation is in
//! `input/portal.rs`.
//!
//! What is tested: the whole client against an in-process EIS server (the
//! server half of `reis`) over a socket pair, and the portal conversation
//! against a stand-in portal on a private D-Bus daemon. What is not: a real
//! GNOME or KDE session.

use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use reis::PendingRequestResult;
use reis::ei;
use reis::event::{DeviceCapability, EiEvent, EiEventConverter};
use reis::handshake::EiHandshaker;

use crate::error::{Error, Result};
use crate::input::probe::{self, DEFAULT_RELEASE_TIMEOUT, ModifierProbe};
use crate::input::uinput::uinput_state;
use crate::input::{InputBackend, KeySender, KeymapSource, Timing, best_layout, portal};
use crate::keys::{Chord, Modifiers};
use crate::layout::{KeyPosition, Layout};
use crate::status::BackendState;
use crate::wl::{self, WakerRead, WakerWrite};

/// How long the EIS server gets to complete the handshake and offer a keyboard.
const SETUP_TIMEOUT: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 5 });
/// How long one batch of key events may take to be written.
const REPLY_TIMEOUT: Duration = Duration::from_secs(2);

/// How to connect the libei backend.
#[derive(Clone, Debug)]
pub struct LibeiOptions {
    /// A token from an earlier session ([`LibeiSender::restore_token`]);
    /// with a valid one the desktop grants access without a dialog.
    pub restore_token: Option<String>,
    /// A file to keep the restore token in. When set, the token is read
    /// from it (unless [`restore_token`](Self::restore_token) is given) and
    /// the new token is written back after a successful connection, with
    /// mode 0600. Put it in the application's state directory.
    pub token_file: Option<PathBuf>,
    /// How long the user gets to answer the desktop's permission dialog.
    pub dialog_timeout: Duration,
    /// The client name shown by the compositor.
    pub name: String,
}

impl Default for LibeiOptions {
    fn default() -> Self {
        LibeiOptions {
            restore_token: None,
            token_file: None,
            dialog_timeout: Duration::from_secs(120),
            name: "Sextant".into(),
        }
    }
}

/// The connection's condition, shared between the worker and the handle.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Link {
    /// The keyboard device is resumed: events may be sent.
    Ready,
    /// The compositor paused or removed the device.
    Paused,
    /// The connection is gone.
    Closed(String),
}

enum Command {
    /// Key events as (evdev code, pressed), one frame each.
    Keys(Vec<(u32, bool)>, Sender<Result<()>>),
    Stop,
}

/// What the worker reports once a keyboard is usable: the first, and any that replaces it.
struct Ready {
    keymap: Option<String>,
}

/// A keyboard device the server offers.
struct Keyboard {
    device: reis::event::Device,
    proxy: ei::Keyboard,
    keymap: Option<String>,
    resumed: bool,
    announced: bool,
}

fn now_us() -> u64 {
    let now = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
    (now.tv_sec as u64) * 1_000_000 + (now.tv_nsec as u64) / 1_000
}

fn read_keymap(keymap: &reis::event::Keymap) -> Option<String> {
    if keymap.type_ != ei::keyboard::KeymapType::Xkb {
        return None;
    }
    wl::keymap_text(keymap.fd.try_clone().ok()?, keymap.size)
}

fn ei_error(what: &str, err: impl std::fmt::Display) -> Error {
    Error::Disconnected(format!("EIS {what}: {err}"))
}

struct Worker {
    context: ei::Context,
    commands: Receiver<Command>,
    wake: WakerRead,
    link: Arc<Mutex<Link>>,
}

impl Worker {
    fn set_link(&self, link: Link) {
        *self.link.lock().unwrap_or_else(|e| e.into_inner()) = link;
    }

    /// Waits for the socket (or a wake-up). Returns false on timeout.
    fn wait(&self, deadline: Option<Instant>) -> Result<bool> {
        let timeout = deadline.map(|d| d.saturating_duration_since(Instant::now()));
        let ready = wl::poll_readable(&[self.context.as_fd(), self.wake.fd()], timeout)?;
        if ready[1] {
            self.wake.drain();
        }
        if ready[0] {
            match self.context.read() {
                Ok(_) => {}
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(err) if err.kind() == std::io::ErrorKind::UnexpectedEof => {
                    return Err(Error::Disconnected(
                        "the compositor closed the EIS connection".into(),
                    ));
                }
                Err(err) => return Err(ei_error("read", err)),
            }
        }
        Ok(ready[0] || ready[1])
    }

    fn run(self, name: &str, announce: &Sender<Result<Ready>>) -> Result<()> {
        let setup_deadline = Instant::now() + SETUP_TIMEOUT;
        let timed_out = |what: &str| {
            Error::unsupported(
                "EIS keyboard",
                format!("the compositor did not {what} within {} s", SETUP_TIMEOUT.as_secs()),
            )
        };

        // Handshake: versions, our name, and that we are a sender.
        let mut handshaker = EiHandshaker::new(name, ei::handshake::ContextType::Sender);
        let response = 'handshake: loop {
            while let Some(pending) = self.context.pending_event() {
                let event = match pending {
                    PendingRequestResult::Request(event) => event,
                    PendingRequestResult::ParseError(err) => {
                        return Err(ei_error("handshake", err));
                    }
                    PendingRequestResult::InvalidObject(_) => continue,
                };
                if let Some(response) = handshaker
                    .handle_event(event)
                    .map_err(|err| ei_error("handshake", err))?
                {
                    break 'handshake response;
                }
            }
            if !self.wait(Some(setup_deadline))? && Instant::now() >= setup_deadline {
                return Err(timed_out("complete the EI handshake"));
            }
        };

        let mut converter = EiEventConverter::new(&self.context, response);
        // The first is in use; the others wait for it to be removed.
        let mut keyboards: Vec<Keyboard> = Vec::new();
        let mut emulating = false;
        let mut sequence = 1u32;
        let mut announced = false;

        loop {
            while let Some(pending) = self.context.pending_event() {
                match pending {
                    PendingRequestResult::Request(event) => converter
                        .handle_event(event)
                        .map_err(|err| ei_error("protocol", err))?,
                    PendingRequestResult::ParseError(err) => {
                        return Err(ei_error("protocol", err));
                    }
                    PendingRequestResult::InvalidObject(_) => {}
                }
            }
            while let Some(event) = converter.next_event() {
                match event {
                    EiEvent::SeatAdded(added) => {
                        added
                            .seat
                            .bind_capabilities(DeviceCapability::Keyboard.into());
                    }
                    EiEvent::DeviceAdded(added) => {
                        if let Some(proxy) = added.device.interface::<ei::Keyboard>() {
                            keyboards.push(Keyboard {
                                keymap: added.device.keymap().and_then(read_keymap),
                                device: added.device,
                                proxy,
                                resumed: false,
                                announced: false,
                            });
                        }
                    }
                    EiEvent::DeviceResumed(event) => {
                        if let Some(at) = keyboards.iter().position(|k| k.device == event.device) {
                            keyboards[at].resumed = true;
                            emulating &= at != 0;
                        }
                    }
                    EiEvent::DevicePaused(event) => {
                        if let Some(at) = keyboards.iter().position(|k| k.device == event.device) {
                            keyboards[at].resumed = false;
                            emulating &= at != 0;
                        }
                    }
                    EiEvent::DeviceRemoved(event) => {
                        if let Some(at) = keyboards.iter().position(|k| k.device == event.device) {
                            keyboards.remove(at);
                            emulating &= at != 0;
                        }
                    }
                    EiEvent::Disconnected(event) => {
                        return Err(Error::Disconnected(format!(
                            "the compositor ended the EIS session ({:?}{})",
                            event.reason,
                            event
                                .explanation
                                .map(|text| format!(": {text}"))
                                .unwrap_or_default()
                        )));
                    }
                    _ => {}
                }
            }
            match keyboards.first_mut().filter(|k| k.resumed) {
                Some(keyboard) => {
                    if !keyboard.announced {
                        keyboard.announced = true;
                        announced = true;
                        let _ = announce.send(Ok(Ready {
                            keymap: keyboard.keymap.take(),
                        }));
                    }
                    self.set_link(Link::Ready);
                }
                None => self.set_link(Link::Paused),
            }
            self.context
                .flush()
                .map_err(|err| ei_error("write", err))?;

            loop {
                match self.commands.try_recv() {
                    Ok(Command::Keys(keys, reply)) => {
                        let result = match keyboards.first() {
                            Some(Keyboard { device, proxy, resumed: true, .. }) => {
                                let serial = converter.connection().serial();
                                if !emulating {
                                    device.device().start_emulating(serial, sequence);
                                    sequence = sequence.wrapping_add(1);
                                    emulating = true;
                                }
                                for (code, down) in keys {
                                    let state = if down {
                                        ei::keyboard::KeyState::Press
                                    } else {
                                        ei::keyboard::KeyState::Released
                                    };
                                    proxy.key(code, state);
                                    device.device().frame(serial, now_us());
                                }
                                self.context
                                    .flush()
                                    .map_err(|err| ei_error("write", err))
                            }
                            _ => Err(paused_error()),
                        };
                        let failed = result.as_ref().err().map(ToString::to_string);
                        let fatal = matches!(result, Err(Error::Disconnected(_)));
                        let _ = reply.send(result);
                        if fatal {
                            return Err(Error::Disconnected(failed.unwrap_or_default()));
                        }
                    }
                    Ok(Command::Stop) | Err(TryRecvError::Disconnected) => {
                        if let Some(Keyboard { device, .. }) = keyboards.first()
                            && emulating
                        {
                            device
                                .device()
                                .stop_emulating(converter.connection().serial());
                        }
                        converter.connection().connection().disconnect();
                        let _ = self.context.flush();
                        return Ok(());
                    }
                    Err(TryRecvError::Empty) => break,
                }
            }

            if !announced && Instant::now() >= setup_deadline {
                return Err(timed_out("offer a keyboard device"));
            }
            self.wait((!announced).then_some(setup_deadline))?;
        }
    }
}

fn paused_error() -> Error {
    Error::unsupported(
        "EIS keyboard",
        "the compositor has paused Sextant's emulated keyboard (screen locked, or the remote-control \
         session was suspended); it resumes by itself",
    )
}

/// An emulated keyboard on the compositor's EIS socket.
///
/// The compositor treats it like one more keyboard, so, as with uinput:
///
/// * Key codes are interpreted with the layout the EIS server announces for
///   the device (falling back to the seat keymap, then US QWERTY).
/// * Only characters reachable with at most Shift can be typed.
/// * Modifiers the user physically holds cannot be released;
///   [`KeySender::release_modifiers`] waits for the user to let go.
pub struct LibeiSender {
    commands: Sender<Command>,
    announced: Receiver<Result<Ready>>,
    waker: WakerWrite,
    thread: Option<JoinHandle<()>>,
    link: Arc<Mutex<Link>>,
    layout: Layout,
    source: KeymapSource,
    held: Modifiers,
    timing: Timing,
    probe: Option<Box<dyn ModifierProbe>>,
    probe_error: Option<String>,
    release_timeout: Duration,
    restore_token: Option<String>,
    /// Why the restore token could not be saved, when it could not.
    token_error: Option<String>,
    /// Keeps the portal session (and with it the EIS connection) alive.
    session: Option<portal::Session>,
}

impl std::fmt::Debug for LibeiSender {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LibeiSender")
            .field("source", &self.source)
            .field("held", &self.held)
            .field("portal", &self.session.is_some())
            .finish()
    }
}

/// The socket named by `LIBEI_SOCKET` (absolute, or relative to
/// `XDG_RUNTIME_DIR`), the convention libei itself follows.
fn env_socket() -> Option<PathBuf> {
    let path = PathBuf::from(std::env::var_os("LIBEI_SOCKET").filter(|v| !v.is_empty())?);
    if path.is_absolute() {
        return Some(path);
    }
    Some(PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR")?).join(path))
}

impl LibeiSender {
    /// Connects with default options: asks through the RemoteDesktop portal
    /// and blocks until the user has answered the desktop's dialog.
    pub fn connect() -> Result<LibeiSender> {
        Self::connect_with(&LibeiOptions::default())
    }

    /// Connects through the RemoteDesktop portal (or directly to
    /// `LIBEI_SOCKET` when that is set, as libei clients do).
    ///
    /// Blocks while the desktop's permission dialog is open, for at most
    /// `options.dialog_timeout`; call it off the UI thread. Errors:
    /// [`Error::Unsupported`] when there is no portal or it is too old,
    /// [`Error::PermissionDenied`] when the user declined,
    /// [`Error::Timeout`] when the dialog was not answered.
    pub fn connect_with(options: &LibeiOptions) -> Result<LibeiSender> {
        if let Some(path) = env_socket() {
            let stream = UnixStream::connect(&path).map_err(|err| {
                Error::unsupported(
                    "EIS socket",
                    format!("LIBEI_SOCKET names {} but it cannot be opened: {err}", path.display()),
                )
            })?;
            return Self::from_stream(stream, &options.name);
        }
        let stored = options.restore_token.clone().or_else(|| {
            let text = std::fs::read_to_string(options.token_file.as_ref()?).ok()?;
            Some(text.trim().to_string()).filter(|token| !token.is_empty())
        });
        let (session, stream) = portal::open(stored, options.dialog_timeout)?;
        Self::with_session(session, stream, options)
    }

    pub(crate) fn with_session(
        session: portal::Session,
        stream: Result<UnixStream>,
        options: &LibeiOptions,
    ) -> Result<LibeiSender> {
        // Saved before anything can fail: the token this session was restored with is spent.
        let mut token_error = None;
        if let (Some(file), Some(token)) = (&options.token_file, &session.restore_token) {
            // Losing the token only costs the user another dialog; say so
            // in the state rather than fail a working connection.
            if let Err(err) = store_token(file, token) {
                token_error = Some(format!(
                    "the permission token could not be saved to {} ({err}); the desktop will ask again next time",
                    file.display()
                ));
            }
        }
        let mut sender = Self::from_stream(stream?, &options.name)?;
        sender.restore_token = session.restore_token.clone();
        sender.token_error = token_error;
        sender.session = Some(session);
        Ok(sender)
    }

    /// Speaks EI on an already connected socket.
    pub fn from_stream(stream: UnixStream, name: &str) -> Result<LibeiSender> {
        let context = ei::Context::new(stream)?;
        let (commands, inbox) = channel();
        let (wake, waker) = wl::waker()?;
        let link = Arc::new(Mutex::new(Link::Paused));
        let (announce, announced) = channel();
        let worker = Worker {
            context,
            commands: inbox,
            wake,
            link: Arc::clone(&link),
        };
        let name = name.to_string();
        let thread = std::thread::Builder::new()
            .name("sextant-libei".into())
            .spawn(move || {
                let link = Arc::clone(&worker.link);
                let outcome = worker.run(&name, &announce);
                let reason = match outcome {
                    Ok(()) => "closed".to_string(),
                    Err(err) => {
                        let text = err.to_string();
                        // Before the keyboard was announced, connect() is
                        // still waiting for this.
                        let _ = announce.send(Err(err));
                        text
                    }
                };
                *link.lock().unwrap_or_else(|e| e.into_inner()) = Link::Closed(reason);
            })?;
        let ready = announced
            .recv_timeout(SETUP_TIMEOUT + Duration::from_secs(1))
            .map_err(|_| Error::Timeout("the EIS server did not offer a keyboard".into()))
            .and_then(|ready| ready);
        let ready = match ready {
            Ok(ready) => ready,
            Err(err) => {
                let _ = commands.send(Command::Stop);
                waker.wake();
                let _ = thread.join();
                return Err(err);
            }
        };
        let (layout, source) = layout_of(ready)?;
        let (probe, probe_error) = match probe::modifier_probe() {
            Ok(probe) => (Some(probe), None),
            Err(err) => (None, Some(err.to_string())),
        };
        Ok(LibeiSender {
            commands,
            announced,
            waker,
            thread: Some(thread),
            link,
            layout,
            source,
            held: Modifiers::NONE,
            timing: Timing::default(),
            probe,
            probe_error,
            release_timeout: DEFAULT_RELEASE_TIMEOUT,
            restore_token: None,
            token_error: None,
            session: None,
        })
    }

    /// The token that restores this permission without a dialog; store it
    /// and pass it as [`LibeiOptions::restore_token`] next time (or let
    /// [`LibeiOptions::token_file`] do both).
    pub fn restore_token(&self) -> Option<&str> {
        self.restore_token.as_deref()
    }

    /// Where the layout used for key lookup came from.
    pub fn keymap_source(&self) -> KeymapSource {
        self.source
    }

    fn link(&self) -> Link {
        self.link.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn closed(&self) -> Error {
        match self.link() {
            Link::Closed(reason) => Error::Disconnected(format!("libei: {reason}")),
            _ => Error::Disconnected("libei: the worker stopped".into()),
        }
    }

    /// Takes over the layout of a keyboard that replaced the one in use. Nothing is held on it.
    fn follow_keyboard(&mut self) -> Result<()> {
        while let Ok(Ok(ready)) = self.announced.try_recv() {
            (self.layout, self.source) = layout_of(ready)?;
            self.held = Modifiers::NONE;
        }
        Ok(())
    }

    fn emit(&mut self, evdev_code: u32, down: bool) -> Result<()> {
        let (reply, answer) = channel();
        self.commands
            .send(Command::Keys(vec![(evdev_code, down)], reply))
            .map_err(|_| self.closed())?;
        self.waker.wake();
        match answer.recv_timeout(REPLY_TIMEOUT) {
            Ok(result) => result,
            Err(_) => Err(self.closed()),
        }
    }

    /// Resolves a key position, insisting that its level needs at most Shift.
    fn checked(&self, pos: Option<KeyPosition>, what: &str) -> Result<(KeyPosition, bool)> {
        let pos = pos.ok_or_else(|| Error::Unmappable(what.to_string()))?;
        let shift = self.layout.masks().shift;
        if pos.group != 0 || pos.level_mods & !shift != 0 {
            return Err(Error::Unmappable(format!(
                "{what} (needs a layout switch or AltGr)"
            )));
        }
        Ok((pos, pos.level_mods != 0))
    }

    fn set_modifier(&mut self, modifier: Modifiers, down: bool) -> Result<()> {
        if self.held.contains(modifier) == down {
            return Ok(());
        }
        // The key the layout gives the modifier: with Ctrl and Caps Lock swapped, Ctrl is
        // where Caps Lock is printed, and the US position would toggle Caps Lock.
        let code = self.layout.modifier_evdev(modifier);
        self.emit(code, down)?;
        self.held = if down {
            self.held | modifier
        } else {
            self.held.without(modifier)
        };
        std::thread::sleep(self.timing.gap);
        Ok(())
    }
}

/// The layout the server announced for a keyboard, else the best guess.
fn layout_of(ready: Ready) -> Result<(Layout, KeymapSource)> {
    let from_server = ready
        .keymap
        .and_then(|text| Layout::from_keymap_string(&text).ok())
        .filter(Layout::is_complete);
    Ok(match from_server {
        Some(layout) => (layout, KeymapSource::Seat),
        None => {
            let chosen = best_layout()?;
            (chosen.layout, chosen.source)
        }
    })
}

fn store_token(file: &std::path::Path, token: &str) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut out = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(file)?;
    out.write_all(token.as_bytes())
}

impl KeySender for LibeiSender {
    fn backend(&self) -> InputBackend {
        InputBackend::Libei
    }

    fn timing(&self) -> Timing {
        self.timing
    }

    fn set_timing(&mut self, timing: Timing) {
        self.timing = timing;
    }

    fn press(&mut self, chord: &Chord) -> Result<()> {
        self.follow_keyboard()?;
        let (pos, shift) = self.checked(
            self.layout.find_key_or_us_position(chord.key),
            &format!("`{chord}`"),
        )?;
        let mods = if shift {
            chord.mods | Modifiers::SHIFT
        } else {
            chord.mods
        };
        for modifier in mods.iter() {
            self.set_modifier(modifier, true)?;
        }
        self.emit(pos.evdev(), true)
    }

    fn release(&mut self, chord: &Chord) -> Result<()> {
        self.follow_keyboard()?;
        let (pos, _) = self.checked(
            self.layout.find_key_or_us_position(chord.key),
            &format!("`{chord}`"),
        )?;
        self.emit(pos.evdev(), false)?;
        // Shift may have been added implicitly by `press`, so drop everything we hold.
        for modifier in self.held.iter() {
            self.set_modifier(modifier, false)?;
        }
        Ok(())
    }

    fn type_text(&mut self, text: &str) -> Result<()> {
        self.follow_keyboard()?;
        // Validate first so that nothing is typed when part of the text is impossible.
        let mut plan = Vec::new();
        // A Windows line end is one Enter, as SendInput types it.
        for c in text.chars().filter(|c| *c != '\r') {
            plan.push(self.checked(self.layout.find_char(c), &format!("{c:?}"))?);
        }
        for (pos, shift) in plan {
            self.set_modifier(Modifiers::SHIFT, shift)?;
            self.emit(pos.evdev(), true)?;
            std::thread::sleep(self.timing.hold);
            self.emit(pos.evdev(), false)?;
            std::thread::sleep(self.timing.gap);
        }
        self.set_modifier(Modifiers::SHIFT, false)
    }

    fn release_modifiers(&mut self, mods: Modifiers) -> Result<()> {
        for modifier in mods.iter() {
            self.set_modifier(modifier, false)?;
        }
        probe::wait_released(self.probe.as_mut(), mods, self.release_timeout)
    }

    fn can_release_foreign_modifiers(&self) -> bool {
        false
    }

    fn state(&self) -> BackendState {
        match self.link() {
            Link::Closed(reason) => BackendState::unavailable(
                format!("the EIS connection ended: {reason}"),
                "Sextant reconnects on the next key it sends; if the desktop asks again, allow keyboard access",
            ),
            Link::Paused => BackendState::degraded(
                "the compositor has paused Sextant's emulated keyboard (screen locked or session suspended)",
            ),
            Link::Ready => match &self.token_error {
                Some(why) => BackendState::degraded(why.clone()),
                None => uinput_state(self.probe_error.as_deref(), self.source),
            },
        }
    }

    fn set_modifier_probe(&mut self, probe: Option<Box<dyn ModifierProbe>>) {
        self.probe_error = probe
            .is_none()
            .then(|| "the modifier probe was removed".to_string());
        self.probe = probe;
    }

    fn set_release_timeout(&mut self, timeout: Duration) {
        self.release_timeout = timeout;
    }
}

impl Drop for LibeiSender {
    fn drop(&mut self) {
        for modifier in self.held.iter() {
            let _ = self.set_modifier(modifier, false);
        }
        let _ = self.commands.send(Command::Stop);
        self.waker.wake();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// An in-process EIS server (the server half of `reis`) for tests.
#[cfg(test)]
pub(crate) mod fake_eis {
    use std::os::fd::AsFd;
    use std::os::unix::net::UnixStream;
    use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
    use std::sync::{Arc, Mutex};
    use std::thread::JoinHandle;
    use std::time::Duration;

    use reis::PendingRequestResult;
    use reis::eis;
    use reis::handshake::EisHandshaker;
    use reis::request::{DeviceCapability, EisRequest, EisRequestConverter};

    use crate::wl::{self, WakerWrite};

    /// What the server received.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) enum Seen {
        StartEmulating,
        Key(u32, bool),
    }

    pub(crate) enum Control {
        Pause,
        Resume,
        /// Adds a keyboard with this keymap.
        Add(String),
        /// Removes the keyboard added first.
        Remove,
        Close,
    }

    pub(crate) struct FakeEis {
        pub(crate) log: Arc<Mutex<Vec<Seen>>>,
        control: Sender<Control>,
        waker: WakerWrite,
        thread: Option<JoinHandle<()>>,
    }

    impl FakeEis {
        pub(crate) fn send(&self, control: Control) {
            let _ = self.control.send(control);
            self.waker.wake();
        }

        pub(crate) fn keys(&self) -> Vec<Seen> {
            self.log.lock().unwrap().clone()
        }

        /// Waits until `count` entries were received and returns them.
        pub(crate) fn wait_for(&self, count: usize) -> Vec<Seen> {
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            loop {
                let seen = self.keys();
                if seen.len() >= count {
                    return seen;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "the EIS server saw only {seen:?}"
                );
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }

    impl Drop for FakeEis {
        fn drop(&mut self) {
            self.send(Control::Close);
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }

    fn run(
        stream: UnixStream,
        keymap: Option<String>,
        log: &Mutex<Vec<Seen>>,
        control: &Receiver<Control>,
        wake: &wl::WakerRead,
    ) {
        let context = eis::Context::new(stream).unwrap();
        let mut handshaker = Some(EisHandshaker::new(&context, 1));
        let mut converter: Option<EisRequestConverter> = None;
        let mut seat = None;
        let mut devices: Vec<reis::request::Device> = Vec::new();
        // Keymap files stay open until the message naming them was flushed.
        let mut keymap_fds = Vec::new();
        let add = |seat: &reis::request::Seat, keymap: Option<&String>, fds: &mut Vec<_>| {
            let added = seat.add_device(
                Some("keyboard"),
                eis::device::DeviceType::Virtual,
                DeviceCapability::Keyboard.into(),
                |device| {
                    if let Some(text) = keymap {
                        let keyboard = device.interface::<eis::Keyboard>().unwrap();
                        let (fd, size) = wl::memfd_with(text).unwrap();
                        keyboard.keymap(eis::keyboard::KeymapType::Xkb, size, fd.as_fd());
                        fds.push(fd);
                    }
                },
            );
            added.resumed();
            added
        };
        loop {
            while let Some(pending) = context.pending_request() {
                let PendingRequestResult::Request(request) = pending else {
                    continue;
                };
                if let Some(converter) = &mut converter {
                    converter.handle_request(request).unwrap();
                } else if let Some(response) = handshaker
                    .as_mut()
                    .unwrap()
                    .handle_request(request)
                    .unwrap()
                {
                    handshaker = None;
                    let new = EisRequestConverter::new(&context, response, 1);
                    seat = Some(
                        new.handle()
                            .add_seat(Some("default"), DeviceCapability::Keyboard.into()),
                    );
                    converter = Some(new);
                }
            }
            if let Some(converter) = &mut converter {
                while let Some(request) = converter.next_request() {
                    match request {
                        EisRequest::Bind(bind) if devices.is_empty() => {
                            devices.push(add(&bind.seat, keymap.as_ref(), &mut keymap_fds));
                        }
                        EisRequest::DeviceStartEmulating(_) => {
                            log.lock().unwrap().push(Seen::StartEmulating);
                        }
                        EisRequest::KeyboardKey(key) => log.lock().unwrap().push(Seen::Key(
                            key.key,
                            key.state == eis::keyboard::KeyState::Press,
                        )),
                        EisRequest::Disconnect => return,
                        _ => {}
                    }
                }
            }
            let _ = context.flush();
            keymap_fds.clear();
            loop {
                match control.try_recv() {
                    Ok(Control::Pause) => {
                        if let Some(device) = devices.first() {
                            device.paused();
                        }
                    }
                    Ok(Control::Resume) => {
                        if let Some(device) = devices.first() {
                            device.resumed();
                        }
                    }
                    Ok(Control::Add(keymap)) => {
                        devices.push(add(seat.as_ref().unwrap(), Some(&keymap), &mut keymap_fds));
                    }
                    Ok(Control::Remove) => devices.remove(0).remove(),
                    Ok(Control::Close) | Err(TryRecvError::Disconnected) => return,
                    Err(TryRecvError::Empty) => break,
                }
            }
            let _ = context.flush();
            let ready = wl::poll_readable(&[context.as_fd(), wake.fd()], None).unwrap();
            if ready[1] {
                wake.drain();
            }
            if ready[0] && context.read().is_err() {
                return;
            }
        }
    }

    /// Serves one client on `stream`, announcing `keymap` for the keyboard.
    pub(crate) fn serve(stream: UnixStream, keymap: Option<String>) -> FakeEis {
        let log = Arc::new(Mutex::new(Vec::new()));
        let (control, inbox) = channel();
        let (wake, waker) = wl::waker().unwrap();
        let thread_log = Arc::clone(&log);
        let thread = std::thread::spawn(move || run(stream, keymap, &thread_log, &inbox, &wake));
        FakeEis {
            log,
            control,
            waker,
            thread: Some(thread),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fake_eis::{Control, FakeEis, Seen, serve};
    use super::*;
    use crate::input::probe::tests::FakeProbe;
    use crate::input::resilient::is_connection_error;

    const LCTRL: u32 = 29;
    const LSHIFT: u32 = 42;
    const KEY_C: u32 = 46;

    fn key(code: u32, down: bool) -> Seen {
        Seen::Key(code, down)
    }

    fn nothing_held() -> Option<Box<dyn ModifierProbe>> {
        Some(Box::new(FakeProbe {
            held: Modifiers::NONE,
            release_at: None,
        }))
    }

    fn pair(layout: &str) -> (FakeEis, LibeiSender) {
        let (server, client) = UnixStream::pair().unwrap();
        let keymap = Layout::named(layout, "").unwrap().keymap_text().to_string();
        let server = serve(server, Some(keymap));
        let mut sender = LibeiSender::from_stream(client, "sextant-test").unwrap();
        sender.set_timing(Timing::INSTANT);
        sender.set_modifier_probe(nothing_held());
        (server, sender)
    }

    fn wait_state(sender: &LibeiSender, label: &str) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while sender.state().label() != label {
            assert!(
                Instant::now() < deadline,
                "state stayed {} instead of {label}",
                sender.state()
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn chords_and_text_reach_the_eis_server() {
        let (server, mut sender) = pair("us");
        assert_eq!(sender.backend(), InputBackend::Libei);
        assert_eq!(sender.keymap_source(), KeymapSource::Seat);
        assert!(sender.state().is_working(), "{}", sender.state());

        sender.tap(&"ctrl+c".parse().unwrap()).unwrap();
        assert_eq!(
            server.wait_for(5),
            [
                Seen::StartEmulating,
                key(LCTRL, true),
                key(KEY_C, true),
                key(KEY_C, false),
                key(LCTRL, false),
            ]
        );
        sender.type_text("Hi").unwrap();
        // KEY_H = 35, KEY_I = 23; Shift only around the capital.
        assert_eq!(
            server.wait_for(11)[5..],
            [
                key(LSHIFT, true),
                key(35, true),
                key(35, false),
                key(LSHIFT, false),
                key(23, true),
                key(23, false),
            ]
        );
        // Characters the layout lacks are refused before anything is typed.
        assert!(matches!(sender.type_text("a✓"), Err(Error::Unmappable(_))));
        assert_eq!(server.keys().len(), 11);
        // A Windows line end is one Enter (KEY_ENTER = 28), as on Windows.
        sender.type_text("\r\n").unwrap();
        assert_eq!(server.wait_for(13)[11..], [key(28, true), key(28, false)]);
    }

    #[test]
    fn key_codes_follow_the_keymap_the_server_announces() {
        let (server, mut sender) = pair("fr");
        // On AZERTY the Q key sits where US has A (KEY_A = 30).
        sender.tap(&"q".parse().unwrap()).unwrap();
        assert_eq!(server.wait_for(3)[1..], [key(30, true), key(30, false)]);
    }

    #[test]
    fn a_keyboard_that_replaces_another_brings_its_keymap() {
        let french = Layout::named("fr", "").unwrap().keymap_text().to_string();
        // Removed before the new one is added, and after.
        for controls in [[Control::Remove, Control::Add(french.clone())], [Control::Add(french), Control::Remove]] {
            let (server, mut sender) = pair("us");
            sender.type_text("q").unwrap();
            assert_eq!(server.wait_for(3)[1..], [key(16, true), key(16, false)]);
            for control in controls {
                server.send(control);
            }
            // KEY_A = 30, where AZERTY has its Q. Keys sent while the change is under way are lost.
            let deadline = Instant::now() + Duration::from_secs(5);
            while !server.keys().ends_with(&[key(30, true), key(30, false)]) {
                assert!(Instant::now() < deadline, "{:?}", server.keys());
                let _ = sender.type_text("q");
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }

    #[test]
    fn pause_and_resume_are_followed() {
        let (server, mut sender) = pair("us");
        sender.tap(&"a".parse().unwrap()).unwrap();
        server.wait_for(3);

        server.send(Control::Pause);
        wait_state(&sender, "degraded");
        let err = sender.tap(&"a".parse().unwrap()).unwrap_err();
        assert!(matches!(err, Error::Unsupported { .. }), "{err:?}");
        // A pause is not a lost connection: no reconnect (and no new dialog).
        assert!(!is_connection_error(&err));
        assert_eq!(server.keys().len(), 3);

        server.send(Control::Resume);
        wait_state(&sender, "working");
        sender.tap(&"a".parse().unwrap()).unwrap();
        // Emulation is started afresh after a resume.
        assert_eq!(
            server.wait_for(6)[3..],
            [Seen::StartEmulating, key(30, true), key(30, false)]
        );
    }

    #[test]
    fn a_closed_connection_is_reported_as_such() {
        let (server, mut sender) = pair("us");
        drop(server);
        wait_state(&sender, "unavailable");
        let err = sender.tap(&"a".parse().unwrap()).unwrap_err();
        assert!(is_connection_error(&err), "{err:?}");
        assert!(sender.state().remedy().is_some());
    }

    #[test]
    fn held_hotkey_modifiers_are_waited_for_and_never_sent_along() {
        let (server, mut sender) = pair("us");
        sender.set_release_timeout(Duration::from_millis(40));
        // Alt stays down: the chord is refused and nothing reaches the game.
        sender.set_modifier_probe(Some(Box::new(FakeProbe {
            held: Modifiers::ALT,
            release_at: None,
        })));
        let err = sender
            .tap_clean(&"ctrl+c".parse().unwrap(), Modifiers::ALT)
            .unwrap_err();
        assert!(matches!(err, Error::Timeout(_)), "{err:?}");
        assert!(server.keys().is_empty());
        // Alt is let go shortly after: the chord goes out, without Alt.
        sender.set_release_timeout(Duration::from_secs(2));
        sender.set_modifier_probe(Some(Box::new(FakeProbe {
            held: Modifiers::ALT,
            release_at: Some(Instant::now() + Duration::from_millis(30)),
        })));
        sender
            .tap_clean(&"ctrl+c".parse().unwrap(), Modifiers::ALT)
            .unwrap();
        assert_eq!(
            server.wait_for(5)[1..],
            [
                key(LCTRL, true),
                key(KEY_C, true),
                key(KEY_C, false),
                key(LCTRL, false),
            ]
        );
        // Without any probe the sender says so instead of guessing.
        sender.set_modifier_probe(None);
        assert_eq!(sender.state().label(), "degraded");
        let err = sender
            .tap_clean(&"ctrl+c".parse().unwrap(), Modifiers::ALT)
            .unwrap_err();
        assert!(matches!(err, Error::Unsupported { .. }), "{err:?}");
    }

    #[test]
    fn a_server_that_offers_no_keyboard_is_an_error_with_a_reason() {
        // The peer never speaks EI at all.
        let (_silent, client) = UnixStream::pair().unwrap();
        let err = LibeiSender::from_stream(client, "sextant-test").unwrap_err();
        assert!(
            matches!(err, Error::Unsupported { .. } | Error::Timeout(_)),
            "{err:?}"
        );
    }
}
