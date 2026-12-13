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

use super::{ClipboardContent, ClipboardProtocol, Command, Exit, MAX_TEXT, READ_TIMEOUT, Session, Shared};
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

/// What a clock tick (timestamp) is wanted for.
enum Pending {
    Own(Arc<str>),
    Clear,
}

struct X11Session {
    x: X,
    window: Window,
    atoms: Atoms,
    shared: Arc<Shared>,
    reading: Option<Reading>,
    next_transfer: usize,
    /// Text we serve while we own the selection.
    own: Option<Arc<str>>,
    pending: Vec<Pending>,
}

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
            match &self.own {
                Some(text) => self.shared.publish(ClipboardContent::Text(text.to_string())),
                None => self.shared.publish(ClipboardContent::Empty),
            }
        } else {
            self.own = None;
            self.shared.pending();
            self.request(self.atoms.targets, Stage::Targets)?;
        }
        Ok(())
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
            Pending::Own(text) => {
                self.own = Some(text);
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

    /// Another client wants our text.
    fn selection_request(&mut self, request: SelectionRequestEvent) -> Result<()> {
        // Obsolete clients pass no property; ICCCM says to use the target.
        let property = if request.property == x11rb::NONE {
            request.target
        } else {
            request.property
        };
        let text = self
            .own
            .clone()
            .filter(|_| request.selection == self.atoms.clipboard && request.owner == self.window);
        let conn = &self.x.conn;
        let limit = conn.maximum_request_bytes().saturating_sub(64);
        let served = match text {
            None => false,
            Some(_) if request.target == self.atoms.targets => {
                let targets = [
                    self.atoms.targets,
                    self.atoms.timestamp,
                    self.atoms.utf8_string,
                    self.atoms.text_plain_utf8,
                    self.atoms.text_plain,
                    self.atoms.text,
                    AtomEnum::STRING.into(),
                ];
                conn.change_property32(
                    PropMode::REPLACE,
                    request.requestor,
                    property,
                    AtomEnum::ATOM,
                    &targets,
                )?;
                true
            }
            Some(text) if request.target == Atom::from(AtomEnum::STRING) => {
                let bytes = encode_latin1(&text);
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
            Some(text)
                if [
                    self.atoms.utf8_string,
                    self.atoms.text_plain_utf8,
                    self.atoms.text_plain,
                    self.atoms.text,
                ]
                .contains(&request.target) =>
            {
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
            Some(_) => false,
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
        Ok(())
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
                    Ok(Command::SetText(text)) => self.with_timestamp(Pending::Own(text.into()))?,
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
        pending: Vec::new(),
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
