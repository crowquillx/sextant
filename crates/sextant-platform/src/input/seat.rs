//! Fetches the seat's current keymap over a short-lived Wayland connection.

use std::fs::File;
use std::os::unix::fs::FileExt;

use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_keyboard, wl_registry, wl_seat};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, WEnum};

use crate::error::{Error, Result};
use crate::wl;

#[derive(Default)]
struct State {
    has_keyboard: Option<bool>,
    keymap: Option<String>,
    keymap_seen: bool,
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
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

impl Dispatch<wl_seat::WlSeat, ()> for State {
    fn event(
        state: &mut Self,
        _: &wl_seat::WlSeat,
        event: wl_seat::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(caps),
        } = event
        {
            state.has_keyboard = Some(caps.contains(wl_seat::Capability::Keyboard));
        }
    }
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for State {
    fn event(
        state: &mut Self,
        _: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_keyboard::Event::Keymap { format, fd, size } = event {
            state.keymap_seen = true;
            if format != WEnum::Value(wl_keyboard::KeymapFormat::XkbV1) {
                return;
            }
            let mut buf = vec![0u8; size as usize];
            // The compositor may hand out a sealed, read-only shm file; a
            // positional read works on those without mapping it.
            if File::from(fd).read_exact_at(&mut buf, 0).is_ok() {
                while buf.last() == Some(&0) {
                    buf.pop();
                }
                state.keymap = String::from_utf8(buf).ok();
            }
        }
    }
}

/// Returns the keymap the compositor currently uses for the seat's keyboard,
/// in XKB text format, or `None` when the seat has no keyboard.
///
/// Works on every Wayland compositor: any client may bind `wl_seat` and
/// receives the keymap when it asks for the keyboard.
pub fn seat_keymap() -> Result<Option<String>> {
    let conn = wl::connect()?;
    let (globals, mut queue) = registry_queue_init::<State>(&conn).map_err(Error::wl)?;
    let qh = queue.handle();
    let Ok(seat) = globals.bind::<wl_seat::WlSeat, _, _>(&qh, 1..=7, ()) else {
        return Ok(None);
    };
    let mut state = State::default();
    queue.roundtrip(&mut state).map_err(Error::wl)?;
    if state.has_keyboard != Some(true) {
        return Ok(None);
    }
    let keyboard = seat.get_keyboard(&qh, ());
    for _ in 0..3 {
        queue.roundtrip(&mut state).map_err(Error::wl)?;
        if state.keymap_seen {
            break;
        }
    }
    if keyboard.version() >= 3 {
        keyboard.release();
    }
    let _ = conn.flush();
    Ok(state.keymap)
}
