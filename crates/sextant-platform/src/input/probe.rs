//! Knowing which modifier keys the user is physically holding.
//!
//! A hotkey such as Alt+D is still half held when Sextant reacts to it. The
//! Wayland virtual keyboard can override the seat's modifier state; a kernel
//! (uinput) or libei keyboard cannot, because the compositor merges modifier
//! state across devices. Those backends therefore *wait* until the user has
//! let go, and for that they need to see the physical state.

use std::time::{Duration, Instant};

use crate::error::{Error, Result};
#[cfg(target_os = "linux")]
use crate::hotkeys::HotkeyListener;
use crate::hotkeys::input_access;
use crate::keys::Modifiers;
#[cfg(target_os = "linux")]
use crate::x11::ModifierQuery;

/// How long senders wait for the user to release a hotkey's modifiers.
pub const DEFAULT_RELEASE_TIMEOUT: Duration = Duration::from_millis(750);

/// A source of the physical modifier state.
pub trait ModifierProbe: Send {
    /// Short name for status lines (`evdev`, `XWayland`).
    fn name(&self) -> &'static str;

    /// The modifiers held right now.
    fn held(&mut self) -> Result<Modifiers>;
}

/// Reads modifier state from the evdev devices (needs read access to
/// `/dev/input/event*`; see [`input_access`]).
#[cfg(target_os = "linux")]
pub struct EvdevProbe {
    listener: HotkeyListener,
}

#[cfg(target_os = "linux")]
impl std::fmt::Debug for EvdevProbe {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EvdevProbe").finish_non_exhaustive()
    }
}

#[cfg(target_os = "linux")]
impl EvdevProbe {
    /// Opens the input devices for observation.
    pub fn connect() -> Result<EvdevProbe> {
        let access = input_access();
        if let Some(remedy) = access.remedy() {
            return Err(Error::denied("/dev/input/event*", remedy));
        }
        let listener = HotkeyListener::spawn_observer()?;
        if listener.open_devices() == 0 {
            return Err(Error::unsupported(
                "evdev modifier state",
                "no keyboard device could be opened",
            ));
        }
        Ok(EvdevProbe { listener })
    }
}

#[cfg(target_os = "linux")]
impl ModifierProbe for EvdevProbe {
    fn name(&self) -> &'static str {
        "evdev"
    }

    fn held(&mut self) -> Result<Modifiers> {
        if self.listener.open_devices() == 0 {
            return Err(Error::Disconnected(
                "no keyboard device is open any more".into(),
            ));
        }
        Ok(self.listener.held_modifiers())
    }
}

/// Reads modifier state from the XWayland server.
///
/// XWayland learns the modifier state from the compositor only while an X11
/// window has keyboard focus. The game is such a window and is focused when
/// keys are about to be sent to it, so the answer is right when it matters;
/// while a native Wayland window is focused it is stale.
#[cfg(target_os = "linux")]
pub struct X11Probe {
    query: ModifierQuery,
}

#[cfg(target_os = "linux")]
impl std::fmt::Debug for X11Probe {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("X11Probe").finish_non_exhaustive()
    }
}

#[cfg(target_os = "linux")]
impl X11Probe {
    /// Connects to the X11 display named by `DISPLAY`.
    pub fn connect() -> Result<X11Probe> {
        Ok(X11Probe {
            query: ModifierQuery::connect()?,
        })
    }
}

#[cfg(target_os = "linux")]
impl ModifierProbe for X11Probe {
    fn name(&self) -> &'static str {
        "XWayland"
    }

    fn held(&mut self) -> Result<Modifiers> {
        self.query.held()
    }
}

/// Reads the physical modifier state on Windows with `GetAsyncKeyState`
/// (the left and right key of each modifier).
///
/// `GetAsyncKeyState` reports the key state of the input desktop, physical
/// and synthesized alike. Senders release their own synthetic presses
/// before they ask, so what remains down is what the user holds.
#[cfg(windows)]
#[derive(Debug, Default)]
pub struct AsyncKeyStateProbe;

#[cfg(windows)]
impl ModifierProbe for AsyncKeyStateProbe {
    fn name(&self) -> &'static str {
        "GetAsyncKeyState"
    }

    fn held(&mut self) -> Result<Modifiers> {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
        let mut held = Modifiers::NONE;
        for modifier in Modifiers::EACH {
            for vk in crate::vk::modifier_vks(modifier) {
                // SAFETY: plain call; the most significant bit means "down".
                if unsafe { GetAsyncKeyState(i32::from(vk)) } < 0 {
                    held |= modifier;
                }
            }
        }
        Ok(held)
    }
}

/// The physical modifier state on Windows: [`AsyncKeyStateProbe`], which is
/// always available.
#[cfg(windows)]
pub fn modifier_probe() -> Result<Box<dyn ModifierProbe>> {
    Ok(Box::new(AsyncKeyStateProbe))
}

/// The best available probe: evdev when the devices are readable, else the
/// XWayland server. The error names both reasons.
#[cfg(target_os = "linux")]
pub fn modifier_probe() -> Result<Box<dyn ModifierProbe>> {
    let evdev = match EvdevProbe::connect() {
        Ok(probe) => return Ok(Box::new(probe)),
        Err(err) => err,
    };
    match X11Probe::connect() {
        Ok(probe) => Ok(Box::new(probe)),
        Err(x11) => Err(Error::unsupported(
            "physical modifier state",
            format!("evdev: {evdev}; XWayland: {x11}"),
        )),
    }
}

/// Blocks until none of `mods` is physically held, at most `timeout`.
///
/// Without a probe this is an error rather than a guess: sending `ctrl+c`
/// while Alt may still be down makes the game see Ctrl+Alt+C.
pub(crate) fn wait_released(
    probe: Option<&mut Box<dyn ModifierProbe>>,
    mods: Modifiers,
    timeout: Duration,
) -> Result<()> {
    if mods.is_empty() {
        return Ok(());
    }
    let Some(probe) = probe else {
        #[cfg(target_os = "linux")]
        let hint = format!(
            "this input backend cannot release {mods:?} while you hold it and cannot see when you let \
             go; allow reading /dev/input ({}) or use hotkeys without modifiers",
            input_access()
                .remedy()
                .unwrap_or("see Settings → Hotkeys for the permission state")
        );
        #[cfg(windows)]
        let hint = {
            let _ = input_access;
            format!(
                "the sender was left without a source of the physical modifier state, so it cannot see \
                 when you let go of {mods:?}; give it one again (input::modifier_probe)"
            )
        };
        return Err(Error::unsupported("physical modifier state", hint));
    };
    let deadline = Instant::now() + timeout;
    loop {
        let held = probe.held()?;
        let still = held.without(Modifiers::ALL.without(mods));
        if still.is_empty() {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(Error::Timeout(format!(
                "{still:?} was still held {} ms after the hotkey; release the hotkey's modifier keys sooner \
                 (nothing was sent to the game)",
                timeout.as_millis()
            )));
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A probe that reports `held` until `release_at`.
    pub(crate) struct FakeProbe {
        pub(crate) held: Modifiers,
        pub(crate) release_at: Option<Instant>,
        pub(crate) calls: usize,
    }

    impl ModifierProbe for FakeProbe {
        fn name(&self) -> &'static str {
            "fake"
        }
        fn held(&mut self) -> Result<Modifiers> {
            self.calls += 1;
            if self.release_at.is_some_and(|at| Instant::now() >= at) {
                self.held = Modifiers::NONE;
            }
            Ok(self.held)
        }
    }

    fn probe(held: Modifiers, release_in: Option<Duration>) -> Box<dyn ModifierProbe> {
        Box::new(FakeProbe {
            held,
            release_at: release_in.map(|d| Instant::now() + d),
            calls: 0,
        })
    }

    #[test]
    fn waits_until_the_modifier_is_released() {
        let mut p = probe(Modifiers::ALT, Some(Duration::from_millis(40)));
        let started = Instant::now();
        wait_released(Some(&mut p), Modifiers::ALT, Duration::from_secs(2)).unwrap();
        let waited = started.elapsed();
        assert!(waited >= Duration::from_millis(40) && waited < Duration::from_secs(1));
    }

    #[test]
    fn gives_up_after_the_timeout_and_says_what_is_held() {
        let mut p = probe(Modifiers::ALT | Modifiers::SHIFT, None);
        let err = wait_released(
            Some(&mut p),
            Modifiers::ALT | Modifiers::CTRL,
            Duration::from_millis(30),
        )
        .unwrap_err();
        let Error::Timeout(text) = err else {
            panic!("expected a timeout, got {err:?}")
        };
        // Only the modifiers that were asked about are named.
        assert!(text.contains("alt") || text.contains("Alt") || text.contains("ALT"), "{text}");
        assert!(!text.to_lowercase().contains("shift"), "{text}");
    }

    #[test]
    fn modifiers_that_are_not_awaited_do_not_block() {
        let mut p = probe(Modifiers::SHIFT, None);
        wait_released(Some(&mut p), Modifiers::ALT, Duration::from_millis(30)).unwrap();
        // Nothing to wait for: the probe is not even needed.
        wait_released(None, Modifiers::NONE, Duration::ZERO).unwrap();
    }

    #[test]
    fn no_probe_is_an_error_not_a_guess() {
        let err = wait_released(None, Modifiers::ALT, Duration::from_millis(10)).unwrap_err();
        assert!(matches!(err, Error::Unsupported { .. }), "{err:?}");
    }
}
