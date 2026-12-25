//! The X11 `CLIPBOARD` selection through XWayland.
//!
//! Selections are a conversation between X11 clients: the owner answers
//! `ConvertSelection` requests by writing a property on the requestor's
//! window. Nothing in it needs keyboard focus, so it serves where the
//! compositor has no data-control protocol (GNOME).
//!
//! * Changes are observed with XFIXES selection-owner notifications.
//! * Reading asks for `TARGETS`, then for the best text target; large
//!   transfers arriving through the `INCR` protocol are assembled.
//! * Writing takes ownership with a server timestamp (ICCCM 2.1) and answers
//!   `TARGETS` and the text targets. Text is written in one property, which
//!   bounds it by the server's maximum request size (16 MiB on XWayland;
//!   this crate caps clipboard text at 4 MiB anyway).
//!
//! Exercised against labwc's XWayland with `xclip` as the peer in
//! `tests/labwc.rs`.

use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

use x11rb::connection::{Connection, RequestConnection};
use x11rb::protocol::Event;
use x11rb::protocol::xfixes::{self, ConnectionExt as _, SelectionEventMask};
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ConnectionExt as _, CreateWindowAux, EventMask, PropMode, Property,
    SELECTION_NOTIFY_EVENT, SelectionNotifyEvent, SelectionRequestEvent, Window,
    WindowClass,
};
use x11rb::wrapper::ConnectionExt as _;

use super::{
    ClipboardContent, ClipboardData, ClipboardProtocol, Command, Exit, Format, MAX_FORMATS, MAX_SAVED, MAX_TEXT,
    READ_TIMEOUT, SAVE_TIME, Saved, Session, Shared,
};
use crate::error::{Error, Result};
use crate::wl::WakerRead;
use crate::x11::{self, X};

struct Atoms {
    clipboard: Atom,
    targets: Atom,
    utf8_string: Atom,
    text_plain_utf8: Atom,
    text_plain: Atom,
    text: Atom,
    incr: Atom,
    timestamp: Atom,
    /// Conversion targets that are not data (`MULTIPLE`, `SAVE_TARGETS`, ...).
    meta: [Atom; 5],
    /// Properties on our window that `Clipboard::save` reads formats into, one per transfer
    /// (see `X11Session::abandoned`).
    save: [Atom; 4],
    /// Properties on our window that conversions are delivered to. Two, used
    /// alternately, so that the answer to a superseded request is recognisable.
    transfer: [Atom; 2],
    /// Property touched to obtain a server timestamp.
    clock: Atom,
}

/// Which text encoding a target carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Encoding {
    Utf8,
    Latin1,
}

/// Decodes selection data.
pub(crate) fn decode(data: &[u8], encoding: Encoding) -> String {
    match encoding {
        Encoding::Utf8 => String::from_utf8_lossy(data).into_owned(),
        Encoding::Latin1 => data.iter().map(|b| char::from(*b)).collect(),
    }
}

/// Encodes text for a `STRING` (Latin-1) target; other characters become `?`.
pub(crate) fn encode_latin1(text: &str) -> Vec<u8> {
    text.chars()
        .map(|c| u8::try_from(u32::from(c)).unwrap_or(b'?'))
        .collect()
}

enum Stage {
    /// Waiting for the owner's list of targets.
    Targets,
    /// Waiting for the text itself.
    Text(Encoding),
    /// Receiving the text in `INCR` chunks.
    Incr(Encoding, Vec<u8>),
}

struct Reading {
    stage: Stage,
    /// What was asked for: an answer for anything else belongs to an earlier request.
    target: Atom,
    property: Atom,
    started: Instant,
}

/// One format we serve, with its atoms looked up.
struct Served {
    format: Format,
    target: Atom,
    kind: Atom,
}

/// What we serve while we own the selection.
enum Own {
    Text(Arc<str>),
    Data(Vec<Served>),
}

/// What a clock tick (timestamp) is wanted for.
enum Pending {
    Own(Own),
    Clear,
}

struct X11Session {
    x: X,
    window: Window,
    atoms: Atoms,
    shared: Arc<Shared>,
    reading: Option<Reading>,
    next_transfer: usize,
    /// What we serve while we own the selection.
    own: Option<Own>,
    /// The server time the selection was last taken at.
    owned_since: u32,
    pending: Vec<Pending>,
    /// The targets the selection's owner offers, once known.
    offered: Vec<Atom>,
    /// The selection's text was longer than is read.
    truncated: bool,
    /// Bumped on every change of owner, so that a long read notices one.
    changes: u64,
    /// When a transfer into each of `Atoms::save` was left unfinished. Its owner may still write
    /// the rest there, so the property is not used again for [`ABANDONED`].
    abandoned: [Option<Instant>; 4],
}

/// How long a property that a transfer was left unfinished on stays unused (GTK gives up on a
/// stalled transfer after about 30 s).
const ABANDONED: Duration = Duration::from_secs(60);

impl X11Session {
    fn request(&mut self, target: Atom, stage: Stage) -> Result<()> {
        let property = self.atoms.transfer[self.next_transfer % 2];
        self.next_transfer += 1;
        self.x.conn.delete_property(self.window, property)?;
        self.x.conn.convert_selection(
            self.window,
            self.atoms.clipboard,
            target,
            property,
            x11rb::CURRENT_TIME,
        )?;
        self.reading = Some(Reading {
            stage,
            target,
            property,
            started: Instant::now(),
        });
        Ok(())
    }

    /// Starts reading the current selection (or publishes it when trivial).
    fn refresh(&mut self) -> Result<()> {
        self.reading = None;
        self.offered.clear();
        self.truncated = false;
        self.changes += 1;
        let owner = self
            .x
            .conn
            .get_selection_owner(self.atoms.clipboard)?
            .reply()?
            .owner;
        if owner == x11rb::NONE {
            self.own = None;
            self.shared.publish(ClipboardContent::Empty);
        } else if owner == self.window {
            let content = match &self.own {
                Some(Own::Text(text)) => ClipboardContent::Text(text.to_string()),
                Some(Own::Data(formats)) => self.text_of(formats),
                None => ClipboardContent::Empty,
            };
            self.shared.publish(content);
        } else {
            self.own = None;
            self.shared.pending();
            self.request(self.atoms.targets, Stage::Targets)?;
        }
        Ok(())
    }

    /// What formats we serve read as: their text, when one of them is text.
    fn text_of(&self, formats: &[Served]) -> ClipboardContent {
        let found = self.text_target(&formats.iter().map(|f| f.target).collect::<Vec<_>>());
        match found.and_then(|(target, encoding)| formats.iter().find(|f| f.target == target).map(|f| (f, encoding))) {
            Some((served, encoding)) => ClipboardContent::Text(decode(&served.format.data[..served.format.data.len().min(MAX_TEXT)], encoding)),
            None => ClipboardContent::NonText,
        }
    }

    fn text_target(&self, offered: &[Atom]) -> Option<(Atom, Encoding)> {
        [
            (self.atoms.utf8_string, Encoding::Utf8),
            (self.atoms.text_plain_utf8, Encoding::Utf8),
            (Atom::from(AtomEnum::STRING), Encoding::Latin1),
            (self.atoms.text, Encoding::Utf8),
            (self.atoms.text_plain, Encoding::Utf8),
        ]
        .into_iter()
        .find(|(atom, _)| offered.contains(atom))
    }

    /// The owner answered (or refused) a conversion.
    fn selection_notify(&mut self, target: Atom, property: Atom) -> Result<()> {
        let Some(reading) = self.reading.take() else {
            return Ok(());
        };
        if target != reading.target || matches!(reading.stage, Stage::Incr(..)) {
            // A late answer (or refusal) from an owner asked before, possibly a different one:
            // taking it for the current request would drop that request's text.
            if property != x11rb::NONE && property != reading.property {
                self.x.conn.delete_property(self.window, property)?;
            }
            self.reading = Some(reading);
            return Ok(());
        }
        if property == x11rb::NONE {
            return match reading.stage {
                // Some owners do not implement TARGETS; ask for text outright.
                Stage::Targets => self.request(self.atoms.utf8_string, Stage::Text(Encoding::Utf8)),
                _ => {
                    self.shared.publish(ClipboardContent::NonText);
                    Ok(())
                }
            };
        }
        if property != reading.property {
            // The answer to a request we have since replaced.
            self.x.conn.delete_property(self.window, property)?;
            self.reading = Some(reading);
            return Ok(());
        }
        let reply = self
            .x
            .conn
            .get_property(true, self.window, property, AtomEnum::ANY, 0, u32::MAX)?
            .reply()?;
        match reading.stage {
            Stage::Targets => {
                let offered: Vec<Atom> = reply.value32().map(Iterator::collect).unwrap_or_default();
                self.offered.clone_from(&offered);
                match self.text_target(&offered) {
                    Some((target, encoding)) => self.request(target, Stage::Text(encoding))?,
                    None if offered.is_empty() => self.shared.publish(ClipboardContent::Empty),
                    None => self.shared.publish(ClipboardContent::NonText),
                }
            }
            Stage::Text(encoding) if reply.type_ == self.atoms.incr => {
                // Deleting the property (done by the read above) tells the
                // owner to start sending chunks.
                self.reading = Some(Reading {
                    stage: Stage::Incr(encoding, Vec::new()),
                    target: reading.target,
                    property,
                    started: Instant::now(),
                });
            }
            Stage::Text(encoding) => {
                let mut data = reply.value;
                self.truncated = data.len() > MAX_TEXT;
                data.truncate(MAX_TEXT);
                self.shared
                    .publish(ClipboardContent::Text(decode(&data, encoding)));
            }
            Stage::Incr(..) => self.reading = Some(reading),
        }
        Ok(())
    }

    /// A property on our window changed: an `INCR` chunk, or the clock tick.
    fn property_notify(&mut self, atom: Atom, state: Property, time: u32) -> Result<()> {
        if atom == self.atoms.clock {
            return self.clock_tick(time);
        }
        if state != Property::NEW_VALUE {
            return Ok(());
        }
        let Some(mut reading) = self.reading.take() else {
            return Ok(());
        };
        let (encoding, mut data) = match reading.stage {
            Stage::Incr(encoding, data) if reading.property == atom => (encoding, data),
            stage => {
                reading.stage = stage;
                self.reading = Some(reading);
                return Ok(());
            }
        };
        let chunk = self
            .x
            .conn
            .get_property(true, self.window, atom, AtomEnum::ANY, 0, u32::MAX)?
            .reply()?
            .value;
        if chunk.is_empty() || data.len() + chunk.len() > MAX_TEXT {
            self.truncated = !chunk.is_empty();
            let room = MAX_TEXT.saturating_sub(data.len()).min(chunk.len());
            data.extend_from_slice(&chunk[..room]);
            self.shared
                .publish(ClipboardContent::Text(decode(&data, encoding)));
        } else {
            data.extend_from_slice(&chunk);
            self.reading = Some(Reading {
                stage: Stage::Incr(encoding, data),
                target: reading.target,
                property: atom,
                started: Instant::now(),
            });
        }
        Ok(())
    }

    /// Asks the server for a timestamp by touching a property; the answer
    /// arrives as a `PropertyNotify` (see [`clock_tick`](Self::clock_tick)).
    fn with_timestamp(&mut self, pending: Pending) -> Result<()> {
        self.pending.push(pending);
        self.x.conn.change_property8(
            PropMode::APPEND,
            self.window,
            self.atoms.clock,
            AtomEnum::STRING,
            &[],
        )?;
        Ok(())
    }

    fn clock_tick(&mut self, time: u32) -> Result<()> {
        if self.pending.is_empty() {
            return Ok(());
        }
        match self.pending.remove(0) {
            Pending::Own(own) => {
                self.own = Some(own);
                self.owned_since = time;
                self.x
                    .conn
                    .set_selection_owner(self.window, self.atoms.clipboard, time)?;
                let owner = self
                    .x
                    .conn
                    .get_selection_owner(self.atoms.clipboard)?
                    .reply()?
                    .owner;
                if owner != self.window {
                    // Someone took the selection with a later timestamp.
                    self.own = None;
                }
            }
            Pending::Clear => {
                self.own = None;
                self.x
                    .conn
                    .set_selection_owner(x11rb::NONE, self.atoms.clipboard, time)?;
            }
        }
        // The XFIXES owner-change notification that follows publishes the
        // new state; when ownership did not change hands (we already owned
        // it) no notification comes, so publish here as well.
        self.refresh()
    }

    /// Another client wants what we put on the clipboard.
    fn selection_request(&mut self, request: SelectionRequestEvent) -> Result<()> {
        // Obsolete clients pass no property; ICCCM says to use the target.
        let property = if request.property == x11rb::NONE {
            request.target
        } else {
            request.property
        };
        let own = self
            .own
            .as_ref()
            .filter(|_| request.selection == self.atoms.clipboard && request.owner == self.window);
        let conn = &self.x.conn;
        let limit = conn.maximum_request_bytes().saturating_sub(64);
        let text_targets = [
            self.atoms.utf8_string,
            self.atoms.text_plain_utf8,
            self.atoms.text_plain,
            self.atoms.text,
        ];
        let served = match own {
            None => false,
            Some(own) if request.target == self.atoms.targets => {
                let mut targets = vec![self.atoms.targets, self.atoms.timestamp];
                match own {
                    Own::Text(_) => targets.extend(text_targets.iter().copied().chain([AtomEnum::STRING.into()])),
                    Own::Data(formats) => targets.extend(formats.iter().map(|f| f.target)),
                }
                conn.change_property32(PropMode::REPLACE, request.requestor, property, AtomEnum::ATOM, &targets)?;
                true
            }
            Some(_) if request.target == self.atoms.timestamp => {
                conn.change_property32(PropMode::REPLACE, request.requestor, property, AtomEnum::INTEGER, &[self.owned_since])?;
                true
            }
            Some(Own::Data(formats)) => match formats.iter().find(|f| f.target == request.target) {
                // Written in one property: up to the server's request size (16 MiB on XWayland).
                Some(f) if f.format.data.len() <= limit => {
                    conn.change_property(PropMode::REPLACE, request.requestor, property, f.kind, f.format.unit, (f.format.data.len() * 8 / usize::from(f.format.unit.max(8))) as u32, &f.format.data)?;
                    true
                }
                _ => false,
            },
            Some(Own::Text(text)) if request.target == Atom::from(AtomEnum::STRING) => {
                let bytes = encode_latin1(text);
                if bytes.len() <= limit {
                    conn.change_property8(
                        PropMode::REPLACE,
                        request.requestor,
                        property,
                        AtomEnum::STRING,
                        &bytes,
                    )?;
                }
                bytes.len() <= limit
            }
            Some(Own::Text(text)) if text_targets.contains(&request.target) => {
                // TEXT lets the owner choose the encoding; the property's
                // type says which one was chosen.
                let kind = if request.target == self.atoms.text {
                    self.atoms.utf8_string
                } else {
                    request.target
                };
                if text.len() <= limit {
                    conn.change_property8(
                        PropMode::REPLACE,
                        request.requestor,
                        property,
                        kind,
                        text.as_bytes(),
                    )?;
                }
                text.len() <= limit
            }
            Some(Own::Text(_)) => false,
        };
        let notify = SelectionNotifyEvent {
            response_type: SELECTION_NOTIFY_EVENT,
            sequence: 0,
            time: request.time,
            requestor: request.requestor,
            selection: request.selection,
            target: request.target,
            property: if served { property } else { x11rb::NONE },
        };
        conn.send_event(false, request.requestor, EventMask::NO_EVENT, notify)?;
        if served && request.target != self.atoms.targets && request.target != self.atoms.timestamp {
            self.shared.served();
        }
        Ok(())
    }

    fn atom_name(&self, atom: Atom) -> Result<String> {
        Ok(String::from_utf8_lossy(&self.x.conn.get_atom_name(atom)?.reply()?.name).into_owned())
    }

    /// The formats of `data` with their atoms, to serve.
    fn served_formats(&self, data: ClipboardData) -> Result<Vec<Served>> {
        let mut out: Vec<Served> = Vec::new();
        for format in data.formats_raw() {
            let target = self.x.atom(&format.name)?;
            if out.iter().any(|f| f.target == target) || self.atoms.meta.contains(&target) || target == self.atoms.targets {
                continue;
            }
            let unit = match format.unit {
                // Whole items only: a request whose length disagrees is malformed.
                16 | 32 if format.data.len() % usize::from(format.unit / 8) == 0 => format.unit,
                _ => 8,
            };
            out.push(Served { format: Format { unit, ..format.clone() }, target, kind: self.x.atom(&format.kind)? });
        }
        Ok(out)
    }

    /// Reads every format the selection's owner offers (see `Clipboard::save`).
    fn save(&mut self) -> Result<Saved> {
        match &self.own {
            Some(Own::Data(formats)) => return Ok(Saved::Data(ClipboardData::from_formats(formats.iter().map(|f| f.format.clone()).collect()))),
            Some(Own::Text(_)) => return Ok(Saved::Plain),
            None => {}
        }
        let text = [self.atoms.utf8_string, self.atoms.text_plain_utf8, self.atoms.text_plain, self.atoms.text, AtomEnum::STRING.into()];
        let mut wanted: Vec<(usize, Atom)> = Vec::new();
        for (index, target) in self.offered.iter().enumerate() {
            if *target != self.atoms.targets
                && *target != self.atoms.timestamp
                && !self.atoms.meta.contains(target)
                && !wanted.iter().any(|(_, t)| t == target)
            {
                wanted.push((index, *target));
            }
        }
        if !self.truncated && wanted.iter().all(|(_, t)| text.contains(t)) {
            return Ok(Saved::Plain);
        }
        // Text first: a slow or large format ahead of it must not leave it out. The formats
        // are offered again in the owner's order.
        wanted.sort_by_key(|(_, t)| !text.contains(t));
        wanted.truncate(MAX_FORMATS);
        let deadline = Instant::now() + SAVE_TIME;
        let changes = self.changes;
        let mut total = 0;
        let mut formats = Vec::new();
        for (index, target) in wanted {
            if let Some(format) = self.convert(target, deadline, &mut total)? {
                formats.push((index, format));
            }
            if self.changes != changes {
                // Another program took the selection meanwhile: what was read is not all of anything.
                return Ok(Saved::Unreadable);
            }
            if Instant::now() >= deadline {
                break;
            }
        }
        if formats.iter().all(|(_, f): &(usize, Format)| f.data.is_empty()) {
            return Ok(Saved::Unreadable);
        }
        formats.sort_by_key(|(index, _)| *index);
        Ok(Saved::Data(ClipboardData::from_formats(formats.into_iter().map(|(_, f)| f).collect())))
    }

    /// Converts the selection to `target` and reads the answer, `INCR` transfers included.
    /// `None` when the owner refuses, does not answer by `deadline`, or sends more than can be
    /// kept or served back.
    fn convert(&mut self, target: Atom, deadline: Instant, total: &mut usize) -> Result<Option<Format>> {
        let now = Instant::now();
        let Some(slot) = self.abandoned.iter().position(|at| at.is_none_or(|at| now.duration_since(at) >= ABANDONED)) else {
            return Ok(None);
        };
        // Taken as abandoned until the transfer is seen through.
        self.abandoned[slot] = Some(now);
        let (format, finished) = self.receive(target, self.atoms.save[slot], deadline, total)?;
        if finished {
            self.abandoned[slot] = None;
        }
        Ok(format)
    }

    /// The transfer of [`convert`](Self::convert) through `property`, and whether it finished:
    /// one cut short may still be under way at its owner.
    fn receive(&mut self, target: Atom, property: Atom, deadline: Instant, total: &mut usize) -> Result<(Option<Format>, bool)> {
        // What is kept must also go back in one property: there is no INCR when serving.
        let limit = self.x.conn.maximum_request_bytes().saturating_sub(64).min(MAX_SAVED);
        let changes = self.changes;
        self.x.conn.delete_property(self.window, property)?;
        self.x.conn.convert_selection(self.window, self.atoms.clipboard, target, property, x11rb::CURRENT_TIME)?;
        self.x.conn.flush()?;
        // Type, bits per item and bytes of an INCR transfer under way.
        let mut incr: Option<(Atom, u8, Vec<u8>)> = None;
        loop {
            if self.changes != changes {
                return Ok((None, false));
            }
            let Some(event) = self.x.conn.poll_for_event()? else {
                let Some(left) = deadline.checked_duration_since(Instant::now()) else {
                    return Ok((None, false));
                };
                self.x.wait(&[], Some(left.min(Duration::from_millis(50))))?;
                continue;
            };
            match event {
                // A late answer to an earlier transfer of ours: its data is not this one.
                Event::SelectionNotify(event)
                    if event.requestor == self.window
                        && self.atoms.save.contains(&event.property)
                        && (event.property != property || event.target != target) => {}
                Event::SelectionNotify(event) if event.requestor == self.window && event.target == target && (event.property == property || event.property == x11rb::NONE) => {
                    if event.property == x11rb::NONE {
                        return Ok((None, true));
                    }
                    let reply = self.x.conn.get_property(true, self.window, property, AtomEnum::ANY, 0, u32::MAX)?.reply()?;
                    if reply.type_ == x11rb::NONE {
                        // The property is not there after all.
                        return Ok((None, true));
                    }
                    if reply.type_ == self.atoms.incr {
                        // Deleting the property (done by the read above) starts the transfer.
                        incr = Some((x11rb::NONE, 8, Vec::new()));
                        continue;
                    }
                    *total += reply.value.len();
                    if *total > MAX_SAVED || reply.value.len() > limit {
                        return Ok((None, true));
                    }
                    let (name, kind) = (self.atom_name(target)?, self.atom_name(reply.type_)?);
                    return Ok((Some(Format { name, kind, unit: reply.format, data: reply.value.into() }), true));
                }
                Event::PropertyNotify(event) if event.window == self.window && event.atom == property => {
                    let Some((kind, unit, data)) = incr.as_mut() else { continue };
                    if event.state != Property::NEW_VALUE {
                        continue;
                    }
                    let reply = self.x.conn.get_property(true, self.window, property, AtomEnum::ANY, 0, u32::MAX)?.reply()?;
                    if reply.value.is_empty() {
                        let (kind, unit, data) = (*kind, *unit, std::mem::take(data));
                        if kind == x11rb::NONE {
                            return Ok((None, true));
                        }
                        let (name, kind) = (self.atom_name(target)?, self.atom_name(kind)?);
                        return Ok((Some(Format { name, kind, unit, data: data.into() }), true));
                    }
                    *total += reply.value.len();
                    if *total > MAX_SAVED || data.len() + reply.value.len() > limit {
                        return Ok((None, false));
                    }
                    (*kind, *unit) = (reply.type_, reply.format);
                    data.extend_from_slice(&reply.value);
                }
                other => match self.handle(other) {
                    Err(Error::Ipc(_)) => {}
                    other => other?,
                },
            }
        }
    }

    fn handle(&mut self, event: Event) -> Result<()> {
        match event {
            Event::XfixesSelectionNotify(event) if event.selection == self.atoms.clipboard => {
                self.refresh()
            }
            Event::SelectionNotify(event) if event.requestor == self.window => {
                self.selection_notify(event.target, event.property)
            }
            Event::PropertyNotify(event) if event.window == self.window => {
                self.property_notify(event.atom, event.state, event.time)
            }
            Event::SelectionRequest(event) => self.selection_request(event),
            Event::SelectionClear(event) if event.selection == self.atoms.clipboard => {
                self.own = None;
                Ok(())
            }
            _ => Ok(()),
        }
    }

    /// Handles everything queued. Requests made while handling can queue
    /// more events, hence the loop until the queue is empty.
    fn drain(&mut self) -> Result<()> {
        while let Some(event) = self.x.conn.poll_for_event()? {
            match self.handle(event) {
                // One refused request (a requestor that vanished, a property
                // that was deleted under us) does not end the session.
                Err(Error::Ipc(_)) => {}
                other => other?,
            }
        }
        if self
            .reading
            .as_ref()
            .is_some_and(|reading| reading.started.elapsed() > READ_TIMEOUT)
        {
            // The owner never answered.
            self.reading = None;
            self.shared.publish(ClipboardContent::NonText);
        }
        Ok(())
    }

    fn serve(&mut self, inbox: &Receiver<Command>, wake: &WakerRead) -> Result<Exit> {
        loop {
            wake.drain();
            loop {
                match inbox.try_recv() {
                    Ok(Command::SetText(text)) => self.with_timestamp(Pending::Own(Own::Text(text.into())))?,
                    Ok(Command::SetData(data)) => {
                        let formats = self.served_formats(data)?;
                        self.with_timestamp(Pending::Own(Own::Data(formats)))?;
                    }
                    Ok(Command::Save(answer)) => {
                        // A refused or broken read leaves the clipboard to plain restoring; a
                        // lost connection shows on the next round of events.
                        let saved = self.save().unwrap_or(Saved::Unreadable);
                        let _ = answer.send(saved);
                    }
                    Ok(Command::Clear) => self.with_timestamp(Pending::Clear)?,
                    Ok(Command::Stop) | Err(TryRecvError::Disconnected) => return Ok(Exit::Stop),
                    Err(TryRecvError::Empty) => break,
                }
            }
            self.drain()?;
            let timeout = (self.reading.is_some() || !self.pending.is_empty())
                .then_some(Duration::from_millis(250));
            self.x.wait(&[wake.fd()], timeout)?;
        }
    }
}

impl Session for X11Session {
    fn protocol(&self) -> ClipboardProtocol {
        ClipboardProtocol::X11
    }

    fn run(mut self: Box<Self>, inbox: &Receiver<Command>, wake: &WakerRead) -> Exit {
        match self.serve(inbox, wake) {
            Ok(exit) => exit,
            Err(err) => Exit::Failed(err.to_string()),
        }
    }
}

/// Connects to the X11 display and starts following its `CLIPBOARD`.
pub(super) fn connect(shared: &Arc<Shared>) -> Result<Box<dyn Session>> {
    let x = x11::connect()?;
    if x.conn
        .extension_information(xfixes::X11_EXTENSION_NAME)?
        .is_none()
    {
        return Err(Error::unsupported(
            "XFIXES",
            "the X11 server lacks the XFIXES extension, so clipboard changes cannot be observed",
        ));
    }
    x.conn.xfixes_query_version(5, 0)?.reply()?;
    let atoms = Atoms {
        clipboard: x.atom("CLIPBOARD")?,
        targets: x.atom("TARGETS")?,
        utf8_string: x.atom("UTF8_STRING")?,
        text_plain_utf8: x.atom("text/plain;charset=utf-8")?,
        text_plain: x.atom("text/plain")?,
        text: x.atom("TEXT")?,
        incr: x.atom("INCR")?,
        timestamp: x.atom("TIMESTAMP")?,
        meta: [x.atom("MULTIPLE")?, x.atom("SAVE_TARGETS")?, x.atom("DELETE")?, x.atom("INSERT_SELECTION")?, x.atom("INSERT_PROPERTY")?],
        save: [x.atom("SEXTANT_SAVE_0")?, x.atom("SEXTANT_SAVE_1")?, x.atom("SEXTANT_SAVE_2")?, x.atom("SEXTANT_SAVE_3")?],
        transfer: [x.atom("SEXTANT_SELECTION_0")?, x.atom("SEXTANT_SELECTION_1")?],
        clock: x.atom("SEXTANT_CLOCK")?,
    };
    let window = x.conn.generate_id()?;
    x.conn
        .create_window(
            x11rb::COPY_DEPTH_FROM_PARENT,
            window,
            x.root,
            -10,
            -10,
            1,
            1,
            0,
            WindowClass::INPUT_ONLY,
            x11rb::COPY_FROM_PARENT,
            &CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE),
        )?
        .check()?;
    x.conn
        .xfixes_select_selection_input(
            window,
            atoms.clipboard,
            SelectionEventMask::SET_SELECTION_OWNER
                | SelectionEventMask::SELECTION_WINDOW_DESTROY
                | SelectionEventMask::SELECTION_CLIENT_CLOSE,
        )?
        .check()?;
    let mut session = X11Session {
        x,
        window,
        atoms,
        shared: Arc::clone(shared),
        reading: None,
        next_transfer: 0,
        own: None,
        owned_since: x11rb::CURRENT_TIME,
        pending: Vec::new(),
        offered: Vec::new(),
        truncated: false,
        changes: 0,
        abandoned: [None; 4],
    };
    // Learn the current content before the handle is handed out, so that
    // `content()` and `with_restored` start from the truth.
    session.refresh()?;
    let deadline = Instant::now() + READ_TIMEOUT;
    while session.reading.is_some() && Instant::now() < deadline {
        session.drain()?;
        if session.reading.is_some() {
            session.x.wait(&[], Some(Duration::from_millis(50)))?;
        }
    }
    session.drain()?;
    Ok(Box::new(session))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_encodings() {
        assert_eq!(decode("Rarity: Rare\n✓".as_bytes(), Encoding::Utf8), "Rarity: Rare\n✓");
        assert_eq!(decode(&[b'a', 0xe9], Encoding::Latin1), "aé");
        assert_eq!(decode(&[b'a', 0xff, b'b'], Encoding::Utf8), "a\u{fffd}b");
        assert_eq!(encode_latin1("aé✓"), vec![b'a', 0xe9, b'?']);
        assert_eq!(decode(&encode_latin1("/hideout é"), Encoding::Latin1), "/hideout é");
    }
}
