//! Clicks in the game, seen without taking them: what closes the price panel when the player
//! clicks back into the game.
//!
//! Path of Exile is an X11 client under XWayland, and XWayland hears every press made in one
//! of its windows. XInput 2 raw button events on the root window report those presses to any
//! X11 client as they happen, and leave them to the window that was clicked. Sextant's own
//! overlays are Wayland surfaces, never XWayland windows, so a press reported this way was not
//! made on one of them. Presses in native Wayland windows are not seen; clicking one moves the
//! focus away from the game, which the focus tracker reports instead.
//!
//! Only the left, right and middle buttons count. The thumb buttons and the wheel are left
//! out: they are bound as hotkeys, and scrolling is not clicking away.
//!
//! The connection is made again after XWayland restarts, with backoff.
//!
//! ```no_run
//! use sextant_platform::clicks::ClickWatcher;
//!
//! let watcher = ClickWatcher::spawn(|button| println!("{button:?} pressed in the game"))?;
//! watcher.set_armed(true);
//! # Ok::<(), sextant_platform::Error>(())
//! ```

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::xinput::{self, ConnectionExt as _};

use crate::error::{Error, Result};
use crate::keys::MouseButton;
use crate::wake::{self, WakerRead, WakerWrite};
use crate::x11::{self, X};

/// `XIAllMasterDevices`: presses of every pointer, reported once each.
const ALL_MASTER_DEVICES: u16 = 1;

/// Reports presses of the left, right and middle buttons made in the game while armed.
pub struct ClickWatcher {
    armed: Arc<AtomicBool>,
    stop: WakerWrite,
    thread: Option<JoinHandle<()>>,
}

impl ClickWatcher {
    /// Connects to XWayland and starts reporting presses to `on_click`, on a thread of its own,
    /// once armed. Fails when no X11 display is reachable or it lacks XInput 2.
    pub fn spawn(on_click: impl FnMut(MouseButton) + Send + 'static) -> Result<ClickWatcher> {
        // The first connection is made here, so that a desktop without XWayland is told at once.
        let x = connect()?;
        let (wake, stop) = wake::waker()?;
        let armed = Arc::new(AtomicBool::new(false));
        let thread = std::thread::Builder::new()
            .name("sextant-clicks".into())
            .spawn({
                let armed = Arc::clone(&armed);
                move || run(x, &armed, &wake, on_click)
            })
            .map_err(|e| Error::Ipc(format!("cannot start the click watcher: {e}")))?;
        Ok(ClickWatcher { armed, stop, thread: Some(thread) })
    }

    /// Reports presses from now on (`true`), or stops reporting them.
    pub fn set_armed(&self, on: bool) {
        self.armed.store(on, Ordering::Relaxed);
    }
}

impl Drop for ClickWatcher {
    fn drop(&mut self) {
        self.stop.wake();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// An X11 connection listening for raw button presses.
fn connect() -> Result<X> {
    let x = x11::connect()?;
    let version = x.conn.xinput_xi_query_version(2, 2)?.reply()?;
    if (version.major_version, version.minor_version) < (2, 0) {
        return Err(Error::unsupported("XInput 2", "the X11 server has no XInput 2"));
    }
    x.conn.xinput_xi_select_events(
        x.root,
        &[xinput::EventMask { deviceid: ALL_MASTER_DEVICES, mask: vec![xinput::XIEventMask::RAW_BUTTON_PRESS] }],
    )?;
    x.conn.flush()?;
    Ok(x)
}

/// The button an X11 button number stands for, of those that count.
fn button(detail: u32) -> Option<MouseButton> {
    match detail {
        1 => Some(MouseButton::Left),
        2 => Some(MouseButton::Middle),
        3 => Some(MouseButton::Right),
        _ => None,
    }
}

fn run(mut x: X, armed: &AtomicBool, wake: &WakerRead, mut on_click: impl FnMut(MouseButton)) {
    let mut backoff = Duration::from_secs(1);
    loop {
        match serve(&x, armed, wake, &mut on_click) {
            Ok(()) => return,
            Err(_) => loop {
                // XWayland went away (a compositor restart): try again, slower each time.
                if wake.wait(Some(backoff)).unwrap_or(true) {
                    return;
                }
                backoff = (backoff * 2).min(Duration::from_secs(30));
                if let Ok(again) = connect() {
                    x = again;
                    backoff = Duration::from_secs(1);
                    break;
                }
            },
        }
    }
}

/// Reports presses until stopped (`Ok`) or the connection fails.
fn serve(x: &X, armed: &AtomicBool, wake: &WakerRead, on_click: &mut impl FnMut(MouseButton)) -> Result<()> {
    loop {
        while let Some(event) = x.conn.poll_for_event()? {
            if let Event::XinputRawButtonPress(press) = event
                && armed.load(Ordering::Relaxed)
                && let Some(button) = button(press.detail)
            {
                on_click(button);
            }
        }
        let (_, woken) = x.wait(&[wake.fd()], None)?;
        if woken[0] {
            return Ok(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_three_main_buttons_count() {
        assert_eq!(button(1), Some(MouseButton::Left));
        assert_eq!(button(2), Some(MouseButton::Middle));
        assert_eq!(button(3), Some(MouseButton::Right));
        // The wheel (4 to 7) and the thumb buttons (8, 9), which are bound as hotkeys.
        for other in [0, 4, 5, 6, 7, 8, 9, 10] {
            assert_eq!(button(other), None, "{other}");
        }
    }
}
