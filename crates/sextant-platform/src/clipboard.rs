//! Clipboard access that does not need keyboard focus.
//!
//! Regular Wayland clients may only touch the clipboard while focused, which
//! an overlay never is while the game has focus. The data-control protocols
//! (`ext-data-control-v1`, with `wlr-data-control-unstable-v1` as fallback)
//! lift that restriction. A background thread owns the Wayland connection,
//! follows every selection change and reads its text, so waiting for "the
//! game answered Ctrl+C" is event driven:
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

use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use wayland_client::backend::ObjectId;
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_registry, wl_seat};
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle, delegate_noop, event_created_child,
};
use wayland_protocols::ext::data_control::v1::client::{
    ext_data_control_device_v1::{self, ExtDataControlDeviceV1},
    ext_data_control_manager_v1::ExtDataControlManagerV1,
    ext_data_control_offer_v1::{self, ExtDataControlOfferV1},
    ext_data_control_source_v1::{self, ExtDataControlSourceV1},
};
use wayland_protocols_wlr::data_control::v1::client::{
    zwlr_data_control_device_v1::{self, ZwlrDataControlDeviceV1},
    zwlr_data_control_manager_v1::ZwlrDataControlManagerV1,
    zwlr_data_control_offer_v1::{self, ZwlrDataControlOfferV1},
    zwlr_data_control_source_v1::{self, ZwlrDataControlSourceV1},
};

use crate::error::{Error, Result};
use crate::wl::{self, WakerRead, WakerWrite};

/// MIME types we accept as text, best first.
const TEXT_MIMES: &[&str] = &[
    "text/plain;charset=utf-8",
    "UTF8_STRING",
    "text/plain",
    "STRING",
    "TEXT",
];
/// Upper bound on how much clipboard text is read.
const MAX_TEXT: usize = 4 * 1024 * 1024;
/// How long `set_text` waits for the compositor to confirm the new selection.
const SET_TIMEOUT: Duration = Duration::from_secs(2);

/// Which data-control protocol a [`Clipboard`] uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClipboardProtocol {
    /// `ext-data-control-v1`
    Ext,
    /// `wlr-data-control-unstable-v1`
    Wlr,
}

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

#[derive(Default)]
struct Snapshot {
    /// Bumped once per selection change, after its text has been read.
    generation: u64,
    content: Option<ClipboardContent>,
    failure: Option<String>,
}

struct Shared {
    snapshot: Mutex<Snapshot>,
    changed: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Snapshot> {
        self.snapshot
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn publish(&self, content: ClipboardContent) {
        let mut snapshot = self.lock();
        snapshot.generation += 1;
        snapshot.content = Some(content);
        self.changed.notify_all();
    }

    fn fail(&self, message: String) {
        self.lock().failure = Some(message);
        self.changed.notify_all();
    }
}

enum Command {
    SetText(String),
    Clear,
    Stop,
}

enum Device {
    Ext(ExtDataControlDeviceV1),
    Wlr(ZwlrDataControlDeviceV1),
}

enum Manager {
    Ext(ExtDataControlManagerV1),
    Wlr(ZwlrDataControlManagerV1),
}

enum Offer {
    Ext(ExtDataControlOfferV1),
    Wlr(ZwlrDataControlOfferV1),
}

impl Offer {
    fn id(&self) -> ObjectId {
        match self {
            Offer::Ext(offer) => offer.id(),
            Offer::Wlr(offer) => offer.id(),
        }
    }

    fn receive(&self, mime: &str, fd: &OwnedFd) {
        match self {
            Offer::Ext(offer) => offer.receive(mime.to_string(), fd.as_fd()),
            Offer::Wlr(offer) => offer.receive(mime.to_string(), fd.as_fd()),
        }
    }

    fn destroy(&self) {
        match self {
            Offer::Ext(offer) => offer.destroy(),
            Offer::Wlr(offer) => offer.destroy(),
        }
    }
}

enum Source {
    Ext(ExtDataControlSourceV1),
    Wlr(ZwlrDataControlSourceV1),
}

impl Source {
    fn destroy(&self) {
        match self {
            Source::Ext(source) => source.destroy(),
            Source::Wlr(source) => source.destroy(),
        }
    }
}

struct PendingRead {
    pipe: File,
    data: Vec<u8>,
    started: Instant,
}

/// A selection owner that has not finished writing after this long is given up on.
const READ_TIMEOUT: Duration = Duration::from_secs(2);

struct Worker {
    shared: Arc<Shared>,
    manager: Manager,
    device: Device,
    /// MIME types announced for offers that are not yet (or no longer) the selection.
    offers: HashMap<ObjectId, (Offer, Vec<String>)>,
    /// The in-flight read of the current selection.
    reading: Option<PendingRead>,
    /// Text we are currently serving as the selection owner.
    own: Option<(Source, Arc<str>)>,
    finished: bool,
}

impl Worker {
    fn new_offer(&mut self, offer: Offer) {
        self.offers.insert(offer.id(), (offer, Vec::new()));
    }

    fn offer_mime(&mut self, id: ObjectId, mime: String) {
        if let Some((_, mimes)) = self.offers.get_mut(&id) {
            mimes.push(mime);
        }
    }

    fn discard_offer(&mut self, id: Option<ObjectId>) {
        if let Some((offer, _)) = id.and_then(|id| self.offers.remove(&id)) {
            offer.destroy();
        }
    }

    /// The clipboard selection changed to `id` (or to nothing).
    fn selection(&mut self, conn: &Connection, id: Option<ObjectId>) {
        // Whatever was being read is stale now.
        self.reading = None;
        let Some((offer, mimes)) = id.and_then(|id| self.offers.remove(&id)) else {
            self.shared.publish(ClipboardContent::Empty);
            return;
        };
        let mime = TEXT_MIMES
            .iter()
            .find(|wanted| mimes.iter().any(|m| m == *wanted));
        match mime {
            None => self.shared.publish(if mimes.is_empty() {
                ClipboardContent::Empty
            } else {
                ClipboardContent::NonText
            }),
            Some(mime) => match rustix::pipe::pipe_with(rustix::pipe::PipeFlags::CLOEXEC) {
                Ok((read, write)) => {
                    offer.receive(mime, &write);
                    // The write end travels with the request; it has to be
                    // flushed out before our copy is closed, and closed so
                    // that the pipe reports end-of-file.
                    let _ = conn.flush();
                    drop(write);
                    let _ = rustix::fs::fcntl_setfl(&read, rustix::fs::OFlags::NONBLOCK);
                    // Until the text has arrived the content is unknown; readers wait for it.
                    self.shared.lock().content = None;
                    self.reading = Some(PendingRead {
                        pipe: File::from(read),
                        data: Vec::new(),
                        started: Instant::now(),
                    });
                }
                Err(_) => self.shared.publish(ClipboardContent::NonText),
            },
        }
        offer.destroy();
    }

    /// Continues the in-flight read; publishes the text at end-of-file.
    fn read_more(&mut self) {
        let Some(pending) = self.reading.as_mut() else {
            return;
        };
        let mut chunk = [0u8; 16 * 1024];
        loop {
            match pending.pipe.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
                    pending.data.extend_from_slice(&chunk[..n]);
                    if pending.data.len() > MAX_TEXT {
                        break;
                    }
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    if pending.started.elapsed() < READ_TIMEOUT {
                        return;
                    }
                    self.reading = None;
                    self.shared.publish(ClipboardContent::NonText);
                    return;
                }
                Err(err) if err.kind() == std::io::ErrorKind::Interrupted => {}
                Err(_) => break,
            }
        }
        if let Some(pending) = self.reading.take() {
            let text = String::from_utf8_lossy(&pending.data).into_owned();
            self.shared.publish(ClipboardContent::Text(text));
        }
    }

    fn set_text(&mut self, qh: &QueueHandle<Worker>, text: String) {
        let source = match &self.manager {
            Manager::Ext(manager) => {
                let source = manager.create_data_source(qh, ());
                TEXT_MIMES
                    .iter()
                    .for_each(|mime| source.offer(mime.to_string()));
                Source::Ext(source)
            }
            Manager::Wlr(manager) => {
                let source = manager.create_data_source(qh, ());
                TEXT_MIMES
                    .iter()
                    .for_each(|mime| source.offer(mime.to_string()));
                Source::Wlr(source)
            }
        };
        match (&self.device, &source) {
            (Device::Ext(device), Source::Ext(source)) => device.set_selection(Some(source)),
            (Device::Wlr(device), Source::Wlr(source)) => device.set_selection(Some(source)),
            _ => {}
        }
        // The previous source of ours is cancelled by the compositor, which
        // destroys it in `source_cancelled`.
        self.own = Some((source, text.into()));
    }

    fn clear(&mut self) {
        match &self.device {
            Device::Ext(device) => device.set_selection(None),
            Device::Wlr(device) => device.set_selection(None),
        }
    }

    /// A client asked for our selection: write it out without blocking the event loop.
    fn source_send(&mut self, id: ObjectId, fd: OwnedFd) {
        let Some((source, text)) = &self.own else {
            return;
        };
        let ours = match source {
            Source::Ext(source) => source.id() == id,
            Source::Wlr(source) => source.id() == id,
        };
        if !ours {
            return;
        }
        let text = Arc::clone(text);
        // A slow or stuck reader must not stall selection tracking.
        let _ = std::thread::Builder::new()
            .name("sextant-clipboard-send".into())
            .spawn(move || {
                let _ = File::from(fd).write_all(text.as_bytes());
            });
    }

    fn source_cancelled(&mut self, id: ObjectId) {
        if let Some((source, _)) = &self.own {
            let ours = match source {
                Source::Ext(source) => source.id() == id,
                Source::Wlr(source) => source.id() == id,
            };
            if ours {
                source.destroy();
                self.own = None;
            }
        }
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Worker {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

delegate_noop!(Worker: ignore wl_seat::WlSeat);
delegate_noop!(Worker: ignore ExtDataControlManagerV1);
delegate_noop!(Worker: ignore ZwlrDataControlManagerV1);

/// Both data-control protocols have the same shape; generate their glue once.
macro_rules! data_control_dispatch {
    ($variant:ident, $device_mod:ident, $device:ty, $offer_mod:ident, $offer:ty, $source_mod:ident, $source:ty) => {
        impl Dispatch<$device, ()> for Worker {
            fn event(
                worker: &mut Self,
                _: &$device,
                event: $device_mod::Event,
                _: &(),
                conn: &Connection,
                _: &QueueHandle<Self>,
            ) {
                match event {
                    $device_mod::Event::DataOffer { id } => worker.new_offer(Offer::$variant(id)),
                    $device_mod::Event::Selection { id } => worker.selection(conn, id.map(|offer| offer.id())),
                    // The primary selection is not ours to track; just free its offers.
                    $device_mod::Event::PrimarySelection { id } => worker.discard_offer(id.map(|offer| offer.id())),
                    $device_mod::Event::Finished => worker.finished = true,
                    _ => {}
                }
            }

            event_created_child!(Worker, $device, [
                $device_mod::EVT_DATA_OFFER_OPCODE => ($offer, ()),
            ]);
        }

        impl Dispatch<$offer, ()> for Worker {
            fn event(
                worker: &mut Self,
                offer: &$offer,
                event: $offer_mod::Event,
                _: &(),
                _: &Connection,
                _: &QueueHandle<Self>,
            ) {
                if let $offer_mod::Event::Offer { mime_type } = event {
                    worker.offer_mime(offer.id(), mime_type);
                }
            }
        }

        impl Dispatch<$source, ()> for Worker {
            fn event(
                worker: &mut Self,
                source: &$source,
                event: $source_mod::Event,
                _: &(),
                _: &Connection,
                _: &QueueHandle<Self>,
            ) {
                match event {
                    $source_mod::Event::Send { fd, .. } => worker.source_send(source.id(), fd),
                    $source_mod::Event::Cancelled => worker.source_cancelled(source.id()),
                    _ => {}
                }
            }
        }
    };
}

data_control_dispatch!(
    Ext,
    ext_data_control_device_v1,
    ExtDataControlDeviceV1,
    ext_data_control_offer_v1,
    ExtDataControlOfferV1,
    ext_data_control_source_v1,
    ExtDataControlSourceV1
);
data_control_dispatch!(
    Wlr,
    zwlr_data_control_device_v1,
    ZwlrDataControlDeviceV1,
    zwlr_data_control_offer_v1,
    ZwlrDataControlOfferV1,
    zwlr_data_control_source_v1,
    ZwlrDataControlSourceV1
);

/// Handle to the clipboard. Cheap to share by reference between threads.
///
/// Text set through this handle is served by its background thread, so (as
/// with every Wayland client) it disappears from the clipboard when the
/// handle is dropped unless a clipboard manager has copied it.
pub struct Clipboard {
    shared: Arc<Shared>,
    commands: Sender<Command>,
    waker: WakerWrite,
    protocol: ClipboardProtocol,
    thread: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for Clipboard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Clipboard")
            .field("protocol", &self.protocol)
            .finish()
    }
}

impl Clipboard {
    /// Connects to the compositor and starts following the clipboard,
    /// preferring `ext-data-control-v1` over the wlr protocol.
    ///
    /// Fails with [`Error::Unsupported`] when the compositor offers neither
    /// data-control protocol (GNOME).
    pub fn connect() -> Result<Clipboard> {
        Self::connect_with(None)
    }

    /// Like [`connect`](Self::connect), optionally insisting on one protocol.
    pub fn connect_with(protocol: Option<ClipboardProtocol>) -> Result<Clipboard> {
        let conn = wl::connect()?;
        let (globals, mut queue) = registry_queue_init::<Worker>(&conn).map_err(Error::wl)?;
        let qh = queue.handle();
        let seat: wl_seat::WlSeat = globals
            .bind(&qh, 1..=1, ())
            .map_err(|_| Error::unsupported("wl_seat", "the compositor has no seat"))?;
        let ext = (protocol != Some(ClipboardProtocol::Wlr))
            .then(|| {
                globals
                    .bind::<ExtDataControlManagerV1, _, _>(&qh, 1..=1, ())
                    .ok()
            })
            .flatten();
        let wlr = (ext.is_none() && protocol != Some(ClipboardProtocol::Ext))
            .then(|| {
                globals
                    .bind::<ZwlrDataControlManagerV1, _, _>(&qh, 1..=2, ())
                    .ok()
            })
            .flatten();
        let (manager, device, protocol) = if let Some(manager) = ext {
            let device = manager.get_data_device(&seat, &qh, ());
            (
                Manager::Ext(manager),
                Device::Ext(device),
                ClipboardProtocol::Ext,
            )
        } else if let Some(manager) = wlr {
            let device = manager.get_data_device(&seat, &qh, ());
            (
                Manager::Wlr(manager),
                Device::Wlr(device),
                ClipboardProtocol::Wlr,
            )
        } else {
            return Err(Error::unsupported(
                "data-control protocol",
                "the compositor does not offer ext-data-control-v1 or wlr-data-control-unstable-v1 \
                 (GNOME offers neither); the clipboard cannot be used without keyboard focus",
            ));
        };

        let shared = Arc::new(Shared {
            snapshot: Mutex::new(Snapshot::default()),
            changed: Condvar::new(),
        });
        let mut worker = Worker {
            shared: Arc::clone(&shared),
            manager,
            device,
            offers: HashMap::new(),
            reading: None,
            own: None,
            finished: false,
        };
        // The compositor announces the current selection right after the
        // device is created; a round-trip guarantees we have seen it. With an
        // empty clipboard no selection event is sent at all.
        queue.roundtrip(&mut worker).map_err(Error::wl)?;
        if worker.reading.is_none() && shared.lock().content.is_none() {
            shared.lock().content = Some(ClipboardContent::Empty);
        }

        let (commands, inbox) = channel();
        let (wake_read, waker) = wl::waker()?;
        let thread = std::thread::Builder::new()
            .name("sextant-clipboard".into())
            .spawn(move || run(conn, queue, worker, inbox, wake_read))?;
        Ok(Clipboard {
            shared,
            commands,
            waker,
            protocol,
            thread: Some(thread),
        })
    }

    /// The protocol in use.
    pub fn protocol(&self) -> ClipboardProtocol {
        self.protocol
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
        let mark = self.mark();
        self.send(Command::SetText(text.to_string()))?;
        let confirmed = self.wait(Instant::now() + SET_TIMEOUT, |snapshot| {
            (snapshot.generation > mark.0
                && snapshot.content == Some(ClipboardContent::Text(text.to_string())))
            .then_some(())
        })?;
        confirmed.ok_or_else(|| {
            Error::Timeout("the compositor did not confirm the new clipboard selection".into())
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
            Error::Timeout("the compositor did not confirm clearing the clipboard".into())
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

    /// Runs `operation`, then puts the clipboard back the way it was.
    ///
    /// Text and emptiness are restored. Non-text content (an image) cannot be
    /// re-created and is left as `operation` left it. Restoration is skipped
    /// when `operation` did not change the clipboard.
    pub fn with_restored<T>(&self, operation: impl FnOnce(&Clipboard) -> T) -> T {
        let saved = self.content().ok();
        let mark = self.mark();
        let result = operation(self);
        if self.mark() != mark {
            let _ = match saved {
                Some(ClipboardContent::Text(text)) => self.set_text(&text),
                Some(ClipboardContent::Empty) => self.clear(),
                Some(ClipboardContent::NonText) | None => Ok(()),
            };
        }
        result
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

fn run(
    conn: Connection,
    mut queue: wayland_client::EventQueue<Worker>,
    mut worker: Worker,
    inbox: Receiver<Command>,
    wake: WakerRead,
) {
    let qh = queue.handle();
    let shared = Arc::clone(&worker.shared);
    let failure = loop {
        wake.drain();
        loop {
            match inbox.try_recv() {
                Ok(Command::SetText(text)) => worker.set_text(&qh, text),
                Ok(Command::Clear) => worker.clear(),
                Ok(Command::Stop) | Err(std::sync::mpsc::TryRecvError::Disconnected) => return,
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
            }
        }
        worker.read_more();
        let pipe = worker
            .reading
            .as_ref()
            .map(|pending| pending.pipe.as_fd().try_clone_to_owned());
        let pipe = match pipe {
            Some(Ok(fd)) => Some(fd),
            Some(Err(err)) => break err.to_string(),
            None => None,
        };
        let mut fds = vec![wake.fd()];
        if let Some(fd) = &pipe {
            fds.push(fd.as_fd());
        }
        let timeout = pipe.as_ref().map(|_| Duration::from_millis(250));
        if let Err(err) = wl::pump(&conn, &mut queue, &mut worker, &fds, timeout) {
            break err.to_string();
        }
        if worker.finished {
            break "the compositor revoked the data-control device".to_string();
        }
    };
    shared.fail(failure);
}
