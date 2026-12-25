//! Focus tracking on Windows through WinEvent hooks.
//!
//! A dedicated thread with a message loop receives, out of context (no DLL
//! injection):
//!
//! * `EVENT_SYSTEM_FOREGROUND` and `EVENT_SYSTEM_MINIMIZESTART`/`END` from
//!   every process, and
//! * `EVENT_OBJECT_LOCATIONCHANGE` and `EVENT_OBJECT_NAMECHANGE` from the
//!   foreground window's thread (re-hooked whenever the foreground changes),
//!   for moves, resizes and title changes.
//!
//! Callbacks only mark the state dirty; the loop then re-reads the
//! foreground window with `GetForegroundWindow` rather than trusting the
//! event's window. That also covers the false foreground events
//! electron-overlay-window works around in its `hook_proc` (rapid switches,
//! `ForegroundLockTimeout`), and a 100 ms poll catches anything the hooks
//! miss, as electron-overlay-window's 83 ms `foreground_timer_proc` does.
//!
//! Geometry is the window's *client area* in screen coordinates
//! (`GetClientRect` + `ClientToScreen`): the game's picture, without the
//! title bar and borders of windowed mode, which is what an overlay has to
//! line up with and what electron-overlay-window reports
//! (`get_content_bounds`). The frame (`DwmGetWindowAttribute
//! (DWMWA_EXTENDED_FRAME_BOUNDS)`, else `GetWindowRect`) decides fullscreen:
//! a frame covering its monitor's rectangle. The thread runs per-monitor
//! DPI aware (v2), so every coordinate is in physical pixels whatever the
//! process manifest says.

use std::cell::RefCell;
use std::ffi::c_void;
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::sync_channel;
use std::time::Duration;

use windows_sys::Win32::Foundation::{HWND, POINT, RECT};
use windows_sys::Win32::Graphics::Dwm::{DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
use windows_sys::Win32::Graphics::Gdi::{
    ClientToScreen, GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MONITORINFOEXW,
    MonitorFromWindow,
};
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows_sys::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForMonitor, MDT_EFFECTIVE_DPI,
    SetThreadDpiAwarenessContext,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CHILDID_SELF, EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_NAMECHANGE, EVENT_SYSTEM_FOREGROUND,
    EVENT_SYSTEM_MINIMIZEEND, EVENT_SYSTEM_MINIMIZESTART, GetClassNameW, GetClientRect,
    GetForegroundWindow, GetWindowRect, GetWindowTextLengthW, GetWindowTextW, IsHungAppWindow,
    IsIconic, OBJID_WINDOW, PostThreadMessageW, WINEVENT_OUTOFCONTEXT, WM_QUIT,
};

use crate::error::{Error, Result};
use crate::status::BackendState;
use crate::win32::{
    file_name, from_wide, os_error, process_image, pump_messages, wait_for_messages, window_pid,
};
use crate::windows::win32_logic::{app_id, covers, rect_from_ltrb};
use crate::windows::{Emitter, Found, Rect, Running, WindowInfo, spawn_thread};

/// Safety net for missed events (and the only source of updates for windows
/// whose thread does not raise location events).
const POLL: Duration = Duration::from_millis(100);

struct Tracker {
    emitter: Emitter,
    foreground: HWND,
    /// Location and name events of the foreground window's thread.
    thread_hook: HWINEVENTHOOK,
    /// Set by the hook callbacks; the loop re-reads the window.
    dirty: bool,
}

thread_local! {
    static TRACKER: RefCell<Option<Tracker>> = const { RefCell::new(None) };
}

unsafe extern "system" fn on_event(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    object: i32,
    child: i32,
    _thread: u32,
    _time: u32,
) {
    TRACKER.with(|tracker| {
        // The callback runs inside our own message pumping, never while the
        // loop holds the borrow; `try_borrow_mut` keeps that an assumption
        // that cannot panic.
        let Ok(mut tracker) = tracker.try_borrow_mut() else { return };
        let Some(tracker) = tracker.as_mut() else { return };
        let relevant = match event {
            EVENT_SYSTEM_FOREGROUND | EVENT_SYSTEM_MINIMIZESTART | EVENT_SYSTEM_MINIMIZEEND => true,
            EVENT_OBJECT_LOCATIONCHANGE | EVENT_OBJECT_NAMECHANGE => {
                hwnd == tracker.foreground && object == OBJID_WINDOW && child == CHILDID_SELF as i32
            }
            _ => false,
        };
        if relevant {
            tracker.dirty = true;
        }
    });
}

fn text_of(hwnd: HWND, len_hint: i32, get: unsafe extern "system" fn(HWND, *mut u16, i32) -> i32) -> String {
    let mut buffer = vec![0u16; usize::try_from(len_hint).unwrap_or(0).max(255) + 2];
    // SAFETY: the buffer holds `len` units.
    let len = unsafe { get(hwnd, buffer.as_mut_ptr(), buffer.len() as i32) };
    from_wide(&buffer[..usize::try_from(len).unwrap_or(0).min(buffer.len())])
}

fn title(hwnd: HWND) -> String {
    // SAFETY: plain call; 0 for no title or an invalid window.
    let len = unsafe { GetWindowTextLengthW(hwnd) };
    text_of(hwnd, len, GetWindowTextW)
}

fn class(hwnd: HWND) -> String {
    // Class names are at most 256 characters.
    text_of(hwnd, 256, GetClassNameW)
}

fn rect(r: &RECT) -> Option<Rect> {
    rect_from_ltrb(r.left, r.top, r.right, r.bottom)
}

/// The client area in screen coordinates.
fn client_area(hwnd: HWND) -> Option<Rect> {
    let mut client = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    let mut origin = POINT { x: 0, y: 0 };
    // SAFETY: valid out pointers.
    let ok = unsafe { GetClientRect(hwnd, &mut client) != 0 && ClientToScreen(hwnd, &mut origin) != 0 };
    if !ok {
        return None;
    }
    rect_from_ltrb(
        origin.x,
        origin.y,
        origin.x + (client.right - client.left),
        origin.y + (client.bottom - client.top),
    )
}

/// The visible frame: DWM's extended frame bounds (without the invisible
/// resize borders Windows 10 adds), else the window rectangle.
fn frame(hwnd: HWND) -> Option<Rect> {
    let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    // SAFETY: the buffer is a RECT of the stated size.
    let hr = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS as u32,
            (&mut r as *mut RECT).cast::<c_void>(),
            std::mem::size_of::<RECT>() as u32,
        )
    };
    if hr == 0
        && let Some(found) = rect(&r)
    {
        return Some(found);
    }
    // SAFETY: valid out pointer.
    (unsafe { GetWindowRect(hwnd, &mut r) } != 0)
        .then(|| rect(&r))
        .flatten()
}

/// The window's monitor: device name, rectangle, effective DPI.
fn monitor(hwnd: HWND) -> Option<(String, Rect, Option<u32>)> {
    // SAFETY: plain call; NEAREST always yields a monitor.
    let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    if monitor.is_null() {
        return None;
    }
    // SAFETY: MONITORINFOEXW is plain data; cbSize announces the extended form.
    let mut info: MONITORINFOEXW = unsafe { std::mem::zeroed() };
    info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
    // SAFETY: the extended structure begins with MONITORINFO.
    if unsafe { GetMonitorInfoW(monitor, (&mut info as *mut MONITORINFOEXW).cast::<MONITORINFO>()) } == 0 {
        return None;
    }
    let bounds = rect(&info.monitorInfo.rcMonitor)?;
    let (mut dpi_x, mut dpi_y) = (0u32, 0u32);
    // SAFETY: valid out pointers.
    let dpi = (unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) } == 0
        && dpi_x > 0)
        .then_some(dpi_x);
    Some((from_wide(&info.szDevice), bounds, dpi))
}

/// Everything known about a window.
pub(crate) fn window_info(hwnd: HWND) -> Option<WindowInfo> {
    if hwnd.is_null() {
        return None;
    }
    let class = class(hwnd);
    let title = title(hwnd);
    let pid = window_pid(hwnd);
    let exe = pid
        .and_then(process_image)
        .map(|path| file_name(&path).to_string());
    // SAFETY: plain call.
    let minimized = unsafe { IsIconic(hwnd) } != 0;
    let frame = (!minimized).then(|| frame(hwnd)).flatten();
    let geometry = (!minimized)
        .then(|| client_area(hwnd))
        .flatten()
        .or(frame);
    let monitor = monitor(hwnd);
    let fullscreen = match (frame, &monitor) {
        (Some(frame), Some((_, bounds, _))) => covers(frame, *bounds),
        _ => false,
    };
    Some(WindowInfo {
        id: Some(format!("{:#x}", hwnd as usize)),
        app_id: app_id(exe.as_deref(), &class, &title),
        title,
        pid,
        geometry,
        output: monitor.as_ref().map(|(name, _, _)| name.clone()),
        output_geometry: monitor.as_ref().map(|(_, bounds, _)| *bounds),
        fullscreen,
        windowed_fullscreen: false,
        xwayland: None,
        dpi: monitor.and_then(|(_, _, dpi)| dpi),
    })
}

fn hook(min: u32, max: u32, thread: u32) -> HWINEVENTHOOK {
    // SAFETY: out-of-context hook with a valid callback; no module needed.
    unsafe {
        SetWinEventHook(
            min,
            max,
            std::ptr::null_mut(),
            Some(on_event),
            0,
            thread,
            WINEVENT_OUTOFCONTEXT,
        )
    }
}

/// Re-reads the foreground window, re-hooking its thread when it changed,
/// and reports it.
fn refresh() {
    TRACKER.with(|tracker| {
        let mut tracker = tracker.borrow_mut();
        let Some(tracker) = tracker.as_mut() else { return };
        // SAFETY: plain calls.
        let foreground = unsafe { GetForegroundWindow() };
        if !foreground.is_null() && unsafe { IsHungAppWindow(foreground) } != 0 {
            // A ghost window stands in for a hung application; wait for the real one.
            return;
        }
        if foreground != tracker.foreground {
            if !tracker.thread_hook.is_null() {
                // SAFETY: a hook this thread installed.
                unsafe { UnhookWinEvent(tracker.thread_hook) };
                tracker.thread_hook = std::ptr::null_mut();
            }
            tracker.foreground = foreground;
            if !foreground.is_null() {
                let mut pid = 0u32;
                // SAFETY: valid out pointer.
                let thread = unsafe {
                    windows_sys::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId(
                        foreground, &mut pid,
                    )
                };
                if thread != 0 {
                    tracker.thread_hook =
                        hook(EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_NAMECHANGE, thread);
                }
            }
        }
        tracker.dirty = false;
        let info = window_info(foreground);
        tracker.emitter.focus(info);
    });
}

pub(crate) fn start(emitter: Emitter) -> Result<Running> {
    let (ready_tx, ready_rx) = sync_channel::<Result<(u32, Option<BackendState>)>>(1);
    let stopping = Arc::new(AtomicBool::new(false));
    let stop_flag = Arc::clone(&stopping);
    let thread = spawn_thread("win32", move || {
        // SAFETY: affects this thread only; null on failure (Windows before 10 1703).
        let aware = !unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) }
            .is_null();
        let foreground_hook = hook(EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND, 0);
        let minimize_hook = hook(EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MINIMIZEEND, 0);
        if foreground_hook.is_null() {
            let _ = ready_tx.send(Err(os_error("SetWinEventHook(EVENT_SYSTEM_FOREGROUND)")));
            return;
        }
        let mut state = None;
        if !aware {
            state = Some(BackendState::degraded(
                "this Windows version cannot make the focus thread per-monitor DPI aware \
                 (Windows 10 1703 or newer is needed), so on scaled monitors window positions \
                 may be in scaled rather than physical pixels",
            ));
        }
        if minimize_hook.is_null() {
            state.get_or_insert(BackendState::degraded(
                "minimising is noticed by polling only (SetWinEventHook for minimize events failed)",
            ));
        }
        TRACKER.with(|tracker| {
            *tracker.borrow_mut() = Some(Tracker {
                emitter,
                foreground: std::ptr::null_mut(),
                thread_hook: std::ptr::null_mut(),
                dirty: true,
            });
        });
        // SAFETY: plain call.
        let _ = ready_tx.send(Ok((unsafe { GetCurrentThreadId() }, state)));
        refresh();
        let failure = loop {
            match wait_for_messages(None, Some(POLL)) {
                Ok(_) => {}
                Err(err) => break Some(err.to_string()),
            }
            if !pump_messages() || stop_flag.load(Ordering::SeqCst) {
                break None;
            }
            // Dirty or not: the poll interval is also the safety net.
            refresh();
        };
        let emitter = TRACKER.with(|tracker| tracker.borrow_mut().take());
        if let Some(mut tracker) = emitter {
            // SAFETY: hooks this thread installed.
            unsafe {
                if !tracker.thread_hook.is_null() {
                    UnhookWinEvent(tracker.thread_hook);
                }
                UnhookWinEvent(foreground_hook);
                if !minimize_hook.is_null() {
                    UnhookWinEvent(minimize_hook);
                }
            }
            if let Some(reason) = failure {
                tracker.emitter.lost(format!("the Win32 focus thread failed: {reason}"));
            }
        }
    })?;
    let (thread_id, state) = match ready_rx.recv() {
        Ok(Ok(ready)) => ready,
        Ok(Err(err)) => {
            let _ = thread.join();
            return Err(err);
        }
        Err(_) => {
            let _ = thread.join();
            return Err(Error::Disconnected("the Win32 focus thread exited during start-up".into()));
        }
    };
    let mut running = Running::new(
        thread,
        Box::new(move || {
            stopping.store(true, Ordering::SeqCst);
            // SAFETY: plain call; wakes the thread's message wait.
            unsafe { PostThreadMessageW(thread_id, WM_QUIT, 0, 0) };
        }),
    );
    running.found = state.map(|state| Arc::new(Mutex::new(Found { state, note: None })));
    Ok(running)
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::windows::{FocusBackend, FocusEvent, FocusWatcher};

    /// Runs on a Windows desktop session only (the test runner's console or
    /// terminal window is the foreground window).
    #[test]
    fn reports_the_foreground_window() {
        // SAFETY: plain call.
        let foreground = unsafe { GetForegroundWindow() };
        if foreground.is_null() {
            eprintln!("no foreground window (service session?); skipping");
            return;
        }
        let info = window_info(foreground).expect("the foreground window exists");
        assert!(!info.app_id.is_empty());
        assert!(info.output_geometry.is_some(), "{info:?}");
        assert!(info.dpi.is_some_and(|dpi| dpi >= 96), "{info:?}");

        let watcher = FocusWatcher::spawn().unwrap();
        assert_eq!(watcher.backend(), FocusBackend::Win32);
        let first = watcher.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(matches!(first, Some(FocusEvent::Changed(_))), "{first:?}");
        drop(watcher);
    }

    #[test]
    fn stops_promptly() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&seen);
        let (emitter, _current) = Emitter::with_sink(Box::new(move |event| {
            sink.lock().unwrap().push(event);
        }));
        let running = start(emitter).unwrap();
        let started = std::time::Instant::now();
        (running.stop)();
        running.thread.join().unwrap();
        assert!(started.elapsed() < Duration::from_secs(2));
        // A clean stop is not a loss.
        assert!(!seen.lock().unwrap().iter().any(|e| matches!(e, FocusEvent::Lost(_))));
    }
}
