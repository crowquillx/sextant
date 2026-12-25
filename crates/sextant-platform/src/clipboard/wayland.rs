//! The Wayland data-control clipboard (`ext-data-control-v1`, then
//! `wlr-data-control-unstable-v1`).

use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::sync::Arc;
use std::sync::mpsc::Receiver;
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

use super::{
    ClipboardContent, ClipboardData, ClipboardProtocol, Command, Exit, Format, MAX_FORMATS, MAX_SAVED, MAX_TEXT,
    READ_TIMEOUT, SAVE_TIME, Saved, Session, Shared,
};
use crate::error::{Error, Result};
use crate::wl::{self, WakerRead};

/// MIME types we accept as text, best first.
const TEXT_MIMES: &[&str] = &[
    "text/plain;charset=utf-8",
    "UTF8_STRING",
    "text/plain",
    "STRING",
    "TEXT",
];

/// One format being read by `Worker::save`.
struct FormatRead {
    name: String,
    /// Where the source listed it.
    index: usize,
    pipe: File,
    /// `None` once it is known not to be kept.
    data: Option<Vec<u8>>,
    done: bool,
}

/// X11 conversion targets a bridged selection may list, which are not data to keep.
const META_MIMES: &[&str] = &["TARGETS", "MULTIPLE", "TIMESTAMP", "SAVE_TARGETS", "DELETE"];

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
    fn id(&self) -> ObjectId {
        match self {
            Source::Ext(source) => source.id(),
            Source::Wlr(source) => source.id(),
        }
    }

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

struct Worker {
    shared: Arc<Shared>,
    manager: Manager,
    device: Device,
    /// MIME types announced for offers that are not yet (or no longer) the selection.
    offers: HashMap<ObjectId, (Offer, Vec<String>)>,
    /// The selection's offer and its MIME types, kept to read every format of it on request.
    current: Option<(Offer, Vec<String>)>,
    /// The in-flight read of the current selection.
    reading: Option<PendingRead>,
    /// The current selection's text was longer than is read.
    truncated: bool,
    /// What we are currently serving as the selection owner.
    own: Option<(Source, ClipboardData)>,
    /// Sources of ours that a newer one replaced, until the compositor cancels them.
    replaced: Vec<Source>,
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
        self.truncated = false;
        if let Some((old, _)) = self.current.take() {
            old.destroy();
        }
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
                    self.shared.pending();
                    self.reading = Some(PendingRead {
                        pipe: File::from(read),
                        data: Vec::new(),
                        started: Instant::now(),
                    });
                }
                Err(_) => self.shared.publish(ClipboardContent::NonText),
            },
        }
        self.current = Some((offer, mimes));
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
                        self.truncated = true;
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
        let bytes: Arc<[u8]> = text.into_bytes().into();
        let formats = TEXT_MIMES
            .iter()
            .map(|mime| Format { name: mime.to_string(), kind: mime.to_string(), unit: 8, data: Arc::clone(&bytes) })
            .collect();
        self.set_data(qh, ClipboardData::from_formats(formats));
    }

    /// Takes the selection, offering each format of `data`.
    fn set_data(&mut self, qh: &QueueHandle<Worker>, data: ClipboardData) {
        let mut names: Vec<&str> = Vec::new();
        for format in data.formats_raw() {
            if !names.contains(&format.name.as_str()) {
                names.push(&format.name);
            }
        }
        let source = match &self.manager {
            Manager::Ext(manager) => {
                let source = manager.create_data_source(qh, ());
                names.iter().for_each(|mime| source.offer(mime.to_string()));
                Source::Ext(source)
            }
            Manager::Wlr(manager) => {
                let source = manager.create_data_source(qh, ());
                names.iter().for_each(|mime| source.offer(mime.to_string()));
                Source::Wlr(source)
            }
        };
        match (&self.device, &source) {
            (Device::Ext(device), Source::Ext(source)) => device.set_selection(Some(source)),
            (Device::Wlr(device), Source::Wlr(source)) => device.set_selection(Some(source)),
            _ => {}
        }
        // The previous source of ours is cancelled by the compositor, and
        // destroyed in `source_cancelled`.
        if let Some((old, _)) = self.own.replace((source, data)) {
            self.replaced.push(old);
        }
    }

    fn clear(&mut self) {
        match &self.device {
            Device::Ext(device) => device.set_selection(None),
            Device::Wlr(device) => device.set_selection(None),
        }
    }

    /// A client asked for our selection in `mime`: write it out without blocking the event loop.
    fn source_send(&mut self, id: ObjectId, mime: &str, fd: OwnedFd) {
        let Some((source, data)) = &self.own else {
            return;
        };
        if source.id() != id {
            return;
        }
        let Some(bytes) = data.formats_raw().iter().find(|f| f.name == mime).map(|f| Arc::clone(&f.data)) else {
            return;
        };
        self.shared.served();
        // A slow or stuck reader must not stall selection tracking.
        let _ = std::thread::Builder::new()
            .name("sextant-clipboard-send".into())
            .spawn(move || {
                let _ = File::from(fd).write_all(&bytes);
            });
    }

    /// Reads every format of the current selection (see `Clipboard::save`).
    fn save(&mut self, conn: &Connection) -> Saved {
        match self.save_request(conn) {
            Ok(reads) => collect(reads),
            Err(known) => known,
        }
    }

    /// Asks the current selection's owner for every format, or says what is known without asking.
    fn save_request(&mut self, conn: &Connection) -> std::result::Result<Vec<FormatRead>, Saved> {
        if let Some((_, data)) = &self.own {
            return Err(Saved::Data(data.clone()));
        }
        let Some((offer, mimes)) = &self.current else {
            return Err(Saved::Plain);
        };
        if !self.truncated && mimes.iter().all(|m| TEXT_MIMES.contains(&m.as_str())) {
            return Err(Saved::Plain);
        }
        let mut wanted: Vec<(usize, &String)> = Vec::new();
        for (index, mime) in mimes.iter().enumerate() {
            if !META_MIMES.contains(&mime.as_str()) && !wanted.iter().any(|(_, m)| *m == mime) {
                wanted.push((index, mime));
            }
        }
        // Text first: a source that writes one format after another, or a large one, must not
        // leave it out. The formats are offered again in the source's order.
        wanted.sort_by_key(|(_, mime)| !TEXT_MIMES.contains(&mime.as_str()));
        wanted.truncate(MAX_FORMATS);
        // Every format is asked for at once, each through a pipe of its own, and read as it comes.
        let mut reads: Vec<FormatRead> = Vec::new();
        let mut ends = Vec::new();
        for (index, mime) in wanted {
            let Ok((read, write)) = rustix::pipe::pipe_with(rustix::pipe::PipeFlags::CLOEXEC) else {
                return Err(Saved::Unreadable);
            };
            offer.receive(mime, &write);
            let _ = rustix::fs::fcntl_setfl(&read, rustix::fs::OFlags::NONBLOCK);
            reads.push(FormatRead { name: mime.clone(), index, pipe: File::from(read), data: Some(Vec::new()), done: false });
            ends.push(write);
        }
        // The write ends travel with the requests; they are closed once sent, so that each
        // pipe reports end-of-file when its writer is done.
        let _ = conn.flush();
        drop(ends);
        Ok(reads)
    }

    fn source_cancelled(&mut self, id: ObjectId) {
        if let Some((source, _)) = &self.own
            && source.id() == id
        {
            source.destroy();
            self.own = None;
        } else if let Some(at) = self.replaced.iter().position(|s| s.id() == id) {
            self.replaced.swap_remove(at).destroy();
        }
    }
}

/// Reads what [`Worker::save_request`] asked for as it comes, for [`SAVE_TIME`] at most.
fn collect(mut reads: Vec<FormatRead>) -> Saved {
    let deadline = Instant::now() + SAVE_TIME;
    let mut total = 0usize;
    let mut chunk = vec![0u8; 64 * 1024];
    while reads.iter().any(|r| !r.done) {
        let Some(left) = deadline.checked_duration_since(Instant::now()) else { break };
        let waiting: Vec<std::os::fd::BorrowedFd<'_>> = reads.iter().filter(|r| !r.done).map(|r| r.pipe.as_fd()).collect();
        let _ = wl::poll_readable(&waiting, Some(left.min(Duration::from_millis(50))));
        for read in reads.iter_mut().filter(|r| !r.done) {
            loop {
                match read.pipe.read(&mut chunk) {
                    Ok(0) => {
                        read.done = true;
                        break;
                    }
                    Ok(n) => {
                        total += n;
                        match read.data.as_mut() {
                            // Too much to keep: this format is left out.
                            Some(_) if total > MAX_SAVED => {
                                read.data = None;
                                read.done = true;
                                break;
                            }
                            Some(data) => data.extend_from_slice(&chunk[..n]),
                            None => {}
                        }
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => break,
                    Err(_) => {
                        read.data = None;
                        read.done = true;
                        break;
                    }
                }
            }
        }
    }
    // A format that did not arrive in time, or in full, is left out.
    reads.sort_by_key(|r| r.index);
    let formats: Vec<Format> = reads
        .into_iter()
        .filter(|r| r.done)
        .filter_map(|r| Some(Format { kind: r.name.clone(), name: r.name, unit: 8, data: r.data?.into() }))
        .collect();
    if formats.iter().all(|f| f.data.is_empty()) {
        return Saved::Unreadable;
    }
    Saved::Data(ClipboardData::from_formats(formats))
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
                    $source_mod::Event::Send { mime_type, fd } => worker.source_send(source.id(), &mime_type, fd),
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

struct WaylandSession {
    conn: Connection,
    queue: wayland_client::EventQueue<Worker>,
    worker: Worker,
    protocol: ClipboardProtocol,
}

impl Session for WaylandSession {
    fn protocol(&self) -> ClipboardProtocol {
        self.protocol
    }

    fn run(self: Box<Self>, inbox: &Receiver<Command>, wake: &WakerRead) -> Exit {
        let this = *self;
        run(this.conn, this.queue, this.worker, inbox, wake)
    }
}

/// Connects through a data-control protocol.
pub(super) fn connect_wayland(
    protocol: Option<ClipboardProtocol>,
    shared: &Arc<Shared>,
) -> Result<Box<dyn Session>> {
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
             (GNOME offers neither)",
        ));
    };
    let mut worker = Worker {
        shared: Arc::clone(shared),
        manager,
        device,
        offers: HashMap::new(),
        current: None,
        reading: None,
        truncated: false,
        own: None,
        replaced: Vec::new(),
        finished: false,
    };
    shared.pending();
    // The compositor announces the current selection right after the
    // device is created; a round-trip guarantees we have seen it. With an
    // empty clipboard no selection event is sent at all.
    queue.roundtrip(&mut worker).map_err(Error::wl)?;
    if worker.reading.is_none() && shared.lock().content.is_none() {
        shared.publish(ClipboardContent::Empty);
    }
    Ok(Box::new(WaylandSession {
        conn,
        queue,
        worker,
        protocol,
    }))
}

fn run(
    conn: Connection,
    mut queue: wayland_client::EventQueue<Worker>,
    mut worker: Worker,
    inbox: &Receiver<Command>,
    wake: &WakerRead,
) -> Exit {
    let qh = queue.handle();
    let failure = loop {
        wake.drain();
        loop {
            match inbox.try_recv() {
                Ok(Command::SetText(text)) => worker.set_text(&qh, text),
                Ok(Command::SetData(data)) => worker.set_data(&qh, data),
                Ok(Command::Save(answer)) => {
                    let _ = answer.send(worker.save(&conn));
                }
                Ok(Command::SaveStart(asked, answer)) => match worker.save_request(&conn) {
                    Ok(reads) => {
                        // Once the compositor has passed the requests on, the selection may change:
                        // its owner writes to the pipes it holds all the same.
                        let passed = conn.roundtrip().is_ok();
                        let read = move || {
                            let _ = answer.send(collect(reads));
                        };
                        if passed {
                            let _ = std::thread::Builder::new().name("sextant-clipboard-save".into()).spawn(read);
                        } else {
                            read();
                        }
                        let _ = asked.send(());
                    }
                    Err(known) => {
                        let _ = (answer.send(known), asked.send(()));
                    }
                },
                Ok(Command::Clear) => worker.clear(),
                Ok(Command::Stop) | Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    return Exit::Stop;
                }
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
    Exit::Failed(failure)
}
