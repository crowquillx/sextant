//! End-to-end tests against a headless labwc (wlroots) compositor.
//!
//! Run with:
//!
//! ```text
//! cargo test -p sextant-platform --test labwc -- --ignored
//! ```
//!
//! `labwc_suite` starts labwc with a headless backend in a private
//! `XDG_RUNTIME_DIR`, then re-executes this test binary inside that session
//! to run the `inner_*` tests one after another. Run directly (outside the
//! suite) the `inner_*` tests do nothing.
//!
//! Needs `labwc`, `foot`, `wl-copy`/`wl-paste`; the XWayland test also needs
//! `Xwayland`, `xev` and `xclip` and is skipped without them.

#![cfg(target_os = "linux")]

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use sextant_platform::Chord;
use sextant_platform::clipboard::{BorrowedClipboard, Clipboard, ClipboardContent, ClipboardData, ClipboardProtocol};
use sextant_platform::env::Capabilities;
use sextant_platform::input::{KeySender, ModifierProbe, ResilientSender, VirtualKeyboard, X11Probe};
use sextant_platform::windows::{
    FocusBackend, FocusEvent, FocusTracker, FocusWatcher, WindowInfo,
};

const INNER: &str = "SEXTANT_LABWC_INNER";

fn installed(program: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|paths| std::env::split_paths(&paths).any(|dir| dir.join(program).is_file()))
}

struct Labwc {
    child: Child,
    runtime: tempfile::TempDir,
    wayland_display: String,
    x_display: String,
}

impl Labwc {
    fn start() -> Labwc {
        let runtime = tempfile::Builder::new()
            .prefix("sextant-labwc-")
            .tempdir()
            .unwrap();
        let config = runtime.path().join("config");
        std::fs::create_dir(&config).unwrap();
        let ready = runtime.path().join("ready");
        let startup = format!(
            "sh -c 'echo \"$WAYLAND_DISPLAY $DISPLAY\" > {}'",
            ready.display()
        );
        let child = Command::new("labwc")
            .arg("-C")
            .arg(&config)
            .arg("-s")
            .arg(startup)
            .env("XDG_RUNTIME_DIR", runtime.path())
            .env("WLR_BACKENDS", "headless")
            .env("WLR_LIBINPUT_NO_DEVICES", "1")
            .env("WLR_RENDERER", "pixman")
            .env_remove("WAYLAND_DISPLAY")
            .env_remove("DISPLAY")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("labwc starts");
        let mut labwc = Labwc {
            child,
            runtime,
            wayland_display: String::new(),
            x_display: String::new(),
        };
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Ok(text) = std::fs::read_to_string(&ready)
                && text.ends_with('\n')
            {
                let mut parts = text.split_whitespace();
                labwc.wayland_display = parts.next().unwrap_or_default().to_string();
                labwc.x_display = parts.next().unwrap_or_default().to_string();
                break;
            }
            assert!(Instant::now() < deadline, "labwc did not become ready");
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(
            !labwc.wayland_display.is_empty(),
            "labwc reported no WAYLAND_DISPLAY"
        );
        labwc
    }
}

impl Drop for Labwc {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
#[ignore = "needs labwc; run with --ignored"]
fn labwc_suite() {
    if std::env::var_os(INNER).is_some() {
        return;
    }
    for program in ["labwc", "foot", "wl-copy", "wl-paste"] {
        assert!(
            installed(program),
            "`{program}` is required for the labwc suite"
        );
    }
    let labwc = Labwc::start();
    let status = Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--test-threads=1", "--nocapture", "inner_"])
        .env(INNER, "1")
        .env("XDG_RUNTIME_DIR", labwc.runtime.path())
        .env("WAYLAND_DISPLAY", &labwc.wayland_display)
        .env("DISPLAY", &labwc.x_display)
        .env("XDG_CURRENT_DESKTOP", "labwc:wlroots")
        .env_remove("UMBRIEL_SOCKET")
        .env_remove("HYPRLAND_INSTANCE_SIGNATURE")
        .env_remove("NIRI_SOCKET")
        .env_remove("SWAYSOCK")
        .env_remove("I3SOCK")
        .status()
        .unwrap();
    assert!(status.success(), "inner labwc tests failed");
}

/// Kills a helper process when the test ends, pass or fail, so that a
/// failing test cannot leave a focused window behind for the next one.
struct Helper(Child);

impl Drop for Helper {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// True when running inside the session `labwc_suite` created.
fn inside() -> bool {
    std::env::var_os(INNER).is_some()
}

fn scratch(name: &str) -> PathBuf {
    Path::new(&std::env::var_os("XDG_RUNTIME_DIR").unwrap()).join(name)
}

/// Waits for a focus event satisfying `wanted`.
fn wait_focus(
    watcher: &FocusWatcher,
    what: &str,
    wanted: impl Fn(Option<&WindowInfo>) -> bool,
) -> Option<WindowInfo> {
    let deadline = Instant::now() + Duration::from_secs(10);
    if wanted(watcher.current().as_ref()) {
        return watcher.current();
    }
    loop {
        let left = deadline
            .checked_duration_since(Instant::now())
            .unwrap_or_else(|| panic!("no focus event: {what}"));
        match watcher.recv_timeout(left).unwrap() {
            Some(FocusEvent::Changed(window)) if wanted(window.as_ref()) => return window,
            Some(FocusEvent::Lost(reason)) => panic!("focus watcher lost: {reason}"),
            Some(_) => {}
            None => panic!("no focus event: {what}"),
        }
    }
}

fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn output_of(program: &str, args: &[&str]) -> String {
    let output = Command::new(program).args(args).output().unwrap();
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
#[ignore = "runs inside labwc_suite"]
fn inner_capabilities() {
    if !inside() {
        return;
    }
    let capabilities = Capabilities::detect();
    let globals = capabilities.facts.globals.clone().expect("wayland globals");
    assert!(globals.layer_shell && globals.virtual_keyboard && globals.foreign_toplevel);
    assert!(globals.data_control_ext || globals.data_control_wlr);
    assert_eq!(
        capabilities.facts.compositor,
        sextant_platform::Compositor::Labwc
    );
    for name in ["overlay surfaces", "synthetic input", "clipboard"] {
        assert_eq!(
            capabilities.get(name).unwrap().status,
            sextant_platform::env::Status::Ok,
            "{name}"
        );
    }
    print!("{}", capabilities.report());
}

#[test]
#[ignore = "runs inside labwc_suite"]
fn inner_virtual_keyboard_types_into_focused_window() {
    if !inside() {
        return;
    }
    let watcher = FocusWatcher::spawn().unwrap();
    assert_eq!(watcher.backend(), FocusBackend::WlrForeignToplevel);

    let typed = scratch("typed.txt");
    let script = format!("stty -echo; cat > {}", typed.display());
    let mut foot = Helper(
        Command::new("foot")
            .args([
                "-a",
                "sextant-test-foot",
                "-T",
                "sextant typing test",
                "sh",
                "-c",
                &script,
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let window = wait_focus(&watcher, "foot focused", |w| {
        w.is_some_and(|w| w.app_id == "sextant-test-foot")
    })
    .unwrap();
    assert_eq!(window.title, "sextant typing test");
    assert_eq!(window.output.as_deref(), Some("HEADLESS-1"));
    assert!(!window.fullscreen);
    wait_for("cat to start", || typed.exists());

    // Fullscreen state is tracked; a fullscreen window's geometry is its output's box.
    if installed("wlrctl") {
        let status = Command::new("wlrctl")
            .args(["toplevel", "fullscreen", "app_id:sextant-test-foot"])
            .status();
        assert!(status.unwrap().success());
        let window = wait_focus(&watcher, "foot fullscreen", |w| {
            w.is_some_and(|w| w.fullscreen)
        })
        .unwrap();
        assert!(
            window.geometry.is_some_and(|g| g.width > 0 && g.height > 0),
            "{window:?}"
        );
        assert_eq!(window.geometry, window.output_geometry);
        assert_eq!(
            window.geometry_on_output().map(|g| (g.x, g.y)),
            Some((0, 0))
        );
    }

    let mut keyboard = VirtualKeyboard::connect().unwrap();
    keyboard
        .type_text("Hello, World! /hideout 123 #%{}|~\n")
        .unwrap();
    // Characters a US layout lacks go through a temporary keymap.
    keyboard.type_text("héllo ✓ Ж\n").unwrap();
    for chord in ["a", "shift+b", "ctrl+shift+left", "enter"] {
        keyboard.tap(&chord.parse::<Chord>().unwrap()).unwrap();
    }
    // Ctrl+D on an empty line: end of input, cat and foot exit.
    keyboard.tap(&"ctrl+d".parse::<Chord>().unwrap()).unwrap();
    let status = foot.0.wait().unwrap();
    assert!(status.success());
    let text = std::fs::read_to_string(&typed).unwrap();
    assert_eq!(
        text,
        "Hello, World! /hideout 123 #%{}|~\nhéllo ✓ Ж\naB\u{1b}[1;6D\n"
    );

    wait_focus(&watcher, "focus gone after foot exits", |w| w.is_none());
}

#[test]
#[ignore = "runs inside labwc_suite"]
fn inner_clipboard_round_trip() {
    if !inside() {
        return;
    }
    let clipboard = Clipboard::connect().unwrap();

    clipboard.set_text("from sextant").unwrap();
    assert_eq!(
        clipboard.get_text().unwrap().as_deref(),
        Some("from sextant")
    );
    assert_eq!(output_of("wl-paste", &["-n"]), "from sextant");

    // Another client takes the clipboard: the change is observed, not polled.
    let mark = clipboard.mark();
    assert!(
        Command::new("wl-copy")
            .arg("Rarity: Rare\nfrom wl-copy")
            .status()
            .unwrap()
            .success()
    );
    let seen = clipboard.wait_for_change_since(mark, Duration::from_secs(5), |text| {
        text.starts_with("Rarity:")
    });
    assert_eq!(seen.as_deref(), Some("Rarity: Rare\nfrom wl-copy"));

    // The same text copied again still counts as a change; a rejecting predicate does not.
    let mark = clipboard.mark();
    assert!(
        Command::new("wl-copy")
            .arg("Rarity: Rare\nfrom wl-copy")
            .status()
            .unwrap()
            .success()
    );
    assert!(
        clipboard
            .wait_for_change_since(mark, Duration::from_secs(5), |_| true)
            .is_some()
    );
    assert_eq!(
        clipboard.wait_for_change(Duration::from_millis(100), |_| true),
        None
    );

    // with_restored puts the user's clipboard back.
    let inside = clipboard.with_restored(|cb| {
        cb.set_text("temporary").unwrap();
        output_of("wl-paste", &["-n"])
    });
    assert_eq!(inside, "temporary");
    assert_eq!(output_of("wl-paste", &["-n"]), "Rarity: Rare\nfrom wl-copy");

    // The older wlr protocol behaves the same when the compositor still has it.
    match Clipboard::connect_with(Some(ClipboardProtocol::Wlr)) {
        Ok(legacy) => {
            assert_eq!(legacy.protocol(), Some(ClipboardProtocol::Wlr));
            assert_eq!(
                legacy.get_text().unwrap().as_deref(),
                Some("Rarity: Rare\nfrom wl-copy")
            );
            let mark = clipboard.mark();
            legacy.set_text("via wlr").unwrap();
            assert_eq!(output_of("wl-paste", &["-n"]), "via wlr");
            // The ext-protocol handle sees the other handle's selection too.
            assert_eq!(
                clipboard
                    .wait_for_change_since(mark, Duration::from_secs(5), |_| true)
                    .as_deref(),
                Some("via wlr")
            );
        }
        Err(err) => eprintln!("wlr-data-control not offered, skipping: {err}"),
    }

    clipboard.clear().unwrap();
    assert_eq!(clipboard.content().unwrap(), ClipboardContent::Empty);
    let restored_empty = clipboard.with_restored(|cb| cb.set_text("x").is_ok());
    assert!(restored_empty);
    assert_eq!(clipboard.content().unwrap(), ClipboardContent::Empty);
}

fn wl_copy(args: &[&str], data: &[u8]) {
    let mut copy = Command::new("wl-copy")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    std::io::Write::write_all(copy.stdin.as_mut().unwrap(), data).unwrap();
    drop(copy.stdin.take());
    assert!(copy.wait().unwrap().success());
}

fn bytes_of(program: &str, args: &[&str]) -> Vec<u8> {
    Command::new(program).args(args).output().unwrap().stdout
}

/// An image, copied files and text too long to read as text come back after a price check.
#[test]
#[ignore = "runs inside labwc_suite"]
fn inner_clipboard_puts_back_more_than_text() {
    if !inside() {
        return;
    }
    let clipboard = Clipboard::connect().unwrap();
    let price_check = |cb: &Clipboard| cb.set_text("Rarity: Rare\nDoom Grip").unwrap();

    // A screenshot.
    let image: Vec<u8> = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".iter().copied().chain((0..300_000u32).map(|n| (n * 7 % 251) as u8)).collect();
    let mark = clipboard.mark();
    wl_copy(&["--type", "image/png"], &image);
    wait_for("the image to be noticed", || clipboard.mark() != mark && clipboard.content().unwrap() == ClipboardContent::NonText);
    clipboard.with_restored(price_check);
    let back = bytes_of("wl-paste", &["--type", "image/png"]);
    assert!(back == image, "an image of {} bytes came back as {} bytes", image.len(), back.len());
    assert!(output_of("wl-paste", &["--list-types"]).lines().any(|t| t == "image/png"));

    // Files copied in a file manager: several formats, text among them.
    let other = Clipboard::connect().unwrap();
    let files = ClipboardData::new([
        ("x-special/gnome-copied-files".to_string(), b"copy\nfile:///tmp/a%20b.png".to_vec()),
        ("text/uri-list".to_string(), b"file:///tmp/a%20b.png\r\n".to_vec()),
        ("text/plain;charset=utf-8".to_string(), b"/tmp/a b.png".to_vec()),
    ]);
    other.restore(&files).unwrap();
    wait_for("the files to be noticed", || clipboard.get_text().unwrap().as_deref() == Some("/tmp/a b.png"));
    clipboard.with_restored(price_check);
    drop(other);
    let types = output_of("wl-paste", &["--list-types"]);
    for (name, bytes) in files.formats() {
        assert!(types.lines().any(|t| t == name), "{name} in {types}");
        assert_eq!(bytes_of("wl-paste", &["--no-newline", "--type", name]), bytes, "{name}");
    }

    // Text longer than is read as text.
    let long: String = (0..220_000).map(|n| format!("line {n:06} of a long log\n")).collect();
    assert!(long.len() > 5 * 1024 * 1024);
    let mark = clipboard.mark();
    wl_copy(&["--type", "text/plain;charset=utf-8"], long.as_bytes());
    wait_for("the long text to be noticed", || clipboard.mark() != mark && clipboard.content().is_ok());
    clipboard.with_restored(price_check);
    assert_eq!(bytes_of("wl-paste", &["--no-newline", "--type", "text/plain;charset=utf-8"]).len(), long.len());

    // Reads of what Sextant put there are seen, as the game's paste would be.
    assert!(clipboard.reports_reads());
    clipboard.set_text("/hideout").unwrap();
    let reads = clipboard.reads();
    assert!(clipboard.wait_for_read_since(reads, Duration::from_millis(100)).is_none());
    assert_eq!(output_of("wl-paste", &["-n"]), "/hideout");
    assert!(clipboard.wait_for_read_since(reads, Duration::from_secs(2)).is_some());
}

/// The slowest owner there can be: it writes what it was asked for only after its selection has
/// been replaced, if at all.
mod slow_owner {
    use std::fs::File;
    use std::io::Write;
    use std::os::fd::OwnedFd;
    use std::sync::mpsc::{Receiver, channel};
    use std::thread::JoinHandle;

    use wayland_client::globals::{GlobalListContents, registry_queue_init};
    use wayland_client::protocol::{wl_registry, wl_seat};
    use wayland_client::{Connection, Dispatch, QueueHandle, delegate_noop, event_created_child};
    use wayland_protocols::ext::data_control::v1::client::{
        ext_data_control_device_v1::{self, ExtDataControlDeviceV1},
        ext_data_control_manager_v1::ExtDataControlManagerV1,
        ext_data_control_offer_v1::ExtDataControlOfferV1,
        ext_data_control_source_v1::{self, ExtDataControlSourceV1},
    };

    #[derive(Clone, Copy, PartialEq)]
    pub enum Then {
        Write,
        /// After more than a second, as a large image can take on a busy computer.
        WriteSlowly,
        Quit,
        KeepSilent,
    }

    #[derive(Default)]
    struct Owner {
        asked: Vec<(String, OwnedFd)>,
        replaced: bool,
    }

    impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Owner {
        fn event(_: &mut Self, _: &wl_registry::WlRegistry, _: wl_registry::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
    }
    delegate_noop!(Owner: ignore wl_seat::WlSeat);
    delegate_noop!(Owner: ignore ExtDataControlManagerV1);
    delegate_noop!(Owner: ignore ExtDataControlOfferV1);
    impl Dispatch<ExtDataControlDeviceV1, ()> for Owner {
        fn event(_: &mut Self, _: &ExtDataControlDeviceV1, _: ext_data_control_device_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
        event_created_child!(Owner, ExtDataControlDeviceV1, [
            ext_data_control_device_v1::EVT_DATA_OFFER_OPCODE => (ExtDataControlOfferV1, ()),
        ]);
    }
    impl Dispatch<ExtDataControlSourceV1, ()> for Owner {
        fn event(owner: &mut Self, _: &ExtDataControlSourceV1, event: ext_data_control_source_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
            match event {
                ext_data_control_source_v1::Event::Send { mime_type, fd } => owner.asked.push((mime_type, fd)),
                ext_data_control_source_v1::Event::Cancelled => owner.replaced = true,
                _ => {}
            }
        }
    }

    /// Takes the selection with `formats`. The thread ends with the names of those it was asked
    /// for before it was replaced.
    pub fn spawn(formats: Vec<(&'static str, Vec<u8>)>, then: Then) -> (JoinHandle<Vec<String>>, Receiver<()>) {
        let (ready, taken) = channel();
        let thread = std::thread::spawn(move || {
            let conn = Connection::connect_to_env().unwrap();
            let (globals, mut queue) = registry_queue_init::<Owner>(&conn).unwrap();
            let qh = queue.handle();
            let seat: wl_seat::WlSeat = globals.bind(&qh, 1..=1, ()).unwrap();
            let manager: ExtDataControlManagerV1 = globals.bind(&qh, 1..=1, ()).unwrap();
            let device = manager.get_data_device(&seat, &qh, ());
            let source = manager.create_data_source(&qh, ());
            formats.iter().for_each(|(name, _)| source.offer(name.to_string()));
            device.set_selection(Some(&source));
            let mut owner = Owner::default();
            queue.roundtrip(&mut owner).unwrap();
            ready.send(()).unwrap();
            while !owner.replaced {
                queue.blocking_dispatch(&mut owner).unwrap();
            }
            let names = owner.asked.iter().map(|(name, _)| name.clone()).collect();
            std::thread::sleep(std::time::Duration::from_millis(match then {
                Then::Write => 200,
                Then::WriteSlowly => 1300,
                Then::Quit => 0,
                Then::KeepSilent => 3000,
            }));
            if matches!(then, Then::Write | Then::WriteSlowly) {
                for (name, fd) in owner.asked {
                    let bytes = &formats.iter().find(|(n, _)| *n == name).unwrap().1;
                    let _ = File::from(fd).write_all(bytes);
                }
            }
            names
        });
        (thread, taken)
    }
}

/// The copy key may be pressed before the clipboard's owner has written anything: the compositor
/// has handed it every request by then, and it can still write once its selection is replaced.
#[test]
#[ignore = "runs inside labwc_suite"]
fn inner_clipboard_does_not_wait_for_a_slow_owner() {
    use slow_owner::Then;
    if !inside() {
        return;
    }
    let image: Vec<u8> = b"\x89PNG".iter().copied().chain((0..3_000_000u32).map(|n| (n * 7 % 251) as u8)).collect();
    let formats = || vec![("image/png", image.clone()), ("image/bmp", b"BM".to_vec()), ("text/html", b"<img>".to_vec())];
    for protocol in [ClipboardProtocol::Ext, ClipboardProtocol::Wlr] {
        let clipboard = match Clipboard::connect_with(Some(protocol)) {
            Ok(clipboard) => clipboard,
            Err(err) => {
                eprintln!("{} not offered, skipping: {err}", protocol.name());
                continue;
            }
        };
        // Another program (the game) replaces the selection, over a connection of its own.
        let price_check = |cb: &Clipboard, asked: Instant| {
            assert!(asked.elapsed() < Duration::from_millis(500), "{}: {:?} until the copy key", protocol.name(), asked.elapsed());
            let mark = cb.mark();
            wl_copy(&["--type", "text/plain;charset=utf-8"], b"Rarity: Rare");
            assert!(cb.wait_for_change_since(mark, Duration::from_secs(5), |t| t == "Rarity: Rare").is_some());
        };
        let own = |then| {
            let mark = clipboard.mark();
            let (owner, taken) = slow_owner::spawn(formats(), then);
            taken.recv().unwrap();
            wait_for("the image to be noticed", || clipboard.mark() != mark && clipboard.content().unwrap() == ClipboardContent::NonText);
            owner
        };

        for then in [Then::Write, Then::WriteSlowly] {
            let owner = own(then);
            let asked = Instant::now();
            clipboard.with_restored(|cb| price_check(cb, asked));
            assert_eq!(owner.join().unwrap(), ["image/png", "image/bmp", "text/html"], "asked for before it was replaced");
            let types = output_of("wl-paste", &["--list-types"]);
            assert_eq!(types.lines().collect::<Vec<_>>(), ["image/png", "image/bmp", "text/html"]);
            for (name, bytes) in formats() {
                assert!(bytes_of("wl-paste", &["--no-newline", "--type", name]) == bytes, "{name}");
            }
        }

        // One that quits, or never writes, has nothing to put back, and holds nothing up either.
        for then in [Then::Quit, Then::KeepSilent] {
            let owner = own(then);
            let asked = Instant::now();
            clipboard.with_restored(|cb| price_check(cb, asked));
            assert!(asked.elapsed() < Duration::from_millis(2900), "{:?}", asked.elapsed());
            assert_eq!(clipboard.get_text().unwrap().as_deref(), Some("Rarity: Rare"));
            owner.join().unwrap();
        }

        // A check's answer is there while the image is still coming; what uses the clipboard
        // next waits for it, and finds the image.
        let owner = own(Then::Write);
        let mut borrowed = BorrowedClipboard::new(clipboard);
        for check in 0..2 {
            let asked = Instant::now();
            borrowed.borrow(|cb| {
                assert!(check == 1 || cb.content().unwrap() == ClipboardContent::NonText);
                price_check(cb, if check == 0 { asked } else { Instant::now() });
                ((), None)
            });
        }
        assert_eq!(borrowed.get().content().unwrap(), ClipboardContent::NonText);
        assert!(bytes_of("wl-paste", &["--type", "image/png"]) == image);
        owner.join().unwrap();

        // It waits no longer than a second for one that has written nothing yet.
        let mark = borrowed.get().mark();
        let (owner, taken) = slow_owner::spawn(formats(), Then::WriteSlowly);
        taken.recv().unwrap();
        wait_for("the image to be noticed", || borrowed.get().mark() != mark && borrowed.get().content().unwrap() == ClipboardContent::NonText);
        let asked = Instant::now();
        borrowed.borrow(|cb| (price_check(cb, asked), None));
        borrowed.get();
        assert!(asked.elapsed() < Duration::from_millis(1250), "{:?}", asked.elapsed());
        let _ = owner.join();
    }
}

#[test]
#[ignore = "runs inside labwc_suite"]
fn inner_xwayland_client_clipboard_and_keys() {
    if !inside() {
        return;
    }
    if !["Xwayland", "xev", "xclip"]
        .iter()
        .all(|program| installed(program))
    {
        eprintln!("skipping: Xwayland, xev and xclip are needed");
        return;
    }
    let watcher = FocusWatcher::spawn().unwrap();
    let log_path = scratch("xev.log");
    let log = std::fs::File::create(&log_path).unwrap();
    // xev stands in for the game: an X11 window that has keyboard focus.
    let xev = Helper(
        Command::new("xev")
            .args(["-name", "Path of Exile"])
            .stdout(log)
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let window = wait_focus(&watcher, "xev focused", |w| {
        w.is_some_and(|w| w.title == "Path of Exile")
    })
    .unwrap();
    assert_eq!(
        window.game(),
        Some(sextant_platform::Game::Poe1),
        "{window:?}"
    );

    let clipboard = Clipboard::connect().unwrap();

    // X11 -> Wayland: what the game does on Ctrl+C. wlroots only bridges an
    // X11 selection while an X11 window is focused, as the game would be.
    let mark = clipboard.mark();
    let mut xclip = Command::new("xclip")
        .args(["-selection", "clipboard", "-i"])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    std::io::Write::write_all(
        xclip.stdin.as_mut().unwrap(),
        "Item Class: Rings\nRarity: Unique".as_bytes(),
    )
    .unwrap();
    drop(xclip.stdin.take());
    assert!(xclip.wait().unwrap().success());
    let seen = clipboard.wait_for_change_since(mark, Duration::from_secs(5), |text| {
        text.contains("Rarity:")
    });
    assert_eq!(seen.as_deref(), Some("Item Class: Rings\nRarity: Unique"));

    // Wayland -> X11: what the game reads on Ctrl+V.
    clipboard.set_text("/hideout").unwrap();
    assert_eq!(
        output_of("xclip", &["-selection", "clipboard", "-o"]),
        "/hideout"
    );

    // An image an X11 program copied comes back after the game, an X11 program too, has
    // replaced it.
    let image: Vec<u8> = (0..700_000u32).map(|n| (n * 7 % 251) as u8).collect();
    let mark = clipboard.mark();
    xclip_copy(&["-t", "image/png"], &image);
    wait_for("the X11 image to be noticed", || clipboard.mark() != mark && clipboard.content().unwrap() == ClipboardContent::NonText);
    clipboard.with_restored(|cb| {
        let mark = cb.mark();
        xclip_copy(&[], b"Rarity: Rare");
        assert!(cb.wait_for_change_since(mark, Duration::from_secs(5), |t| t == "Rarity: Rare").is_some());
    });
    assert_eq!(clipboard.content().unwrap(), ClipboardContent::NonText);
    assert!(bytes_of("wl-paste", &["--type", "image/png"]) == image);

    // Chords reach the X11 client with exactly the chord's modifier state.
    let mut keyboard = VirtualKeyboard::connect().unwrap();
    keyboard.tap(&"ctrl+c".parse::<Chord>().unwrap()).unwrap();
    keyboard
        .tap(&"ctrl+alt+c".parse::<Chord>().unwrap())
        .unwrap();
    keyboard
        .tap_clean(
            &"left".parse::<Chord>().unwrap(),
            sextant_platform::Modifiers::ALT,
        )
        .unwrap();
    let presses = || {
        let text = std::fs::read_to_string(&log_path).unwrap_or_default();
        // xev prints "KeyPress event, ..." followed two lines later by "state 0x4, keycode 54 (keysym 0x63, c), ...".
        let lines: Vec<&str> = text.lines().collect();
        lines
            .iter()
            .enumerate()
            .filter(|(_, line)| line.starts_with("KeyPress"))
            .filter_map(|(i, _)| lines.get(i + 2))
            .map(|line| {
                line.trim()
                    .split(", same_screen")
                    .next()
                    .unwrap_or_default()
                    .to_string()
            })
            .collect::<Vec<_>>()
    };
    wait_for("xev to log the key presses", || {
        presses().iter().any(|p| p.contains("Left"))
    });
    let presses = presses();
    assert!(
        presses
            .iter()
            .any(|p| p.starts_with("state 0x4,") && p.ends_with("(keysym 0x63, c)")),
        "{presses:?}"
    );
    assert!(
        presses
            .iter()
            .any(|p| p.starts_with("state 0xc,") && p.ends_with("(keysym 0x63, c)")),
        "{presses:?}"
    );
    assert!(
        presses
            .iter()
            .any(|p| p.starts_with("state 0x0,") && p.contains("(keysym 0xff51, Left)")),
        "{presses:?}"
    );

    drop(xev);
    wait_focus(&watcher, "focus gone after xev exits", |w| w.is_none());
}

fn x11_tools() -> bool {
    let present = ["Xwayland", "xev", "xclip"]
        .iter()
        .all(|program| installed(program));
    if !present {
        eprintln!("skipping: Xwayland, xev and xclip are needed");
    }
    present
}

/// Starts xev (an X11 window that takes keyboard focus) titled `title`.
fn spawn_xev(title: &str, log: Stdio) -> Helper {
    Helper(
        Command::new("xev")
            .args(["-name", title])
            .stdout(log)
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    )
}

fn xclip_copy(args: &[&str], data: &[u8]) {
    let mut xclip = Command::new("xclip")
        .args(["-selection", "clipboard", "-i"])
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    std::io::Write::write_all(xclip.stdin.as_mut().unwrap(), data).unwrap();
    drop(xclip.stdin.take());
    assert!(xclip.wait().unwrap().success());
}

/// The X11 CLIPBOARD backend (the GNOME path), with xclip as the other client.
#[test]
#[ignore = "runs inside labwc_suite"]
fn inner_x11_clipboard_backend() {
    if !inside() || !x11_tools() {
        return;
    }
    // As in play, an X11 window (the game) has focus.
    let watcher = FocusWatcher::spawn().unwrap();
    let _xev = spawn_xev("Path of Exile", Stdio::null());
    wait_focus(&watcher, "xev focused", |w| {
        w.is_some_and(|w| w.title == "Path of Exile")
    });

    let clipboard = Clipboard::connect_with(Some(ClipboardProtocol::X11)).unwrap();
    assert_eq!(clipboard.protocol(), Some(ClipboardProtocol::X11));
    let state = clipboard.state();
    assert_eq!(state.label(), "degraded", "{state}");
    println!("x11 clipboard: {}", clipboard.status());

    // Another X11 client (the game on Ctrl+C) takes the selection.
    let mark = clipboard.mark();
    xclip_copy(&[], "Item Class: Rings\nRarity: Unique\nÆther ✓".as_bytes());
    let seen = clipboard.wait_for_change_since(mark, Duration::from_secs(5), |text| {
        text.contains("Rarity:")
    });
    assert_eq!(
        seen.as_deref(),
        Some("Item Class: Rings\nRarity: Unique\nÆther ✓")
    );

    // The same text copied again is still a change.
    let mark = clipboard.mark();
    xclip_copy(&[], "Item Class: Rings\nRarity: Unique\nÆther ✓".as_bytes());
    assert!(
        clipboard
            .wait_for_change_since(mark, Duration::from_secs(5), |_| true)
            .is_some()
    );

    // We take the selection; another X11 client (the game on Ctrl+V) reads it.
    clipboard.set_text("/hideout ✓").unwrap();
    assert_eq!(clipboard.get_text().unwrap().as_deref(), Some("/hideout ✓"));
    assert_eq!(
        output_of("xclip", &["-selection", "clipboard", "-o"]),
        "/hideout ✓"
    );
    let targets = output_of("xclip", &["-selection", "clipboard", "-o", "-t", "TARGETS"]);
    assert!(targets.contains("UTF8_STRING") && targets.contains("TARGETS"), "{targets}");
    // Latin-1 STRING requests get the text with unrepresentable characters replaced.
    let latin1 = Command::new("xclip")
        .args(["-selection", "clipboard", "-o", "-t", "STRING"])
        .output()
        .unwrap()
        .stdout;
    assert_eq!(latin1, b"/hideout ?");

    // A megabyte arrives through INCR and is served back in one piece.
    let big: String = (0..40_000)
        .map(|n| format!("line {n:05} of a big copy\n"))
        .collect();
    assert!(big.len() > 900_000);
    let mark = clipboard.mark();
    xclip_copy(&[], big.as_bytes());
    let seen = clipboard.wait_for_change_since(mark, Duration::from_secs(10), |_| true);
    assert_eq!(seen.map(|text| text.len()), Some(big.len()));
    assert_eq!(clipboard.get_text().unwrap().as_deref(), Some(big.as_str()));
    clipboard.set_text(&big).unwrap();
    assert!(output_of("xclip", &["-selection", "clipboard", "-o"]) == big);

    // with_restored puts the previous content back.
    clipboard.set_text("the user's own copy").unwrap();
    let during = clipboard.with_restored(|cb| {
        cb.set_text("temporary").unwrap();
        output_of("xclip", &["-selection", "clipboard", "-o"])
    });
    assert_eq!(during, "temporary");
    assert_eq!(
        output_of("xclip", &["-selection", "clipboard", "-o"]),
        "the user's own copy"
    );

    // A selection without text is reported as such, not as empty or stale text.
    let mark = clipboard.mark();
    xclip_copy(&["-t", "image/png"], b"\x89PNG\r\n\x1a\nnot really");
    wait_for("the image selection to be noticed", || clipboard.mark() != mark);
    wait_for("non-text content", || {
        clipboard.content().unwrap() == ClipboardContent::NonText
    });
    assert_eq!(clipboard.get_text().unwrap(), None);

    // The image comes back after a price check, a small one and one large enough for INCR.
    let price_check = |cb: &Clipboard| cb.set_text("Rarity: Rare\nDoom Grip").unwrap();
    let small = b"\x89PNG\r\n\x1a\nnot really".to_vec();
    let large: Vec<u8> = b"\x89PNG\r\n\x1a\n"
        .iter()
        .copied()
        .chain((0..3_000_000u32).map(|n| (n * 7 % 251) as u8))
        .collect();
    for image in [small, large] {
        let mark = clipboard.mark();
        xclip_copy(&["-t", "image/png"], &image);
        wait_for("the image to be noticed", || {
            clipboard.mark() != mark && clipboard.content().unwrap() == ClipboardContent::NonText
        });
        clipboard.with_restored(price_check);
        let back = bytes_of("xclip", &["-selection", "clipboard", "-o", "-t", "image/png"]);
        assert!(back == image, "an image of {} bytes came back as {} bytes", image.len(), back.len());
        let targets = output_of("xclip", &["-selection", "clipboard", "-o", "-t", "TARGETS"]);
        assert!(targets.lines().any(|t| t == "image/png"), "{targets}");
    }

    // An image too large to serve back in one property is not kept (its transfer is left part
    // way through), and the image after it is saved whole.
    let huge: Vec<u8> = (0..20_000_000u32).map(|n| (n % 253) as u8).collect();
    let mark = clipboard.mark();
    xclip_copy(&["-t", "image/png"], &huge);
    wait_for("the huge image to be noticed", || {
        clipboard.mark() != mark && clipboard.content().unwrap() == ClipboardContent::NonText
    });
    assert_eq!(clipboard.save(), None);
    let image: Vec<u8> = (0..2_000_000u32).map(|n| (n * 11 % 241) as u8).collect();
    let mark = clipboard.mark();
    xclip_copy(&["-t", "image/png"], &image);
    wait_for("the next image to be noticed", || {
        clipboard.mark() != mark && clipboard.content().unwrap() == ClipboardContent::NonText
    });
    clipboard.with_restored(price_check);
    let back = bytes_of("xclip", &["-selection", "clipboard", "-o", "-t", "image/png"]);
    assert!(back == image, "an image of {} bytes came back as {} bytes", image.len(), back.len());

    // Reads of what Sextant put there are seen, as the game's paste would be; asking only
    // what is offered is not a read.
    assert!(clipboard.reports_reads());
    clipboard.set_text("/hideout").unwrap();
    let reads = clipboard.reads();
    output_of("xclip", &["-selection", "clipboard", "-o", "-t", "TARGETS"]);
    assert!(clipboard.wait_for_read_since(reads, Duration::from_millis(100)).is_none());
    assert_eq!(output_of("xclip", &["-selection", "clipboard", "-o"]), "/hideout");
    assert!(clipboard.wait_for_read_since(reads, Duration::from_secs(2)).is_some());

    clipboard.clear().unwrap();
    wait_for("an empty clipboard", || {
        clipboard.content().unwrap() == ClipboardContent::Empty
    });
}

/// Moves the pointer to `(x, y)` in layout points, with a virtual pointer.
fn pointer_to(x: i32, y: i32) {
    // Relative moves only: to the top-left corner first (clamped there), then out from it.
    for (dx, dy) in [(-10_000, -10_000), (x, y)] {
        let moved = Command::new("wlrctl").args(["pointer", "move", &dx.to_string(), &dy.to_string()]).status().unwrap();
        assert!(moved.success());
    }
    std::thread::sleep(Duration::from_millis(150));
}

fn click_left() {
    assert!(Command::new("wlrctl").args(["pointer", "click", "left"]).status().unwrap().success());
}

/// Presses in the game (an X11 window) are seen while armed, and still reach the window;
/// presses elsewhere are not seen.
#[test]
#[ignore = "runs inside labwc_suite"]
fn inner_clicks_in_x11_windows_are_seen() {
    if !inside() || !x11_tools() {
        return;
    }
    if !installed("wlrctl") {
        eprintln!("skipping: wlrctl is needed to click");
        return;
    }
    use sextant_platform::MouseButton;
    use sextant_platform::clicks::ClickWatcher;

    let log = scratch("clicks-xev.log");
    let _xev = Helper(
        Command::new("xev")
            .args(["-name", "Path of Exile", "-geometry", "400x300+100+100", "-event", "button"])
            .stdout(std::fs::File::create(&log).unwrap())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    wait_for("the xev window", || output_of("xwininfo", &["-name", "Path of Exile"]).contains("IsViewable"));

    let (tx, rx) = std::sync::mpsc::channel();
    let watcher = ClickWatcher::spawn(move |button| {
        let _ = tx.send(button);
    })
    .unwrap();

    // Not armed: nothing is reported, and the game gets its click.
    pointer_to(150, 150);
    click_left();
    assert!(rx.recv_timeout(Duration::from_millis(300)).is_err());
    wait_for("xev to get the first click", || std::fs::read_to_string(&log).unwrap().matches("ButtonPress").count() == 1);

    // Armed: the click is reported, and still reaches the game.
    watcher.set_armed(true);
    click_left();
    assert_eq!(rx.recv_timeout(Duration::from_secs(2)), Ok(MouseButton::Left));
    wait_for("xev to get the second click", || std::fs::read_to_string(&log).unwrap().matches("ButtonPress").count() == 2);

    // Away from every X11 window: not seen.
    pointer_to(1100, 650);
    click_left();
    assert!(rx.recv_timeout(Duration::from_millis(300)).is_err());

    drop(watcher);
}

/// The XWayland focus backend (KDE, GNOME, COSMIC) and X11 geometry.
#[test]
#[ignore = "runs inside labwc_suite"]
fn inner_xwayland_focus_backend() {
    if !inside() || !x11_tools() {
        return;
    }
    let watcher = FocusWatcher::spawn_with(FocusBackend::XWayland).unwrap();
    assert_eq!(watcher.backend(), FocusBackend::XWayland);
    assert!(!watcher.is_assumed());
    assert_eq!(watcher.state().label(), "degraded");
    // The wlr backend running next to it joins X11 geometry in.
    let merged = FocusWatcher::spawn().unwrap();
    assert_eq!(merged.backend(), FocusBackend::WlrForeignToplevel);
    println!("merged watcher: {} ({})", merged.state(), merged.reason());

    let xev = spawn_xev("Path of Exile 2", Stdio::null());
    let window = wait_focus(&watcher, "xev focused (XWayland backend)", |w| {
        w.is_some_and(|w| w.title == "Path of Exile 2")
    })
    .unwrap();
    println!("XWayland backend: {window:?}");
    assert_eq!(window.xwayland, Some(true));
    assert!(window.id.is_some());
    // xev sets neither WM_CLASS nor _NET_WM_PID; the title alone identifies it.
    assert_eq!(window.game(), Some(sextant_platform::Game::Poe2), "{window:?}");
    let geometry = window.geometry.expect("X11 windows have a geometry");
    assert!(geometry.width > 0 && geometry.height > 0, "{geometry:?}");
    assert_eq!(window.output.as_deref(), Some("HEADLESS-1"), "{window:?}");
    let output = window.output_geometry.expect("output box");
    assert!(output.width >= geometry.width && output.height >= geometry.height);
    assert!(!window.fullscreen);

    // wlr-foreign-toplevel alone knows no geometry for a windowed client;
    // with the X11 side joined in it does, and the two agree.
    let via_wlr = wait_focus(&merged, "xev focused (merged)", |w| {
        w.is_some_and(|w| w.title == "Path of Exile 2" && w.geometry.is_some())
    })
    .unwrap();
    println!("merged: {via_wlr:?}");
    assert_eq!(via_wlr.geometry, window.geometry);
    assert_eq!(via_wlr.xwayland, Some(true));

    // A native Wayland window takes focus: to the X11 backend nothing is focused.
    let foot = Helper(
        Command::new("foot")
            .args(["-a", "sextant-test-foot", "sh", "-c", "sleep 30"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    wait_focus(&merged, "foot focused", |w| {
        w.is_some_and(|w| w.app_id == "sextant-test-foot")
    });
    wait_focus(&watcher, "no X11 focus while foot is focused", |w| w.is_none());
    drop(foot);
    wait_focus(&watcher, "xev focused again", |w| {
        w.is_some_and(|w| w.title == "Path of Exile 2")
    });
    drop(xev);
    wait_focus(&watcher, "focus gone after xev exits", |w| w.is_none());
    wait_focus(&merged, "focus gone after xev exits (merged)", |w| w.is_none());

    // A client that sets WM_CLASS (an Xt program: instance from -name, class
    // fixed): the class is what compositors report as the app id.
    if installed("xmessage") {
        let _xmessage = Helper(
            Command::new("xmessage")
                .args(["-name", "sextant-instance", "-title", "class test", "hello"])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        );
        let window = wait_focus(&watcher, "xmessage focused", |w| {
            w.is_some_and(|w| w.title == "class test")
        })
        .unwrap();
        println!("XWayland backend: {window:?}");
        assert_eq!(window.app_id, "Xmessage");
        let via_wlr = wait_focus(&merged, "xmessage focused (merged)", |w| {
            w.is_some_and(|w| w.title == "class test" && w.geometry.is_some())
        })
        .unwrap();
        // labwc names an X11 window by its WM_CLASS instance, the X11
        // backend by its class; the join does not depend on either.
        println!("merged: {via_wlr:?}");
        assert!(
            ["Xmessage", "sextant-instance"].contains(&via_wlr.app_id.as_str()),
            "{via_wlr:?}"
        );
        assert_eq!(via_wlr.geometry, window.geometry);
    }
}

/// XWayland's view of held modifiers, the uinput/libei fallback probe.
#[test]
#[ignore = "runs inside labwc_suite"]
fn inner_x11_modifier_probe() {
    if !inside() || !x11_tools() {
        return;
    }
    let watcher = FocusWatcher::spawn().unwrap();
    let _xev = spawn_xev("Path of Exile", Stdio::null());
    wait_focus(&watcher, "xev focused", |w| {
        w.is_some_and(|w| w.title == "Path of Exile")
    });
    let mut probe = X11Probe::connect().unwrap();
    assert_eq!(probe.name(), "XWayland");
    wait_for("no modifiers held", || {
        probe.held().unwrap() == sextant_platform::Modifiers::NONE
    });
    // A keyboard holds Alt (as the user does after an Alt+D hotkey).
    let mut keyboard = VirtualKeyboard::connect().unwrap();
    let chord: Chord = "alt+d".parse().unwrap();
    keyboard.press(&chord).unwrap();
    wait_for("Alt to be seen as held", || {
        probe.held().unwrap() == sextant_platform::Modifiers::ALT
    });
    keyboard.release(&chord).unwrap();
    wait_for("Alt to be seen as released", || {
        probe.held().unwrap() == sextant_platform::Modifiers::NONE
    });
}

/// The self-healing handles on a live session.
#[test]
#[ignore = "runs inside labwc_suite"]
fn inner_tracker_and_resilient_sender() {
    if !inside() {
        return;
    }
    let tracker = FocusTracker::spawn().unwrap();
    let status = tracker.status();
    println!("focus tracker: {} / {}", status.backend.name(), status.state);
    assert_eq!(status.backend, FocusBackend::WlrForeignToplevel);
    assert!(!status.assumed && !tracker.is_assumed());

    let mut keys = ResilientSender::new();
    assert_eq!(keys.status().backend, "none");
    keys.connect_now().unwrap();
    assert_eq!(keys.status().to_string(), "virtual keyboard: working");
    assert_eq!(
        keys.current_backend(),
        Some(sextant_platform::InputBackend::VirtualKeyboard)
    );

    let clipboard = Clipboard::resilient().unwrap();
    wait_for("the clipboard to connect", || clipboard.protocol().is_some());
    assert!(clipboard.state().is_working(), "{}", clipboard.state());
    println!("clipboard: {}", clipboard.status());
    println!("evdev access: {:?}", sextant_platform::input_access());
}
