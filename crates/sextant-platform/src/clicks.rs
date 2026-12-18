//! Clicks in the game, seen without taking them: what closes the price panel when the player
//! clicks back into the game.
//!
//! Two sources report presses, and either is enough:
//!
//! - **XWayland.** A game run as an X11 client (Wine and Proton's default) is an XWayland
//!   window, and XWayland hears every press made in one of its windows. XInput 2 raw button
//!   events on the root window report those presses to any X11 client as they happen, and
//!   leave them to the window that was clicked. Sextant's own overlays are Wayland surfaces,
//!   never XWayland windows, so a press reported this way was not made on one of them. The
//!   connection is made again after XWayland restarts, with backoff.
//! - **The input devices.** A game run as a native Wayland client (Wine's Wayland driver,
//!   `PROTON_ENABLE_WAYLAND=1`) gets its clicks from the compositor alone, and Wayland tells
//!   no other client of them. The mice under `/dev/input` are read instead, without grabbing
//!   them, which needs the `input` group. They report every press wherever it lands, Sextant's
//!   own overlays included: the caller tells those apart (the overlays know when the pointer
//!   is over them).
//!
//! A press seen by both sources is reported twice.
//!
//! Only the left, right and middle buttons count. The thumb buttons and the wheel are left
//! out: they are bound as hotkeys, and scrolling is not clicking away.
//!
//! ```no_run
//! use sextant_platform::clicks::ClickWatcher;
//!
//! let watcher = ClickWatcher::spawn(|button| println!("{button:?} pressed in the game"))?;
//! watcher.set_armed(true);
//! # Ok::<(), sextant_platform::Error>(())
//! ```

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::xinput::{self, ConnectionExt as _};

use crate::error::{Error, Result};
use crate::hotkeys::HotkeyListener;
use crate::keys::MouseButton;
use crate::wake::{self, WakerRead, WakerWrite};
use crate::x11::{self, X};

/// `XIAllMasterDevices`: presses of every pointer, reported once each.
const ALL_MASTER_DEVICES: u16 = 1;

/// Reports presses of the left, right and middle buttons made in the game while armed.
pub struct ClickWatcher {
    armed: Arc<AtomicBool>,
    xwayland: Option<XWayland>,
    devices: Option<HotkeyListener>,
}

/// Where a [`ClickWatcher`] hears presses from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClickSource {
    /// XInput 2 raw events: presses in XWayland windows only.
    XWayland,
    /// The mice under `/dev/input`: every press, wherever it lands.
    InputDevices,
}

/// The XWayland source's thread.
struct XWayland {
    stop: WakerWrite,
    thread: Option<JoinHandle<()>>,
}

impl ClickWatcher {
    /// Starts reporting presses to `on_click` once armed, from XWayland and from the input
    /// devices, on threads of their own. Fails only when neither source can be had; then the
    /// error names both reasons.
    pub fn spawn(on_click: impl FnMut(MouseButton) + Send + 'static) -> Result<ClickWatcher> {
        let armed = Arc::new(AtomicBool::new(false));
        let on_click = Arc::new(Mutex::new(on_click));
        let mut missing = Vec::new();
        let xwayland = {
            let on_click = Arc::clone(&on_click);
            match XWayland::spawn(Arc::clone(&armed), move |button| {
                if let Ok(mut f) = on_click.lock() {
                    f(button);
                }
            }) {
                Ok(source) => Some(source),
                Err(e) => {
                    missing.push((ClickSource::XWayland, e.to_string()));
                    None
                }
            }
        };
        let devices = {
            let armed = Arc::clone(&armed);
            let on_click = Arc::clone(&on_click);
            let hook = Box::new(move |code: u16| {
                if armed.load(Ordering::Relaxed)
                    && let Some(button) = evdev_button(code)
                    && let Ok(mut f) = on_click.lock()
                {
                    f(button);
                }
            });
            match HotkeyListener::spawn_button_observer(hook) {
                Ok(listener) => Some(listener),
                Err(e) => {
                    missing.push((ClickSource::InputDevices, e.to_string()));
                    None
                }
            }
        };
        if xwayland.is_none() && devices.is_none() {
            let reasons: Vec<String> = missing.iter().map(|(source, why)| format!("{source:?}: {why}")).collect();
            return Err(Error::unsupported("seeing clicks", reasons.join("; ")));
        }
        Ok(ClickWatcher { armed, xwayland, devices })
    }

    /// Reports presses from now on (`true`), or stops reporting them.
    pub fn set_armed(&self, on: bool) {
        self.armed.store(on, Ordering::Relaxed);
    }

    /// The sources presses are heard from.
    pub fn sources(&self) -> Vec<ClickSource> {
        let mut sources = Vec::new();
        if self.xwayland.is_some() {
            sources.push(ClickSource::XWayland);
        }
        if self.devices.is_some() {
            sources.push(ClickSource::InputDevices);
        }
        sources
    }
}

impl XWayland {
    /// Connects to XWayland and reports presses to `on_click` while `armed`. Fails when no X11
    /// display is reachable or it lacks XInput 2.
    fn spawn(armed: Arc<AtomicBool>, on_click: impl FnMut(MouseButton) + Send + 'static) -> Result<XWayland> {
        // The first connection is made here, so that a desktop without XWayland is told at once.
        let x = connect()?;
        let (wake, stop) = wake::waker()?;
        let thread = std::thread::Builder::new()
            .name("sextant-clicks".into())
            .spawn(move || run(x, &armed, &wake, on_click))
            .map_err(|e| Error::Ipc(format!("cannot start the click watcher: {e}")))?;
        Ok(XWayland { stop, thread: Some(thread) })
    }
}

impl Drop for XWayland {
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

/// The button an evdev key code stands for, of those that count.
fn evdev_button(code: u16) -> Option<MouseButton> {
    const BTN_LEFT: u16 = 0x110;
    const BTN_RIGHT: u16 = 0x111;
    const BTN_MIDDLE: u16 = 0x112;
    match code {
        BTN_LEFT => Some(MouseButton::Left),
        BTN_MIDDLE => Some(MouseButton::Middle),
        BTN_RIGHT => Some(MouseButton::Right),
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

    #[test]
    fn only_the_three_main_evdev_buttons_count() {
        assert_eq!(evdev_button(0x110), Some(MouseButton::Left));
        assert_eq!(evdev_button(0x111), Some(MouseButton::Right));
        assert_eq!(evdev_button(0x112), Some(MouseButton::Middle));
        // BTN_SIDE and BTN_EXTRA (bound as hotkeys), BTN_TOUCH (a touchpad), and a key.
        for other in [0x113, 0x114, 0x14a, 30] {
            assert_eq!(evdev_button(other), None, "{other:#x}");
        }
    }
}
