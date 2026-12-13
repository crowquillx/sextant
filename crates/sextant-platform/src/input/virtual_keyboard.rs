//! `zwp_virtual_keyboard_v1` backend.

use std::os::fd::AsFd;
use std::time::{Duration, Instant};

use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_registry, wl_seat};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle, delegate_noop};
use wayland_protocols_misc::zwp_virtual_keyboard_v1::client::{
    zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1,
    zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1,
};

use crate::error::{Error, Result};
use crate::input::{InputBackend, KeySender, KeymapSource, Timing, best_layout};
use crate::keys::{Chord, Modifiers};
use crate::layout::{KeyPosition, Layout};
use crate::wl;

const PRESSED: u32 = 1;
const RELEASED: u32 = 0;
const KEYMAP_FORMAT_XKB_V1: u32 = 1;
/// See [`VirtualKeyboard::connect`].
const NEW_SEAT_KEYBOARD_SETTLE: Duration = Duration::from_millis(250);

struct State;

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

delegate_noop!(State: ignore wl_seat::WlSeat);
delegate_noop!(State: ignore ZwpVirtualKeyboardManagerV1);
delegate_noop!(State: ignore ZwpVirtualKeyboardV1);

/// A virtual keyboard registered with the compositor.
///
/// The keyboard carries the seat's own keymap when the compositor shares it
/// (so key codes mean the same as on the user's physical keyboard and X11
/// games see no layout change), else a generated US keymap. Text containing
/// characters that layout cannot produce is typed through a temporary
/// keymap, after which the base keymap is restored.
///
/// A virtual keyboard has its own modifier state: on wlroots compositors and
/// Umbriel, key events from it are delivered with *its* modifiers, not with
/// those physically held ("Shortcuts sent through a virtual keyboard use only
/// that keyboard's modifiers"). Umbriel additionally never lets a virtual
/// keyboard approve its permission prompts.
pub struct VirtualKeyboard {
    conn: Connection,
    queue: EventQueue<State>,
    keyboard: ZwpVirtualKeyboardV1,
    base: Layout,
    source: KeymapSource,
    held: Modifiers,
    started: Instant,
    timing: Timing,
}

impl std::fmt::Debug for VirtualKeyboard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VirtualKeyboard")
            .field("source", &self.source)
            .field("held", &self.held)
            .finish()
    }
}

impl VirtualKeyboard {
    /// Connects using the seat's keymap when available, else a US keymap.
    pub fn connect() -> Result<VirtualKeyboard> {
        let chosen = best_layout()?;
        let keyboard = Self::connect_with_layout(chosen.layout, chosen.source)?;
        if !chosen.seat_has_keyboard {
            // Our keyboard just gave the seat its keyboard capability (a
            // headless or keyboard-less session). Clients only bind
            // `wl_keyboard` in response, and keys sent before they have done
            // so are lost, so give them a moment.
            std::thread::sleep(NEW_SEAT_KEYBOARD_SETTLE);
        }
        Ok(keyboard)
    }

    /// Connects with an explicit layout.
    pub fn connect_with_layout(layout: Layout, source: KeymapSource) -> Result<VirtualKeyboard> {
        let conn = wl::connect()?;
        let (globals, queue) = registry_queue_init::<State>(&conn).map_err(Error::wl)?;
        let qh = queue.handle();
        let manager: ZwpVirtualKeyboardManagerV1 = globals.bind(&qh, 1..=1, ()).map_err(|_| {
            Error::unsupported(
                "zwp_virtual_keyboard_manager_v1",
                "the compositor does not offer the virtual keyboard protocol (GNOME and KDE do not); \
                 use the uinput backend",
            )
        })?;
        let seat: wl_seat::WlSeat = globals
            .bind(&qh, 1..=1, ())
            .map_err(|_| Error::unsupported("wl_seat", "the compositor has no seat"))?;
        let keyboard = manager.create_virtual_keyboard(&seat, &qh, ());
        let mut vk = VirtualKeyboard {
            conn,
            queue,
            keyboard,
            base: layout,
            source,
            held: Modifiers::NONE,
            started: Instant::now(),
            timing: Timing::default(),
        };
        let text = vk.base.keymap_text().to_string();
        vk.upload_keymap(&text)?;
        // Surfaces `unauthorized` protocol errors now rather than on first use.
        vk.sync()?;
        Ok(vk)
    }

    /// Where the base keymap came from.
    pub fn keymap_source(&self) -> KeymapSource {
        self.source
    }

    /// The layout used to translate chords into key codes.
    pub fn layout(&self) -> &Layout {
        &self.base
    }

    /// Round-trips to the compositor, so that everything sent so far has been
    /// processed (and any protocol error is reported).
    pub fn sync(&mut self) -> Result<()> {
        self.queue
            .roundtrip(&mut State)
            .map(|_| ())
            .map_err(Error::wl)
    }

    fn upload_keymap(&mut self, text: &str) -> Result<()> {
        let (fd, size) = wl::memfd_with(text)?;
        self.keyboard.keymap(KEYMAP_FORMAT_XKB_V1, fd.as_fd(), size);
        // The fd must stay open until the request has left our buffer.
        self.flush()
    }

    fn flush(&mut self) -> Result<()> {
        // Also drains incoming events so the socket never backs up.
        wl::pump(
            &self.conn,
            &mut self.queue,
            &mut State,
            &[],
            Some(Duration::ZERO),
        )
        .map(|_| ())
    }

    fn time(&self) -> u32 {
        self.started.elapsed().as_millis() as u32
    }

    fn key(&self, keycode: u32, state: u32) {
        self.keyboard
            .key(self.time(), keycode.saturating_sub(8), state);
    }

    fn modifiers(&self, layout: &Layout, extra: u32, group: u32) {
        self.keyboard
            .modifiers(layout.masks().mask(self.held) | extra, 0, 0, group);
    }

    fn position(&self, chord: &Chord) -> Result<KeyPosition> {
        self.base
            .find_key_or_us_position(chord.key)
            .ok_or_else(|| Error::Unmappable(format!("`{chord}`")))
    }

    fn type_with(&mut self, layout: &Layout, text: &str) -> Result<()> {
        for c in text.chars() {
            let pos = layout
                .find_char(c)
                .ok_or_else(|| Error::Unmappable(format!("{c:?}")))?;
            self.modifiers(layout, pos.level_mods, pos.group);
            self.key(pos.keycode, PRESSED);
            self.flush()?;
            std::thread::sleep(self.timing.hold);
            self.key(pos.keycode, RELEASED);
            self.flush()?;
            std::thread::sleep(self.timing.gap);
        }
        self.modifiers(layout, 0, 0);
        self.flush()
    }
}

impl KeySender for VirtualKeyboard {
    fn backend(&self) -> InputBackend {
        InputBackend::VirtualKeyboard
    }

    fn timing(&self) -> Timing {
        self.timing
    }

    fn set_timing(&mut self, timing: Timing) {
        self.timing = timing;
    }

    fn press(&mut self, chord: &Chord) -> Result<()> {
        let pos = self.position(chord)?;
        for modifier in chord.mods.without(self.held).iter() {
            if let Some(keycode) = self.base.modifier_keycodes(modifier).first() {
                self.key(*keycode, PRESSED);
            }
            self.held |= modifier;
            self.modifiers(&self.base, 0, 0);
            self.flush()?;
            std::thread::sleep(self.timing.gap);
        }
        self.modifiers(&self.base, pos.level_mods, pos.group);
        self.key(pos.keycode, PRESSED);
        self.flush()
    }

    fn release(&mut self, chord: &Chord) -> Result<()> {
        let pos = self.position(chord)?;
        self.key(pos.keycode, RELEASED);
        for modifier in chord.mods.iter() {
            if !self.held.contains(modifier) {
                continue;
            }
            if let Some(keycode) = self.base.modifier_keycodes(modifier).first() {
                self.key(*keycode, RELEASED);
            }
            self.held = self.held.without(modifier);
        }
        self.modifiers(&self.base, 0, 0);
        self.sync()
    }

    fn type_text(&mut self, text: &str) -> Result<()> {
        // A Windows line end is one Enter, as SendInput types it.
        let text = &text.replace('\r', "");
        if text.chars().all(|c| self.base.find_char(c).is_some()) {
            let layout = self.base.clone();
            self.type_with(&layout, text)?;
            return self.sync();
        }
        // A throw-away keymap gives each character a key code from 9 up; X11 clients (the game
        // under Proton) cannot take codes past 255, so text with more different characters
        // than that is typed in parts, each with a keymap of its own.
        const CHARS_PER_KEYMAP: usize = 240;
        let mut parts: Vec<(Vec<char>, String)> = Vec::new();
        for c in text.chars() {
            let fits = parts.last().is_some_and(|(chars, _)| chars.contains(&c) || chars.len() < CHARS_PER_KEYMAP);
            if !fits {
                parts.push((Vec::new(), String::new()));
            }
            let (chars, part) = parts.last_mut().expect("a part was pushed");
            if !chars.contains(&c) {
                chars.push(c);
            }
            part.push(c);
        }
        let mut typed = Ok(());
        for (mut chars, part) in parts {
            chars.sort_unstable();
            typed = Layout::for_text(&chars).and_then(|temporary| {
                self.upload_keymap(temporary.keymap_text())?;
                self.type_with(&temporary, &part)
            });
            if typed.is_err() {
                break;
            }
        }
        let base_text = self.base.keymap_text().to_string();
        self.upload_keymap(&base_text)?;
        self.modifiers(&self.base, 0, 0);
        typed?;
        self.sync()
    }

    fn release_modifiers(&mut self, mods: Modifiers) -> Result<()> {
        for modifier in mods.iter() {
            for keycode in self.base.modifier_keycodes(modifier) {
                self.key(keycode, RELEASED);
            }
            self.held = self.held.without(modifier);
        }
        self.modifiers(&self.base, 0, 0);
        self.sync()
    }

    fn can_release_foreign_modifiers(&self) -> bool {
        true
    }
}

impl Drop for VirtualKeyboard {
    fn drop(&mut self) {
        // Never leave modifiers latched in the focused client.
        if !self.held.is_empty() {
            let held = self.held;
            let _ = self.release_modifiers(held);
        }
        self.keyboard.destroy();
        let _ = self.conn.flush();
    }
}
