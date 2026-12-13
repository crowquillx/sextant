//! Clicks in the game, seen without taking them: what closes the price panel when the player
//! clicks back into the game.
//!
//! A low-level mouse hook (`WH_MOUSE_LL`) sees every press with its position before any window
//! does, and passes it on unchanged. A press over a window of Sextant's own is left out, so
//! only presses elsewhere (the game) are reported. The hook is installed only while the watcher
//! is armed, so it costs nothing while no panel is open.
//!
//! Only the left, right and middle buttons count. The thumb buttons and the wheel are left
//! out: they are bound as hotkeys, and scrolling is not clicking away.
//!
//! As with the hotkey hooks, a game running as administrator hides its input from a
//! non-elevated Sextant; its clicks are then not seen.
//!
//! ```no_run
//! use sextant_platform::clicks::ClickWatcher;
//!
//! let watcher = ClickWatcher::spawn(|button| println!("{button:?} pressed in the game"))?;
//! watcher.set_armed(true);
//! # Ok::<(), sextant_platform::Error>(())
//! ```

use std::cell::RefCell;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use windows_sys::Win32::Foundation::{LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::{GetCurrentProcessId, GetCurrentThreadId};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GA_ROOT, GetAncestor, HC_ACTION, HHOOK, MSG, MSLLHOOKSTRUCT, PM_NOREMOVE, PeekMessageW,
    PostThreadMessageW, SetWindowsHookExW, UnhookWindowsHookEx, WH_MOUSE_LL, WM_APP, WM_LBUTTONDOWN, WM_MBUTTONDOWN,
    WM_QUIT, WM_RBUTTONDOWN, WindowFromPoint,
};

use crate::error::{Error, Result};
use crate::keys::MouseButton;
use crate::win32::{INJECTED_MARK, os_error, pump_messages, wait_for_messages, window_pid};

/// Posted to the watcher's thread when it is armed or disarmed, to wake it.
const WM_ARMED: u32 = WM_APP + 1;

thread_local! {
    /// Presses the hook saw, for the thread's loop to look at once the hook has returned: the
    /// hook itself must answer at once, or Windows removes it.
    static PRESSES: RefCell<Vec<(MouseButton, POINT)>> = const { RefCell::new(Vec::new()) };
}

/// Reports presses of the left, right and middle buttons made in the game while armed.
pub struct ClickWatcher {
    armed: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    thread_id: u32,
    thread: Option<JoinHandle<()>>,
}

impl ClickWatcher {
    /// Starts reporting presses to `on_click`, on a thread of its own, once armed.
    pub fn spawn(on_click: impl FnMut(MouseButton) + Send + 'static) -> Result<ClickWatcher> {
        let armed = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let (ready, started) = std::sync::mpsc::sync_channel(1);
        let thread = std::thread::Builder::new()
            .name("sextant-clicks".into())
            .spawn({
                let (armed, stop) = (Arc::clone(&armed), Arc::clone(&stop));
                move || run(&armed, &stop, ready, on_click)
            })
            .map_err(|e| Error::Ipc(format!("cannot start the click watcher: {e}")))?;
        let thread_id = started
            .recv()
            .map_err(|_| Error::Ipc("the click watcher stopped at once".into()))?;
        Ok(ClickWatcher { armed, stop, thread_id, thread: Some(thread) })
    }

    /// Reports presses from now on (`true`), or stops reporting them.
    pub fn set_armed(&self, on: bool) {
        if self.armed.swap(on, Ordering::Relaxed) != on {
            // SAFETY: plain call; a thread already gone ignores it.
            unsafe { PostThreadMessageW(self.thread_id, WM_ARMED, 0, 0) };
        }
    }
}

impl Drop for ClickWatcher {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        // SAFETY: plain call; the thread also checks `stop` every second.
        unsafe { PostThreadMessageW(self.thread_id, WM_QUIT, 0, 0) };
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

unsafe extern "system" fn mouse_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        // SAFETY: for HC_ACTION, lparam points at an MSLLHOOKSTRUCT.
        let info = unsafe { &*(lparam as *const MSLLHOOKSTRUCT) };
        let button = match wparam as u32 {
            WM_LBUTTONDOWN => Some(MouseButton::Left),
            WM_RBUTTONDOWN => Some(MouseButton::Right),
            WM_MBUTTONDOWN => Some(MouseButton::Middle),
            _ => None,
        };
        if let Some(button) = button
            && info.dwExtraInfo != INJECTED_MARK
        {
            PRESSES.with(|presses| presses.borrow_mut().push((button, info.pt)));
        }
    }
    // SAFETY: passing the event on unchanged.
    unsafe { CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam) }
}

/// The installed hook; removed on drop.
struct Hook(HHOOK);

impl Hook {
    fn install() -> Result<Hook> {
        // SAFETY: plain calls; the procedure lives as long as the program.
        let hook = unsafe { SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_proc), GetModuleHandleW(std::ptr::null()), 0) };
        if hook.is_null() {
            return Err(os_error("SetWindowsHookExW(WH_MOUSE_LL)"));
        }
        Ok(Hook(hook))
    }
}

impl Drop for Hook {
    fn drop(&mut self) {
        // SAFETY: a hook we installed and have not removed.
        unsafe { UnhookWindowsHookEx(self.0) };
    }
}

/// Whether the window at `point` (screen pixels) is one of Sextant's own.
fn own_window_at(point: POINT) -> bool {
    // SAFETY: plain calls on a window handle that may be null or gone, which they allow.
    let root = unsafe {
        let hwnd = WindowFromPoint(point);
        if hwnd.is_null() {
            return false;
        }
        GetAncestor(hwnd, GA_ROOT)
    };
    // SAFETY: plain call.
    window_pid(root).is_some_and(|pid| pid == unsafe { GetCurrentProcessId() })
}

fn run(armed: &AtomicBool, stop: &AtomicBool, ready: std::sync::mpsc::SyncSender<u32>, mut on_click: impl FnMut(MouseButton)) {
    // Make sure this thread has a message queue before anyone posts to it.
    // SAFETY: MSG is plain data; PM_NOREMOVE leaves the queue as is.
    let mut msg: MSG = unsafe { std::mem::zeroed() };
    unsafe { PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_NOREMOVE) };
    // SAFETY: plain call.
    let _ = ready.send(unsafe { GetCurrentThreadId() });
    let mut hook: Option<Hook> = None;
    while !stop.load(Ordering::Relaxed) {
        let wanted = armed.load(Ordering::Relaxed);
        if wanted && hook.is_none() {
            // A hook that cannot be installed means no click is seen; the panel then stays
            // until it is closed some other way, as it always did.
            hook = Hook::install().ok();
        } else if !wanted {
            hook = None;
        }
        if wait_for_messages(None, Some(Duration::from_secs(1))).is_err() || !pump_messages() {
            break;
        }
        for (button, point) in PRESSES.with(|presses| std::mem::take(&mut *presses.borrow_mut())) {
            if armed.load(Ordering::Relaxed) && !own_window_at(point) {
                on_click(button);
            }
        }
    }
}
