//! Small Win32 helpers shared by the Windows backends.
//!
//! Every unsafe block here calls a documented Win32 function with arguments
//! that satisfy its contract (valid, NUL-terminated wide strings; buffers
//! with their true lengths; handles this module owns). The behaviours these
//! helpers *assume* (rather than could test on a Windows machine) are listed
//! in `docs/WINDOWS.md`.

use std::ffi::c_void;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, GetLastError, HANDLE, HWND, SetLastError, WAIT_OBJECT_0,
    WAIT_TIMEOUT,
};
use windows_sys::Win32::Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation};
use windows_sys::Win32::System::Threading::{
    CreateEventW, GetCurrentProcess, GetCurrentProcessId, INFINITE, OpenProcess, OpenProcessToken,
    PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW, ResetEvent, SetEvent,
    WaitForSingleObject,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, HWND_MESSAGE, RegisterClassW, WNDCLASSW,
    DispatchMessageW, GetForegroundWindow, GetWindowThreadProcessId, MSG,
    MWMO_INPUTAVAILABLE, MsgWaitForMultipleObjectsEx, PM_REMOVE, PeekMessageW, PostMessageW,
    QS_ALLINPUT, RegisterWindowMessageW, TranslateMessage, WM_QUIT,
};

use crate::error::{Error, Result};

/// What to tell a user whose game runs with more privileges than Sextant.
pub(crate) const ELEVATION_REMEDY: &str = "the game runs as administrator and Sextant does not, so \
     Windows (User Interface Privilege Isolation) blocks Sextant's keys and hotkeys for it: start the \
     game without administrator rights (check the compatibility settings of the game and of its \
     launcher), or start Sextant as administrator too";

/// Marks input Sextant injects (`dwExtraInfo` of `SendInput` events); the
/// hotkey hook skips events carrying it, so Sextant never triggers itself.
/// ("SXTN" in ASCII; any value other tools are unlikely to use.)
pub(crate) const INJECTED_MARK: usize = 0x5358_544E;

/// A NUL-terminated UTF-16 copy of `text`.
pub(crate) fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Decodes UTF-16 up to the first NUL (or the end).
pub(crate) fn from_wide(units: &[u16]) -> String {
    let end = units.iter().position(|u| *u == 0).unwrap_or(units.len());
    String::from_utf16_lossy(&units[..end])
}

/// The calling thread's last Win32 error as an [`Error::Io`], prefixed with
/// what was being done.
pub(crate) fn os_error(what: &str) -> Error {
    let err = std::io::Error::last_os_error();
    Error::Io(std::io::Error::new(err.kind(), format!("{what}: {err}")))
}

/// Milliseconds for a Win32 wait, `INFINITE` for `None`.
pub(crate) fn millis(timeout: Option<Duration>) -> u32 {
    match timeout {
        None => INFINITE,
        // Round up so that a short positive timeout does not become a poll.
        Some(d) => u32::try_from(d.as_millis() + u128::from(d.subsec_nanos() % 1_000_000 != 0))
            .unwrap_or(INFINITE - 1)
            .min(INFINITE - 1),
    }
}

/// An owned kernel handle.
#[derive(Debug)]
pub(crate) struct OwnedHandle(HANDLE);

// SAFETY: kernel object handles may be used from any thread.
unsafe impl Send for OwnedHandle {}
// SAFETY: the event functions used on it are thread safe.
unsafe impl Sync for OwnedHandle {}

impl OwnedHandle {
    pub(crate) fn raw(&self) -> HANDLE {
        self.0
    }
}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        // SAFETY: the handle is owned and closed exactly once.
        unsafe { CloseHandle(self.0) };
    }
}

/// Creates a connected wake-up pair: a manual-reset event object.
pub(crate) fn waker() -> Result<(WakerRead, WakerWrite)> {
    // SAFETY: no security attributes, manual reset, initially unset, unnamed.
    let event = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
    if event.is_null() {
        return Err(os_error("CreateEventW"));
    }
    let event = Arc::new(OwnedHandle(event));
    Ok((WakerRead(Arc::clone(&event)), WakerWrite(event)))
}

/// Read side of a [`waker`].
#[derive(Debug)]
pub(crate) struct WakerRead(Arc<OwnedHandle>);

impl WakerRead {
    /// The event handle, for `MsgWaitForMultipleObjectsEx`.
    pub(crate) fn handle(&self) -> HANDLE {
        self.0.raw()
    }

    /// Clears a pending wake-up.
    pub(crate) fn drain(&self) {
        // SAFETY: valid event handle.
        unsafe { ResetEvent(self.0.raw()) };
    }

    /// Waits until a wake-up is pending (true) or `timeout` passes (false).
    pub(crate) fn wait(&self, timeout: Option<Duration>) -> Result<bool> {
        // SAFETY: valid event handle.
        match unsafe { WaitForSingleObject(self.0.raw(), millis(timeout)) } {
            WAIT_OBJECT_0 => Ok(true),
            WAIT_TIMEOUT => Ok(false),
            _ => Err(os_error("WaitForSingleObject")),
        }
    }
}

/// Write side of a [`waker`].
#[derive(Debug)]
pub(crate) struct WakerWrite(Arc<OwnedHandle>);

impl WakerWrite {
    pub(crate) fn wake(&self) {
        // SAFETY: valid event handle.
        unsafe { SetEvent(self.0.raw()) };
    }
}

/// What woke a message-loop thread.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Woken {
    /// The waker was set.
    Waker,
    /// Messages (or WinEvent / hook callbacks) are waiting.
    Messages,
    /// The timeout passed.
    Timeout,
}

/// Waits for the thread's message queue or the optional waker, up to `timeout`.
///
/// `MWMO_INPUTAVAILABLE` makes messages that were already queued (but not
/// yet seen) count, so nothing is missed between two waits.
pub(crate) fn wait_for_messages(waker: Option<&WakerRead>, timeout: Option<Duration>) -> Result<Woken> {
    let handles: Vec<HANDLE> = waker.map(WakerRead::handle).into_iter().collect();
    let count = handles.len() as u32;
    // SAFETY: `handles` holds `count` valid handles.
    let result = unsafe {
        MsgWaitForMultipleObjectsEx(
            count,
            handles.as_ptr(),
            millis(timeout),
            QS_ALLINPUT,
            MWMO_INPUTAVAILABLE,
        )
    };
    match result {
        WAIT_TIMEOUT => Ok(Woken::Timeout),
        r if r == WAIT_OBJECT_0 + count => Ok(Woken::Messages),
        r if count > 0 && r == WAIT_OBJECT_0 => Ok(Woken::Waker),
        _ => Err(os_error("MsgWaitForMultipleObjectsEx")),
    }
}

/// Dispatches every queued message (which also runs WinEvent and
/// low-level hook callbacks). Returns false once `WM_QUIT` was seen.
pub(crate) fn pump_messages() -> bool {
    // SAFETY: MSG is plain data; PeekMessageW fills it.
    let mut msg: MSG = unsafe { std::mem::zeroed() };
    // SAFETY: valid out pointer; null HWND means all of this thread's messages.
    while unsafe { PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) } != 0 {
        if msg.message == WM_QUIT {
            return false;
        }
        // SAFETY: msg came from PeekMessageW.
        unsafe {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    true
}

/// The process owning a window, when the window exists.
pub(crate) fn window_pid(hwnd: HWND) -> Option<u32> {
    let mut pid = 0u32;
    // SAFETY: valid out pointer; an invalid hwnd yields 0.
    let thread = unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
    (thread != 0 && pid != 0).then_some(pid)
}

/// The full image path of a process, through the "limited information"
/// access right that Windows grants for elevated processes too.
pub(crate) fn process_image(pid: u32) -> Option<String> {
    // SAFETY: plain call; the handle is closed by OwnedHandle.
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if process.is_null() {
        return None;
    }
    let process = OwnedHandle(process);
    let mut buffer = vec![0u16; 32 * 1024];
    let mut len = buffer.len() as u32;
    // SAFETY: buffer of `len` units; flags 0 = Win32 path format.
    let ok = unsafe { QueryFullProcessImageNameW(process.raw(), 0, buffer.as_mut_ptr(), &mut len) };
    (ok != 0).then(|| String::from_utf16_lossy(&buffer[..len as usize]))
}

/// The file name of a path (`C:\Games\PathOfExile_x64Steam.exe` →
/// `PathOfExile_x64Steam.exe`).
pub(crate) fn file_name(path: &str) -> &str {
    path.rsplit(['\\', '/']).next().unwrap_or(path)
}

/// Whether this process runs elevated (as administrator). `None` when the
/// token cannot be queried.
pub(crate) fn self_is_elevated() -> Option<bool> {
    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: GetCurrentProcess returns a pseudo handle; token is an out pointer.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return None;
    }
    let token = OwnedHandle(token);
    let mut elevation = TOKEN_ELEVATION { TokenIsElevated: 0 };
    let mut len = 0u32;
    // SAFETY: buffer is a TOKEN_ELEVATION of the stated size.
    let ok = unsafe {
        GetTokenInformation(
            token.raw(),
            TokenElevation,
            (&mut elevation as *mut TOKEN_ELEVATION).cast::<c_void>(),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut len,
        )
    };
    (ok != 0).then_some(elevation.TokenIsElevated != 0)
}

/// Whether User Interface Privilege Isolation keeps this process from
/// sending input to `hwnd` (its process has a higher integrity level, which
/// in practice means: it runs as administrator and Sextant does not).
///
/// The test posts a private registered message, harmless to any window
/// procedure, and checks for `ERROR_ACCESS_DENIED`: UIPI rejects posted
/// messages and synthesized input under the same rule. This is the check
/// electron-overlay-window (used by Awakened PoE Trade and Exiled Exchange 2)
/// performs, `has_uipi_access` in its `src/lib/windows.c`.
///
/// `None` when there is no such window.
pub(crate) fn uipi_blocks(hwnd: HWND) -> Option<bool> {
    if hwnd.is_null() {
        return None;
    }
    // SAFETY: plain call.
    if window_pid(hwnd)? == unsafe { GetCurrentProcessId() } {
        return Some(false);
    }
    static MESSAGE: OnceLock<u32> = OnceLock::new();
    let message = *MESSAGE.get_or_init(|| {
        let name = wide("SEXTANT_UIPI_PROBE");
        // SAFETY: NUL-terminated name.
        unsafe { RegisterWindowMessageW(name.as_ptr()) }
    });
    if message == 0 {
        return None;
    }
    // SAFETY: posting a registered message with no payload to any window is allowed.
    unsafe {
        SetLastError(0);
        if PostMessageW(hwnd, message, 0, 0) != 0 {
            return Some(false);
        }
        Some(GetLastError() == ERROR_ACCESS_DENIED)
    }
}

/// [`uipi_blocks`] for the foreground window.
pub(crate) fn foreground_uipi_blocks() -> Option<bool> {
    // SAFETY: plain call.
    uipi_blocks(unsafe { GetForegroundWindow() })
}

/// A message-only window (`HWND_MESSAGE` parent) owned by the calling
/// thread: invisible, never enumerated, and able to receive messages such
/// as `WM_CLIPBOARDUPDATE`. Destroyed on drop, which must happen on the
/// same thread.
pub(crate) struct MessageWindow(HWND);

impl MessageWindow {
    pub(crate) fn create() -> Result<MessageWindow> {
        static CLASS: OnceLock<std::result::Result<Vec<u16>, String>> = OnceLock::new();
        let class = CLASS
            .get_or_init(|| {
                let name = wide("SextantMessageWindow");
                // SAFETY: plain call; null for the executable's own module.
                let instance = unsafe { GetModuleHandleW(std::ptr::null()) };
                // SAFETY: WNDCLASSW is plain data; zero is a valid "none" for every field.
                let mut class: WNDCLASSW = unsafe { std::mem::zeroed() };
                class.lpfnWndProc = Some(DefWindowProcW);
                class.hInstance = instance;
                class.lpszClassName = name.as_ptr();
                // SAFETY: the class structure and its name outlive the call
                // (the name is kept in the OnceLock afterwards).
                if unsafe { RegisterClassW(&class) } == 0 {
                    return Err(os_error("RegisterClassW").to_string());
                }
                Ok(name)
            })
            .as_ref()
            .map_err(|err| Error::Io(std::io::Error::other(err.clone())))?;
        // SAFETY: registered class; HWND_MESSAGE makes it message-only.
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                class.as_ptr(),
                std::ptr::null(),
                0,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                std::ptr::null_mut(),
                GetModuleHandleW(std::ptr::null()),
                std::ptr::null(),
            )
        };
        if hwnd.is_null() {
            return Err(os_error("CreateWindowExW(HWND_MESSAGE)"));
        }
        Ok(MessageWindow(hwnd))
    }

    pub(crate) fn hwnd(&self) -> HWND {
        self.0
    }
}

impl Drop for MessageWindow {
    fn drop(&mut self) {
        // SAFETY: a window this thread created.
        unsafe { DestroyWindow(self.0) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wide_strings_round_trip() {
        let w = wide("Path of Exile 2 — ü");
        assert_eq!(w.last(), Some(&0));
        assert_eq!(from_wide(&w), "Path of Exile 2 — ü");
        assert_eq!(from_wide(&[0x41, 0, 0x42]), "A");
        assert_eq!(file_name(r"C:\Games\PathOfExile_x64Steam.exe"), "PathOfExile_x64Steam.exe");
        assert_eq!(file_name("PathOfExile.exe"), "PathOfExile.exe");
    }

    #[test]
    fn timeouts_round_up_and_cap() {
        assert_eq!(millis(None), INFINITE);
        assert_eq!(millis(Some(Duration::from_micros(1))), 1);
        assert_eq!(millis(Some(Duration::from_millis(5))), 5);
        assert_eq!(millis(Some(Duration::from_secs(u64::MAX / 2))), INFINITE - 1);
    }

    #[test]
    fn this_process_is_never_blocked_by_itself() {
        assert_eq!(uipi_blocks(std::ptr::null_mut()), None);
        assert!(self_is_elevated().is_some());
    }
}
