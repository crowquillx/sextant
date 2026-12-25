//! Clipboard access that does not need keyboard focus.
//!
//! On Windows the Win32 clipboard serves any process at any time
//! ([`ClipboardProtocol::Win32`]): changes arrive as `WM_CLIPBOARDUPDATE`
//! (`AddClipboardFormatListener`), backed by `GetClipboardSequenceNumber`,
//! and text Sextant writes is marked to stay out of the clipboard history
//! and cloud clipboard.
//!
//! On Linux, regular Wayland clients may only touch the clipboard while
//! focused, which an overlay never is while the game has focus. Three
//! mechanisms lift that restriction, tried in this order:
//!
//! 1. `ext-data-control-v1`
//! 2. `wlr-data-control-unstable-v1`
//! 3. the X11 `CLIPBOARD` selection on the compositor's XWayland server
//!    ([`ClipboardProtocol::X11`]), for compositors with neither protocol
//!    (GNOME). The game is an X11 client, so its Ctrl+C lands there directly
//!    and it reads Ctrl+V from there.
//!
//! A background thread owns the connection, follows every selection change
//! and reads its text, so waiting for "the game answered Ctrl+C" is event
//! driven. When the connection drops (compositor or XWayland restart) the
//! thread reconnects with backoff; [`Clipboard::state`] says where it stands.
//!
//! [`Clipboard::with_restored`] puts the clipboard back after Sextant used it.
//! On Linux that includes content in other formats (an image, copied files,
//! rich text), asked for before and offered again after; on Windows text
//! only. [`BorrowedClipboard`] does the same without keeping its user waiting
//! for a slow owner or a late copy. On Linux, too, what Sextant put on the clipboard passes through it on
//! each read, so [`Clipboard::wait_for_read_since`] tells when the game has
//! pasted it.
//!
//! ```no_run
//! use std::time::Duration;
//! use sextant_platform::clipboard::Clipboard;
//!
//! let clipboard = Clipboard::connect()?;
//! let item = clipboard.with_restored(|cb| {
//!     let mark = cb.mark();
//!     // ... send Ctrl+C to the game here ...
//!     cb.wait_for_change_since(mark, Duration::from_millis(250), |text| text.contains("Rarity:"))
//! });
//! # Ok::<(), sextant_platform::Error>(())
//! ```

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

#[cfg(target_os = "linux")]
mod wayland;
#[cfg(windows)]
mod win32;
#[cfg(target_os = "linux")]
mod x11;

use crate::error::{Error, Result};
use crate::status::{BackendState, BackendStatus, Backoff};
use crate::wake::{self, WakerRead, WakerWrite};

/// Upper bound on how much clipboard text is read.
const MAX_TEXT: usize = 4 * 1024 * 1024;
/// Upper bounds on what [`Clipboard::save`] keeps: formats, bytes in all, and the time it takes.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
const MAX_FORMATS: usize = 32;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
const MAX_SAVED: usize = 64 * 1024 * 1024;
const SAVE_TIME: Duration = Duration::from_secs(1);
/// How long `set_text` waits for the compositor to confirm the new selection.
const SET_TIMEOUT: Duration = Duration::from_secs(2);

/// Which mechanism a [`Clipboard`] uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClipboardProtocol {
    /// `ext-data-control-v1`
    Ext,
    /// `wlr-data-control-unstable-v1`
    Wlr,
    /// The X11 `CLIPBOARD` selection through XWayland.
    ///
    /// Exact for X11 applications (the game). Text copied in a native
    /// Wayland application is seen only as far as the compositor mirrors its
    /// clipboard to X11; wlroots compositors do so while an X11 window is
    /// focused. That holds whenever the game is focused, which is when
    /// Sextant uses the clipboard.
    X11,
    /// The Win32 clipboard (Windows).
    Win32,
}

impl ClipboardProtocol {
    /// Display name.
    pub fn name(self) -> &'static str {
        match self {
            ClipboardProtocol::Ext => "ext-data-control-v1",
            ClipboardProtocol::Wlr => "wlr-data-control-unstable-v1",
            ClipboardProtocol::X11 => "X11 CLIPBOARD (XWayland)",
            ClipboardProtocol::Win32 => "Win32 clipboard",
        }
    }

    /// The limits inherent to this mechanism.
    pub fn inherent_state(self) -> BackendState {
        match self {
            ClipboardProtocol::Ext | ClipboardProtocol::Wlr | ClipboardProtocol::Win32 => {
                BackendState::Working
            }
            ClipboardProtocol::X11 => BackendState::degraded(
                "using the X11 clipboard through XWayland: exact for the game; text copied in \
                 native Wayland applications is seen only while the compositor mirrors it to X11 \
                 (on wlroots compositors: while an X11 window is focused)",
            ),
        }
    }
}

/// What to tell a user who has no clipboard path at all.
#[cfg(windows)]
const NO_CLIPBOARD_REMEDY: &str = "the Win32 clipboard could not be opened; another program may be \
     holding it open (clipboard managers, remote-desktop tools): close it, or restart Sextant";
/// What to tell a user who has no clipboard path at all.
#[cfg(target_os = "linux")]
const NO_CLIPBOARD_REMEDY: &str = "use a compositor with ext-data-control-v1 (KDE Plasma 6.2+, wlroots-style compositors, \
     Umbriel), or enable XWayland so that the X11 clipboard can be used";

/// A point in the clipboard's history, from [`Clipboard::mark`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct ClipboardMark(u64);

/// What the clipboard held at some moment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClipboardContent {
    /// Nothing is selected.
    Empty,
    /// Text.
    Text(String),
    /// Something that offers no text format (an image, files...).
    NonText,
}

/// Everything the clipboard held, in each format it was offered in, as
/// [`Clipboard::save`] read it, to put back with [`Clipboard::restore`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClipboardData {
    formats: Vec<Format>,
}

/// One format of [`ClipboardData`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Format {
    /// The MIME type (Wayland) or target (X11).
    pub(crate) name: String,
    /// The type of the X11 property it came in; the name itself elsewhere.
    pub(crate) kind: String,
    /// Bits per item of an X11 property (8, 16 or 32); 8 elsewhere.
    pub(crate) unit: u8,
    pub(crate) data: Arc<[u8]>,
}

impl ClipboardData {
    /// Data offered in the given formats: MIME types (or X11 targets) with their bytes.
    pub fn new(formats: impl IntoIterator<Item = (String, Vec<u8>)>) -> ClipboardData {
        ClipboardData {
            formats: formats
                .into_iter()
                .map(|(name, data)| Format { kind: name.clone(), name, unit: 8, data: data.into() })
                .collect(),
        }
    }

    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub(crate) fn from_formats(formats: Vec<Format>) -> ClipboardData {
        ClipboardData { formats }
    }

    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub(crate) fn formats_raw(&self) -> &[Format] {
        &self.formats
    }

    /// The formats and their bytes, in the order they were offered.
    pub fn formats(&self) -> impl Iterator<Item = (&str, &[u8])> {
        self.formats.iter().map(|f| (f.name.as_str(), &*f.data))
    }

    /// The bytes of one format.
    pub fn get(&self, name: &str) -> Option<&[u8]> {
        self.formats.iter().find(|f| f.name == name).map(|f| &*f.data)
    }

    /// The same, with `text` added in the usual text formats if it holds none: a save cut short
    /// by a slow or large format may have left the text out.
    fn with_text(mut self, text: &str) -> ClipboardData {
        const TEXT: &[&str] = &["text/plain;charset=utf-8", "UTF8_STRING", "text/plain", "STRING", "TEXT"];
        if !self.formats.iter().any(|f| TEXT.contains(&f.name.as_str())) {
            let bytes: Arc<[u8]> = text.as_bytes().into();
            // STRING is Latin-1 on X11, so it is left out; TEXT says which encoding it is in.
            let added = ["text/plain;charset=utf-8", "UTF8_STRING", "text/plain", "TEXT"].map(|name| Format {
                name: name.into(),
                kind: if name == "TEXT" { "UTF8_STRING" } else { name }.into(),
                unit: 8,
                data: Arc::clone(&bytes),
            });
            self.formats.splice(0..0, added);
        }
        self
    }
}

/// What a session answers [`Command::Save`] with.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
enum Saved {
    /// Text only, or nothing: the snapshot's content restores it.
    Plain,
    Data(ClipboardData),
    /// The owner has been asked for every format, so the clipboard may change now; what it
    /// writes comes here.
    Coming(Receiver<Saved>),
    /// The formats could not be read.
    Unreadable,
}

impl Saved {
    /// The formats, waited for if they are still coming.
    fn wait(self) -> Option<ClipboardData> {
        match self {
            Saved::Data(data) => Some(data),
            Saved::Coming(rest) => rest.recv_timeout(SAVE_TIME + SET_TIMEOUT).ok()?.wait(),
            Saved::Plain | Saved::Unreadable => None,
        }
    }
}

/// What the clipboard held, from [`Clipboard::remember`].
struct Remembered {
    content: Option<ClipboardContent>,
    formats: Option<Saved>,
    mark: ClipboardMark,
}

/// A point in the count of reads of Sextant's own clipboard content, from [`Clipboard::reads`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct ReadMark(u64);

struct Snapshot {
    /// Bumped once per selection change, after its text has been read.
    generation: u64,
    /// Bumped each time another program reads what we put on the clipboard.
    reads: u64,
    /// When the last of those reads was.
    read_at: Option<Instant>,
    content: Option<ClipboardContent>,
    /// Set while there is no working connection; waiters fail with it.
    failure: Option<String>,
    /// The mechanism in use, or last used.
    protocol: Option<ClipboardProtocol>,
    state: BackendState,
}

struct Shared {
    snapshot: Mutex<Snapshot>,
    changed: Condvar,
    /// Somebody waits for the clipboard to be put back ([`BorrowedClipboard::get`]).
    awaited: AtomicBool,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Snapshot> {
        self.snapshot
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn publish(&self, mut content: ClipboardContent) {
        // Backends read a little past the limit, and decoding Latin-1 can grow the text; past
        // it, the text could not be put back with `set_text`.
        if let ClipboardContent::Text(text) = &mut content
            && text.len() > MAX_TEXT
        {
            *text = text::truncate_utf8(std::mem::take(text), MAX_TEXT);
        }
        let mut snapshot = self.lock();
        snapshot.generation += 1;
        snapshot.content = Some(content);
        self.changed.notify_all();
    }

    /// Another program asked for what we put on the clipboard.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    fn served(&self) {
        let mut snapshot = self.lock();
        snapshot.reads += 1;
        snapshot.read_at = Some(Instant::now());
        self.changed.notify_all();
    }

    /// Marks the content as "being read": readers wait for the next publish.
    fn pending(&self) {
        self.lock().content = None;
    }

    /// A session is connected and has (or is about to have) the content.
    fn up(&self, protocol: ClipboardProtocol) {
        let mut snapshot = self.lock();
        snapshot.failure = None;
        snapshot.protocol = Some(protocol);
        snapshot.state = protocol.inherent_state();
        self.changed.notify_all();
    }

    /// No session: every waiter fails with `message` until one is back.
    fn down(&self, message: String, state: BackendState) {
        let mut snapshot = self.lock();
        snapshot.failure = Some(message);
        snapshot.state = state;
        // Whatever was known is stale; a reconnect counts as a change.
        snapshot.content = None;
        snapshot.generation += 1;
        self.changed.notify_all();
    }
}

/// Line-ending and size conventions of the Win32 clipboard, kept free of
/// Win32 so that they are tested everywhere.
#[cfg_attr(not(windows), allow(dead_code))]
mod text {
    /// Windows text formats use CR LF; lone LFs become CR LF, existing CR LF
    /// pairs stay as they are.
    pub(crate) fn to_crlf(text: &str) -> String {
        let mut out = String::with_capacity(text.len() + text.len() / 32);
        let mut previous = '\0';
        for c in text.chars() {
            if c == '\n' && previous != '\r' {
                out.push('\r');
            }
            out.push(c);
            previous = c;
        }
        out
    }

    /// CR LF pairs become LF, so that clipboard text reads the same on
    /// Windows as on Linux (where Wine already converts it).
    pub(crate) fn from_crlf(text: &str) -> String {
        text.replace("\r\n", "\n")
    }

    /// Cuts `text` to at most `max` bytes at a character boundary.
    pub(crate) fn truncate_utf8(mut text: String, max: usize) -> String {
        if text.len() > max {
            let mut end = max;
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            text.truncate(end);
        }
        text
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn line_endings_convert_both_ways() {
            assert_eq!(to_crlf("a\nb\r\nc\n"), "a\r\nb\r\nc\r\n");
            assert_eq!(to_crlf("no newline"), "no newline");
            assert_eq!(from_crlf("Rarity: Rare\r\nDoom Grip\r\n--------"), "Rarity: Rare\nDoom Grip\n--------");
            assert_eq!(from_crlf(&to_crlf("x\ny")), "x\ny");
            // A lone CR is not a line ending on either side.
            assert_eq!(from_crlf("a\rb"), "a\rb");
        }

        #[test]
        fn truncation_respects_characters() {
            assert_eq!(truncate_utf8("héllo".into(), 2), "h");
            assert_eq!(truncate_utf8("héllo".into(), 3), "hé");
            assert_eq!(truncate_utf8("abc".into(), 10), "abc");
        }
    }
}

/// How a session ended.
enum Exit {
    /// The handle was dropped.
    Stop,
    /// The connection failed; reconnect.
    Failed(String),
}

/// One live connection to a clipboard mechanism.
trait Session: Send {
    fn protocol(&self) -> ClipboardProtocol;
    /// Serves the clipboard until stopped or broken.
    fn run(self: Box<Self>, inbox: &Receiver<Command>, wake: &WakerRead) -> Exit;
}

enum Command {
    SetText(String),
    SetData(ClipboardData),
    /// Read every format of the current content (see [`Clipboard::save`]).
    Save(Sender<Saved>),
    Clear,
    Stop,
}

/// A selection owner that has not finished writing after this long is given up on.
const READ_TIMEOUT: Duration = Duration::from_secs(2);

/// Handle to the clipboard. Cheap to share by reference between threads.
///
/// Text set through this handle is served by its background thread, so (as
/// with every Wayland or X11 client) it disappears from the clipboard when
/// the handle is dropped unless a clipboard manager has copied it.
pub struct Clipboard {
    shared: Arc<Shared>,
    commands: Sender<Command>,
    waker: WakerWrite,
    thread: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for Clipboard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Clipboard")
            .field("protocol", &self.protocol())
            .field("state", &self.state())
            .finish()
    }
}

/// Connects through the best mechanism available, or the one insisted on.
#[cfg(target_os = "linux")]
fn connect_session(
    protocol: Option<ClipboardProtocol>,
    shared: &Arc<Shared>,
) -> Result<Box<dyn Session>> {
    match protocol {
        Some(ClipboardProtocol::X11) => return x11::connect(shared),
        Some(ClipboardProtocol::Win32) => {
            return Err(Error::unsupported(
                "the Win32 clipboard",
                "it exists on Windows only",
            ));
        }
        _ => {}
    }
    let wayland = match wayland::connect_wayland(protocol, shared) {
        Ok(session) => return Ok(session),
        Err(err) => err,
    };
    if protocol.is_some() {
        return Err(wayland);
    }
    x11::connect(shared).map_err(|x11| {
        Error::unsupported(
            "clipboard access without keyboard focus",
            format!("data-control: {wayland}; X11 clipboard: {x11}; {NO_CLIPBOARD_REMEDY}"),
        )
    })
}

/// Connects to the Win32 clipboard (the only mechanism on Windows).
#[cfg(windows)]
fn connect_session(
    protocol: Option<ClipboardProtocol>,
    shared: &Arc<Shared>,
) -> Result<Box<dyn Session>> {
    match protocol {
        None | Some(ClipboardProtocol::Win32) => win32::connect(shared),
        Some(other) => Err(Error::unsupported(
            other.name(),
            "this clipboard mechanism exists on Linux only; Windows uses ClipboardProtocol::Win32",
        )),
    }
}

/// Keeps a session alive: runs it, and after a failure reconnects with backoff.
fn supervise(
    first: Option<Box<dyn Session>>,
    mut connect: impl FnMut(&Arc<Shared>) -> Result<Box<dyn Session>>,
    shared: Arc<Shared>,
    inbox: Receiver<Command>,
    wake: WakerRead,
) {
    let mut backoff = Backoff::default();
    let mut next = first;
    loop {
        let session = match next.take() {
            Some(session) => Ok(session),
            None => connect(&shared),
        };
        let delay = match session {
            Ok(session) => {
                shared.up(session.protocol());
                let started = Instant::now();
                match session.run(&inbox, &wake) {
                    Exit::Stop => return,
                    Exit::Failed(reason) => {
                        if started.elapsed() > Duration::from_secs(10) {
                            backoff.succeed();
                        }
                        shared.down(
                            reason.clone(),
                            BackendState::unavailable(
                                format!("the clipboard connection was lost: {reason}"),
                                "reconnecting automatically; nothing to do unless this persists",
                            ),
                        );
                        backoff.fail()
                    }
                }
            }
            Err(err) => {
                shared.down(
                    err.to_string(),
                    BackendState::from_error(&err, NO_CLIPBOARD_REMEDY),
                );
                backoff.fail()
            }
        };
        // Wait out the delay, answering commands: requests made while down
        // fail at once (their waiters see `failure`), and Stop ends us.
        let deadline = Instant::now() + delay;
        loop {
            wake.drain();
            match inbox.try_recv() {
                Ok(Command::Stop) | Err(std::sync::mpsc::TryRecvError::Disconnected) => return,
                // A dropped Save answer tells its waiter at once.
                Ok(Command::SetText(_) | Command::SetData(_) | Command::Save(_) | Command::Clear) => continue,
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
            let Some(left) = deadline.checked_duration_since(Instant::now()) else {
                break;
            };
            if wake.wait(Some(left)).is_err() {
                return;
            }
        }
    }
}

impl Clipboard {
    /// Connects and starts following the clipboard: on Linux preferring
    /// `ext-data-control-v1`, then the wlr protocol, then the X11 clipboard
    /// through XWayland; on Windows the Win32 clipboard.
    ///
    /// Fails with [`Error::Unsupported`] when none of them is available right
    /// now. Once connected, the handle reconnects by itself after a lost
    /// connection. See [`resilient`](Self::resilient) for a handle that is
    /// created even when nothing is available yet.
    pub fn connect() -> Result<Clipboard> {
        Self::connect_with(None)
    }

    /// Like [`connect`](Self::connect), optionally insisting on one mechanism.
    pub fn connect_with(protocol: Option<ClipboardProtocol>) -> Result<Clipboard> {
        let shared = Self::new_shared();
        let session = connect_session(protocol, &shared)?;
        shared.up(session.protocol());
        Self::start(shared, Some(session), move |shared| {
            connect_session(protocol, shared)
        })
    }

    /// A handle that never fails for lack of a clipboard mechanism: it keeps
    /// trying in the background (with backoff) and reports where it stands
    /// through [`state`](Self::state). Operations fail with
    /// [`Error::Disconnected`] while nothing is connected.
    pub fn resilient() -> Result<Clipboard> {
        let shared = Self::new_shared();
        let first = match connect_session(None, &shared) {
            Ok(session) => {
                shared.up(session.protocol());
                Some(session)
            }
            Err(err) => {
                shared.down(
                    err.to_string(),
                    BackendState::from_error(&err, NO_CLIPBOARD_REMEDY),
                );
                None
            }
        };
        Self::start(shared, first, |shared| connect_session(None, shared))
    }

    fn new_shared() -> Arc<Shared> {
        Arc::new(Shared {
            snapshot: Mutex::new(Snapshot {
                generation: 0,
                reads: 0,
                read_at: None,
                content: None,
                failure: None,
                protocol: None,
                state: BackendState::unavailable("not connected yet", NO_CLIPBOARD_REMEDY),
            }),
            changed: Condvar::new(),
            awaited: AtomicBool::new(false),
        })
    }

    fn start(
        shared: Arc<Shared>,
        first: Option<Box<dyn Session>>,
        connect: impl FnMut(&Arc<Shared>) -> Result<Box<dyn Session>> + Send + 'static,
    ) -> Result<Clipboard> {
        let (commands, inbox) = channel();
        let (wake_read, waker) = wake::waker()?;
        let for_thread = Arc::clone(&shared);
        let thread = std::thread::Builder::new()
            .name("sextant-clipboard".into())
            .spawn(move || supervise(first, connect, for_thread, inbox, wake_read))?;
        Ok(Clipboard {
            shared,
            commands,
            waker,
            thread: Some(thread),
        })
    }

    /// The mechanism in use (or last in use). `None` only for a
    /// [`resilient`](Self::resilient) handle that has never connected.
    pub fn protocol(&self) -> Option<ClipboardProtocol> {
        self.shared.lock().protocol
    }

    /// How well the clipboard works right now.
    pub fn state(&self) -> BackendState {
        self.shared.lock().state.clone()
    }

    /// Mechanism and state together, for a settings page.
    pub fn status(&self) -> BackendStatus {
        let snapshot = self.shared.lock();
        let connected = snapshot.failure.is_none();
        BackendStatus::new(
            match snapshot.protocol {
                Some(protocol) if connected => protocol.name(),
                _ => "none",
            },
            snapshot.state.clone(),
        )
    }

    fn send(&self, command: Command) -> Result<()> {
        self.commands.send(command).map_err(|_| self.stopped())?;
        self.waker.wake();
        Ok(())
    }

    fn stopped(&self) -> Error {
        let reason = self.shared.lock().failure.clone();
        Error::Disconnected(reason.unwrap_or_else(|| "clipboard thread exited".into()))
    }

    /// Fails fast while there is no connection, instead of queueing a
    /// request nobody will serve.
    fn require_connection(&self) -> Result<()> {
        match &self.shared.lock().failure {
            Some(failure) => Err(Error::Disconnected(failure.clone())),
            None => Ok(()),
        }
    }

    /// Waits until `done` holds, the deadline passes (`Ok(None)`) or the worker dies.
    fn wait<T>(
        &self,
        deadline: Instant,
        mut done: impl FnMut(&Snapshot) -> Option<T>,
    ) -> Result<Option<T>> {
        let mut snapshot = self.shared.lock();
        loop {
            if let Some(value) = done(&snapshot) {
                return Ok(Some(value));
            }
            if let Some(failure) = &snapshot.failure {
                return Err(Error::Disconnected(failure.clone()));
            }
            let Some(remaining) = deadline
                .checked_duration_since(Instant::now())
                .filter(|d| !d.is_zero())
            else {
                return Ok(None);
            };
            snapshot = self
                .shared
                .changed
                .wait_timeout(snapshot, remaining)
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .0;
        }
    }

    /// The current clipboard content. Waits briefly if a change is still being read.
    pub fn content(&self) -> Result<ClipboardContent> {
        let deadline = Instant::now() + SET_TIMEOUT;
        self.wait(deadline, |snapshot| snapshot.content.clone())?
            .ok_or_else(|| Error::Timeout("reading the clipboard".into()))
    }

    /// The current clipboard text, or `None` when it is empty or not text.
    pub fn get_text(&self) -> Result<Option<String>> {
        Ok(match self.content()? {
            ClipboardContent::Text(text) => Some(text),
            _ => None,
        })
    }

    /// Replaces the clipboard with `text` and waits until the compositor has
    /// made it the selection.
    pub fn set_text(&self, text: &str) -> Result<()> {
        self.require_connection()?;
        if text.len() > MAX_TEXT {
            return Err(Error::Parse(format!(
                "clipboard text of {} bytes exceeds the {MAX_TEXT} byte limit",
                text.len()
            )));
        }
        let mark = self.mark();
        self.send(Command::SetText(text.to_string()))?;
        let confirmed = self.wait(Instant::now() + SET_TIMEOUT, |snapshot| {
            (snapshot.generation > mark.0
                && snapshot.content == Some(ClipboardContent::Text(text.to_string())))
            .then_some(())
        })?;
        confirmed.ok_or_else(|| {
            Error::Timeout(if cfg!(windows) {
                "Windows did not take the new clipboard text (another program may be holding the \
                 clipboard open)"
                    .into()
            } else {
                "the compositor did not confirm the new clipboard selection".into()
            })
        })
    }

    /// Empties the clipboard.
    pub fn clear(&self) -> Result<()> {
        if self.content()? == ClipboardContent::Empty {
            return Ok(());
        }
        let mark = self.mark();
        self.send(Command::Clear)?;
        let confirmed = self.wait(Instant::now() + SET_TIMEOUT, |snapshot| {
            (snapshot.generation > mark.0 && snapshot.content == Some(ClipboardContent::Empty))
                .then_some(())
        })?;
        confirmed.ok_or_else(|| {
            Error::Timeout(if cfg!(windows) {
                "Windows did not empty the clipboard (another program may be holding it open)".into()
            } else {
                "the compositor did not confirm clearing the clipboard".into()
            })
        })
    }

    /// Remembers the present moment for [`wait_for_change_since`](Self::wait_for_change_since).
    pub fn mark(&self) -> ClipboardMark {
        ClipboardMark(self.shared.lock().generation)
    }

    /// Waits up to `timeout` for a clipboard change made after `mark` whose
    /// text satisfies `predicate`, and returns that text.
    ///
    /// Every new selection counts as a change, even when its text equals the
    /// previous one (copying the same item twice). Take the mark *before*
    /// triggering the copy so that a fast answer is not missed. Returns
    /// `None` on timeout or if the worker stopped.
    pub fn wait_for_change_since(
        &self,
        mark: ClipboardMark,
        timeout: Duration,
        mut predicate: impl FnMut(&str) -> bool,
    ) -> Option<String> {
        let mut seen = mark.0;
        self.wait(Instant::now() + timeout, |snapshot| {
            if snapshot.generation <= seen {
                return None;
            }
            seen = snapshot.generation;
            match &snapshot.content {
                Some(ClipboardContent::Text(text)) if predicate(text) => Some(text.clone()),
                _ => None,
            }
        })
        .ok()
        .flatten()
    }

    /// Like [`wait_for_change_since`](Self::wait_for_change_since) with a mark taken now.
    pub fn wait_for_change(
        &self,
        timeout: Duration,
        predicate: impl FnMut(&str) -> bool,
    ) -> Option<String> {
        self.wait_for_change_since(self.mark(), timeout, predicate)
    }

    /// Waits for a copy that may still be on its way (a game that hitched past a copy key's
    /// timeout answers late): up to `late` for a first change, then until the clipboard has
    /// kept still for `quiet`, and no longer than `late` plus four `quiet`s in all. Used inside
    /// [`with_restored`](Self::with_restored), it keeps a late copy from landing after the
    /// restore and staying in the player's clipboard.
    pub fn wait_until_quiet(&self, late: Duration, quiet: Duration) {
        let end = Instant::now() + late + quiet * 4;
        let mut wait = late;
        loop {
            let mark = self.mark();
            let deadline = (Instant::now() + wait).min(end);
            let changed = self.wait(deadline, |snapshot| (snapshot.generation > mark.0).then_some(()));
            if !matches!(changed, Ok(Some(()))) || Instant::now() >= end {
                return;
            }
            wait = quiet;
        }
    }

    /// Reads everything the clipboard holds, in every format it is offered in (an image, a
    /// file manager's copied files, a web page's rich text), to put back later with
    /// [`restore`](Self::restore). `None` when it holds plain text only, or nothing, which
    /// [`content`](Self::content) already tells, and when its formats could not be read.
    ///
    /// Reading is bounded: at most 32 formats and 64 MiB in all, in about a second (on Wayland
    /// two, if nothing has come in full by then).
    pub fn save(&self) -> Option<ClipboardData> {
        self.ask_formats()?.wait()
    }

    /// Asks for every format of the clipboard. Once this returns, the clipboard may change.
    fn ask_formats(&self) -> Option<Saved> {
        let (answer, reply) = channel();
        self.send(Command::Save(answer)).ok()?;
        reply.recv_timeout(SAVE_TIME + SET_TIMEOUT).ok()
    }

    /// Puts `data` on the clipboard, offered in each of its formats, and waits until the
    /// compositor has made it the selection.
    pub fn restore(&self, data: &ClipboardData) -> Result<()> {
        self.require_connection()?;
        let mark = self.mark();
        self.send(Command::SetData(data.clone()))?;
        let confirmed = self.wait(Instant::now() + SET_TIMEOUT, |snapshot| {
            (snapshot.generation > mark.0 && snapshot.content.is_some()).then_some(())
        })?;
        confirmed.ok_or_else(|| Error::Timeout("the compositor did not confirm the restored clipboard".into()))
    }

    /// How many times another program has read what Sextant put on the clipboard, for
    /// [`wait_for_read_since`](Self::wait_for_read_since). Only counted where
    /// [`reports_reads`](Self::reports_reads).
    pub fn reads(&self) -> ReadMark {
        ReadMark(self.shared.lock().reads)
    }

    /// Whether this mechanism tells when another program reads what Sextant put on the
    /// clipboard: the Linux ones do, as the data passes through Sextant; on Windows the
    /// system hands it out.
    pub fn reports_reads(&self) -> bool {
        matches!(self.protocol(), Some(ClipboardProtocol::Ext | ClipboardProtocol::Wlr | ClipboardProtocol::X11))
    }

    /// Waits up to `timeout` for another program to read what Sextant put on the clipboard
    /// after `mark`, and says when it did (the last time, if more than once). `None` on
    /// timeout, and at once where reads are not reported.
    pub fn wait_for_read_since(&self, mark: ReadMark, timeout: Duration) -> Option<Instant> {
        if !self.reports_reads() {
            return None;
        }
        self.wait(Instant::now() + timeout, |snapshot| (snapshot.reads > mark.0).then_some(snapshot.read_at))
            .ok()
            .flatten()
            .flatten()
    }

    /// Runs `operation`, then puts the clipboard back the way it was.
    ///
    /// Text and emptiness are restored, and so is content in other formats (an image, copied
    /// files, rich text) as far as [`save`](Self::save) could read it. Restoration is skipped
    /// when `operation` did not change the clipboard.
    pub fn with_restored<T>(&self, operation: impl FnOnce(&Clipboard) -> T) -> T {
        let was = self.remember();
        let result = operation(self);
        self.put_back(was);
        result
    }

    /// Remembers what the clipboard holds. On Wayland this does not wait for its owner, which
    /// may take a second to write an image in every format it offers.
    fn remember(&self) -> Remembered {
        let content = self.content().ok();
        // Plain text is in the snapshot already; anything more is asked for now, before it is gone.
        let formats = match content {
            Some(ClipboardContent::Text(_) | ClipboardContent::NonText) => self.ask_formats(),
            _ => None,
        };
        Remembered { content, formats, mark: self.mark() }
    }

    /// Puts back what [`remember`](Self::remember) found, if the clipboard has changed since.
    fn put_back(&self, was: Remembered) {
        if self.mark() == was.mark {
            return;
        }
        let data = match was.formats {
            Some(Saved::Coming(rest)) => {
                let left = self.content().ok();
                let data = Saved::Coming(rest).wait();
                // Copied by the player while the old content was still coming: theirs to keep.
                if self.content().is_ok_and(|now| now != ClipboardContent::Empty && Some(&now) != left.as_ref()) {
                    return;
                }
                data
            }
            formats => formats.and_then(Saved::wait),
        };
        let _ = match (data, was.content) {
            (Some(data), Some(ClipboardContent::Text(text))) => self.restore(&data.with_text(&text)),
            (Some(data), _) => self.restore(&data),
            (None, Some(ClipboardContent::Text(text))) => self.set_text(&text),
            (None, Some(ClipboardContent::Empty)) => self.clear(),
            (None, Some(ClipboardContent::NonText) | None) => Ok(()),
        };
    }
}

/// How long a copy that may still be on its way is waited for: the arguments of
/// [`Clipboard::wait_until_quiet`].
#[derive(Clone, Copy, Debug)]
pub struct LateCopy {
    pub late: Duration,
    pub quiet: Duration,
}

/// The player's clipboard, borrowed for a moment and put back without keeping the borrower
/// waiting for it.
#[derive(Debug)]
pub struct BorrowedClipboard {
    clipboard: Arc<Clipboard>,
    putting_back: Option<JoinHandle<()>>,
}

impl BorrowedClipboard {
    pub fn new(clipboard: Clipboard) -> BorrowedClipboard {
        BorrowedClipboard { clipboard: Arc::new(clipboard), putting_back: None }
    }

    /// The clipboard, once it holds the player's own content again.
    pub fn get(&mut self) -> &Clipboard {
        if let Some(thread) = self.putting_back.take() {
            let awaited = &self.clipboard.shared.awaited;
            awaited.store(true, Ordering::Relaxed);
            let _ = thread.join();
            awaited.store(false, Ordering::Relaxed);
        }
        &self.clipboard
    }

    /// See [`Clipboard::status`]. Waits for nothing.
    pub fn status(&self) -> BackendStatus {
        self.clipboard.status()
    }

    /// Runs `operation` like [`Clipboard::with_restored`], but on Wayland returns as soon as it
    /// is done: a copy it says may come late is waited for, and the clipboard put back, on
    /// another thread. Whatever uses the clipboard next waits for that in [`get`](Self::get).
    pub fn borrow<T>(&mut self, operation: impl FnOnce(&Clipboard) -> (T, Option<LateCopy>)) -> T {
        let clipboard = self.get();
        let was = clipboard.remember();
        let (result, late) = operation(clipboard);
        let finish = move |clipboard: &Clipboard| {
            if let Some(LateCopy { late, quiet }) = late {
                clipboard.wait_until_quiet(late, quiet);
            }
            clipboard.put_back(was);
        };
        if matches!(clipboard.protocol(), Some(ClipboardProtocol::Ext | ClipboardProtocol::Wlr)) {
            let clipboard = Arc::clone(&self.clipboard);
            self.putting_back = Some(std::thread::spawn(move || finish(&clipboard)));
        } else {
            finish(clipboard);
        }
        result
    }
}

impl Drop for BorrowedClipboard {
    fn drop(&mut self) {
        self.get();
    }
}

impl Drop for Clipboard {
    fn drop(&mut self) {
        let _ = self.send(Command::Stop);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use super::*;

    /// A session that serves `set_text` from memory until told to fail.
    struct FakeSession {
        shared: Arc<Shared>,
        fail: Arc<AtomicBool>,
        protocol: ClipboardProtocol,
        saved: Arc<Mutex<Option<Saved>>>,
        restored: Arc<Mutex<Option<ClipboardData>>>,
    }

    impl Session for FakeSession {
        fn protocol(&self) -> ClipboardProtocol {
            self.protocol
        }

        fn run(self: Box<Self>, inbox: &Receiver<Command>, wake: &WakerRead) -> Exit {
            loop {
                wake.drain();
                if self.fail.swap(false, Ordering::SeqCst) {
                    return Exit::Failed("the compositor went away".into());
                }
                loop {
                    match inbox.try_recv() {
                        Ok(Command::SetText(text)) => {
                            self.shared.publish(ClipboardContent::Text(text));
                        }
                        Ok(Command::Clear) => self.shared.publish(ClipboardContent::Empty),
                        Ok(Command::SetData(data)) => {
                            *self.restored.lock().unwrap() = Some(data);
                            self.shared.publish(ClipboardContent::NonText);
                        }
                        Ok(Command::Save(answer)) => {
                            let _ = answer.send(self.saved.lock().unwrap().take().unwrap_or(Saved::Plain));
                        }
                        Ok(Command::Stop) | Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                            return Exit::Stop;
                        }
                        Err(std::sync::mpsc::TryRecvError::Empty) => break,
                    }
                }
                let _ = wake.wait(Some(Duration::from_millis(5)));
            }
        }
    }

    struct World {
        /// Whether the "compositor" accepts connections.
        up: Arc<AtomicBool>,
        /// Makes the running session fail.
        fail: Arc<AtomicBool>,
        connects: Arc<AtomicUsize>,
        /// The answer to the next request for every format; plain text if there is none.
        saved: Arc<Mutex<Option<Saved>>>,
        /// The formats last put on the clipboard.
        restored: Arc<Mutex<Option<ClipboardData>>>,
    }

    fn clipboard(up: bool) -> (World, Clipboard) {
        clipboard_over(ClipboardProtocol::Ext, up)
    }

    fn clipboard_over(protocol: ClipboardProtocol, up: bool) -> (World, Clipboard) {
        let world = World {
            up: Arc::new(AtomicBool::new(up)),
            fail: Arc::default(),
            connects: Arc::default(),
            saved: Arc::default(),
            restored: Arc::default(),
        };
        let (up, fail, connects) = (
            Arc::clone(&world.up),
            Arc::clone(&world.fail),
            Arc::clone(&world.connects),
        );
        let (saved, restored) = (Arc::clone(&world.saved), Arc::clone(&world.restored));
        let shared = Clipboard::new_shared();
        shared.down(
            "not connected yet".into(),
            BackendState::unavailable("not connected yet", NO_CLIPBOARD_REMEDY),
        );
        let clipboard = Clipboard::start(shared, None, move |shared| {
            connects.fetch_add(1, Ordering::SeqCst);
            if !up.load(Ordering::SeqCst) {
                return Err(Error::unsupported("data-control protocol", "start the compositor"));
            }
            shared.publish(ClipboardContent::Empty);
            Ok(Box::new(FakeSession {
                shared: Arc::clone(shared),
                fail: Arc::clone(&fail),
                protocol,
                saved: Arc::clone(&saved),
                restored: Arc::clone(&restored),
            }) as Box<dyn Session>)
        })
        .unwrap();
        (world, clipboard)
    }

    fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !done() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn a_lost_session_is_reconnected_and_the_state_says_so() {
        let (world, clipboard) = clipboard(true);
        wait_for("the first connection", || clipboard.state().is_working());
        assert_eq!(clipboard.protocol(), Some(ClipboardProtocol::Ext));
        assert_eq!(clipboard.status().to_string(), "ext-data-control-v1: working");
        clipboard.set_text("before").unwrap();
        assert_eq!(clipboard.get_text().unwrap().as_deref(), Some("before"));

        // The compositor goes away and stays away for a moment.
        let mark = clipboard.mark();
        world.up.store(false, Ordering::SeqCst);
        world.fail.store(true, Ordering::SeqCst);
        wait_for("the loss to be noticed", || !clipboard.state().is_usable());
        let status = clipboard.status();
        assert_eq!(status.backend, "none");
        assert!(status.state.reason().is_some());
        // Requests fail at once instead of hanging.
        let started = Instant::now();
        assert!(matches!(clipboard.set_text("x"), Err(Error::Disconnected(_))));
        assert!(matches!(clipboard.get_text(), Err(Error::Disconnected(_))));
        assert!(started.elapsed() < Duration::from_secs(1));
        // The reconnect attempts carry the error's own remedy.
        wait_for("a failed reconnect", || {
            clipboard.state().remedy() == Some("start the compositor")
        });

        // It comes back: the handle recovers without being recreated, and
        // stale content is not served.
        world.up.store(true, Ordering::SeqCst);
        wait_for("the reconnection", || clipboard.state().is_working());
        assert!(clipboard.mark() != mark);
        assert_eq!(clipboard.content().unwrap(), ClipboardContent::Empty);
        clipboard.set_text("after").unwrap();
        assert_eq!(clipboard.get_text().unwrap().as_deref(), Some("after"));
        assert!(world.connects.load(Ordering::SeqCst) >= 3);
    }

    #[test]
    fn a_handle_made_without_any_mechanism_connects_when_one_appears() {
        let (world, clipboard) = clipboard(false);
        wait_for("the first failed attempt", || {
            clipboard.state().remedy() == Some("start the compositor")
        });
        assert_eq!(clipboard.protocol(), None);
        assert!(matches!(clipboard.content(), Err(Error::Disconnected(_))));
        world.up.store(true, Ordering::SeqCst);
        wait_for("the connection", || clipboard.state().is_working());
        assert_eq!(clipboard.protocol(), Some(ClipboardProtocol::Ext));
    }

    #[test]
    fn a_copy_that_arrives_late_is_waited_for_and_then_put_back() {
        let (_world, clipboard) = clipboard(true);
        wait_for("the connection", || clipboard.state().is_working());
        clipboard.set_text("the player's text").unwrap();
        let shared = Arc::clone(&clipboard.shared);
        let started = Instant::now();
        clipboard.with_restored(|cb| {
            // The game answers the first copy key only after the operation gave up on it.
            let late = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(80));
                shared.publish(ClipboardContent::Text("Rarity: Rare".into()));
            });
            cb.wait_until_quiet(Duration::from_millis(400), Duration::from_millis(60));
            late.join().unwrap();
        });
        assert_eq!(clipboard.get_text().unwrap().as_deref(), Some("the player's text"));
        // Quiet once the late copy is in: not the whole `late` wait again.
        assert!(started.elapsed() < Duration::from_millis(400), "{:?}", started.elapsed());
        // Nothing on its way: the wait ends after `late`.
        let started = Instant::now();
        clipboard.wait_until_quiet(Duration::from_millis(50), Duration::from_millis(50));
        assert!(started.elapsed() >= Duration::from_millis(50));
        assert!(started.elapsed() < Duration::from_millis(300));
    }

    const ITEM: &str = "Rarity: Rare\nDoom Grip";

    fn image() -> ClipboardData {
        ClipboardData::new([("image/png".to_string(), b"\x89PNG".to_vec())])
    }

    /// A clipboard that holds an image whose owner writes it when the test sends it.
    fn slow_image(protocol: ClipboardProtocol) -> (World, BorrowedClipboard, Sender<Saved>) {
        let (world, clipboard) = clipboard_over(protocol, true);
        wait_for("the connection", || clipboard.protocol().is_some());
        clipboard.restore(&image()).unwrap();
        *world.restored.lock().unwrap() = None;
        let (owner, coming) = channel();
        *world.saved.lock().unwrap() = Some(Saved::Coming(coming));
        (world, BorrowedClipboard::new(clipboard), owner)
    }

    #[test]
    fn an_owner_slow_to_write_its_image_keeps_nobody_waiting_but_the_next_user() {
        let (world, mut clipboard, owner) = slow_image(ClipboardProtocol::Ext);
        clipboard.borrow(|cb| (cb.set_text(ITEM).unwrap(), None));
        // Back before the owner has written anything, with the item still there.
        assert_eq!(clipboard.clipboard.get_text().unwrap().as_deref(), Some(ITEM));
        assert!(world.restored.lock().unwrap().is_none());
        let writes = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(150));
            owner.send(Saved::Data(image())).unwrap();
        });
        // Whoever uses the clipboard next finds the player's content, not the item.
        assert_eq!(clipboard.get().content().unwrap(), ClipboardContent::NonText);
        assert_eq!(*world.restored.lock().unwrap(), Some(image()));
        writes.join().unwrap();
    }

    #[test]
    fn a_paste_does_not_wait_for_a_slow_owner_before_it_starts() {
        let (world, mut clipboard, owner) = slow_image(ClipboardProtocol::Ext);
        // The owner writes only once the clipboard is in use: waiting for it first would lose the image.
        clipboard.get().with_restored(|cb| {
            cb.set_text("/hideout").unwrap();
            owner.send(Saved::Data(image())).unwrap();
        });
        assert_eq!(*world.restored.lock().unwrap(), Some(image()));
    }

    #[test]
    fn what_the_player_copies_while_the_old_image_is_coming_is_kept() {
        let (world, mut clipboard, owner) = slow_image(ClipboardProtocol::Ext);
        clipboard.borrow(|cb| (cb.set_text(ITEM).unwrap(), None));
        std::thread::sleep(Duration::from_millis(100));
        clipboard.clipboard.set_text("copied by the player").unwrap();
        owner.send(Saved::Data(image())).unwrap();
        assert_eq!(clipboard.get().get_text().unwrap().as_deref(), Some("copied by the player"));
        assert!(world.restored.lock().unwrap().is_none());
    }

    #[test]
    fn an_owner_that_quits_leaves_the_clipboard_usable() {
        let (_world, mut clipboard, owner) = slow_image(ClipboardProtocol::Ext);
        clipboard.borrow(|cb| (cb.set_text(ITEM).unwrap(), None));
        drop(owner);
        // There is nothing left to put back.
        assert_eq!(clipboard.get().get_text().unwrap().as_deref(), Some(ITEM));
    }

    #[test]
    fn a_late_copy_is_waited_for_after_the_borrower_has_its_answer() {
        let (_world, clipboard) = clipboard(true);
        wait_for("the connection", || clipboard.state().is_working());
        clipboard.set_text("the player's text").unwrap();
        let shared = Arc::clone(&clipboard.shared);
        let mut clipboard = BorrowedClipboard::new(clipboard);
        let wait = LateCopy { late: Duration::from_millis(400), quiet: Duration::from_millis(60) };
        clipboard.borrow(|_| ((), Some(wait)));
        // The game answers now, after the borrower was told that nothing was copied.
        shared.publish(ClipboardContent::Text(ITEM.into()));
        assert_eq!(clipboard.get().get_text().unwrap().as_deref(), Some("the player's text"));
    }

    #[test]
    fn a_second_check_at_once_does_not_take_the_first_item_for_the_players() {
        let (world, mut clipboard, owner) = slow_image(ClipboardProtocol::Ext);
        clipboard.borrow(|cb| (cb.set_text(ITEM).unwrap(), None));
        owner.send(Saved::Data(image())).unwrap();
        // The image is Sextant's own by the time the second check looks.
        *world.saved.lock().unwrap() = Some(Saved::Data(image()));
        clipboard.borrow(|cb| {
            assert_eq!(world.restored.lock().unwrap().take(), Some(image()));
            (cb.set_text(ITEM).unwrap(), None)
        });
        clipboard.get();
        assert_eq!(*world.restored.lock().unwrap(), Some(image()));
    }

    #[test]
    fn quitting_right_after_a_check_still_puts_the_clipboard_back() {
        let (world, mut clipboard, owner) = slow_image(ClipboardProtocol::Ext);
        clipboard.borrow(|cb| (cb.set_text(ITEM).unwrap(), None));
        owner.send(Saved::Data(image())).unwrap();
        drop(clipboard);
        assert_eq!(*world.restored.lock().unwrap(), Some(image()));
    }

    #[test]
    fn elsewhere_the_clipboard_is_put_back_before_the_borrower_goes_on() {
        for protocol in [ClipboardProtocol::X11, ClipboardProtocol::Win32] {
            let (_world, clipboard) = clipboard_over(protocol, true);
            wait_for("the connection", || clipboard.protocol().is_some());
            clipboard.set_text("the player's text").unwrap();
            let mut clipboard = BorrowedClipboard::new(clipboard);
            clipboard.borrow(|cb| (cb.set_text(ITEM).unwrap(), None));
            assert!(clipboard.putting_back.is_none());
            assert_eq!(clipboard.clipboard.get_text().unwrap().as_deref(), Some("the player's text"));
        }
    }

    #[test]
    fn oversized_text_is_refused_before_it_is_sent() {
        let (_world, clipboard) = clipboard(true);
        wait_for("the connection", || clipboard.state().is_working());
        let big = "x".repeat(MAX_TEXT + 1);
        assert!(clipboard.set_text(&big).is_err());
    }

    #[test]
    fn text_read_past_the_limit_is_cut_to_what_can_be_put_back() {
        let shared = Clipboard::new_shared();
        // A two-byte character straddles the limit.
        let long = format!("{}é and more", "x".repeat(MAX_TEXT - 1));
        shared.publish(ClipboardContent::Text(long));
        let Some(ClipboardContent::Text(text)) = shared.lock().content.clone() else { panic!("text") };
        assert_eq!(text.len(), MAX_TEXT - 1);
        assert!(text.chars().all(|c| c == 'x'));
    }

    #[test]
    fn a_save_without_its_text_gets_the_text_back() {
        let image = ClipboardData::new([("image/png".to_string(), b"\x89PNG".to_vec())]);
        let both = image.clone().with_text("Doom Grip");
        let names: Vec<&str> = both.formats().map(|(name, _)| name).collect();
        assert_eq!(names, ["text/plain;charset=utf-8", "UTF8_STRING", "text/plain", "TEXT", "image/png"]);
        assert_eq!(both.get("UTF8_STRING"), Some(&b"Doom Grip"[..]));
        assert_eq!(both.get("image/png"), Some(&b"\x89PNG"[..]));

        // Text that was saved is kept as it was.
        let html = ClipboardData::new([
            ("text/html".to_string(), b"<b>Doom</b> Grip".to_vec()),
            ("text/plain".to_string(), b"Doom Grip".to_vec()),
        ]);
        assert_eq!(html.clone().with_text("something else"), html);
    }
}
