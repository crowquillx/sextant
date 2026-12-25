//! The Win32 clipboard.
//!
//! Any process may read and write the Windows clipboard at any time; the
//! only contention is that one process at a time may hold it *open*, so
//! every access retries `OpenClipboard` for a while.
//!
//! * Changes: a message-only window registered with
//!   `AddClipboardFormatListener` receives `WM_CLIPBOARDUPDATE`, which only
//!   wakes the loop; the loop compares `GetClipboardSequenceNumber` with the
//!   last number it read, so a missed or coalesced message (or a failed
//!   listener registration) only costs latency, never a change.
//! * Reading: `CF_UNICODETEXT`, with CR LF turned into LF (what the game's
//!   Ctrl+C produces on Linux through Wine as well).
//! * Writing: `CF_UNICODETEXT` with LF turned into CR LF, plus the three
//!   registered formats with which Windows' clipboard history (Win+V),
//!   cloud clipboard and clipboard monitors are told to leave transient
//!   content alone: `ExcludeClipboardContentFromMonitorProcessing`,
//!   `CanIncludeInClipboardHistory` = 0 and `CanUploadToCloudClipboard` = 0
//!   (documented in Microsoft's "Clipboard Formats" page, section "Cloud
//!   Clipboard and Clipboard History Formats"). Everything Sextant writes is
//!   transient: a chat command it pastes, or the user's previous text being
//!   put back, which is already in the history.

use std::sync::mpsc::{Receiver, TryRecvError};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{GlobalFree, HANDLE, HWND};
use windows_sys::Win32::System::DataExchange::{
    AddClipboardFormatListener, CloseClipboard, CountClipboardFormats, EmptyClipboard,
    GetClipboardData, GetClipboardSequenceNumber, IsClipboardFormatAvailable, OpenClipboard,
    RegisterClipboardFormatW, RemoveClipboardFormatListener, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows_sys::Win32::System::Ole::CF_UNICODETEXT;

use super::text::{from_crlf, to_crlf, truncate_utf8};
use super::{ClipboardContent, ClipboardProtocol, Command, Exit, MAX_TEXT, READ_TIMEOUT, Saved, Session, Shared};
use crate::error::{Error, Result};
use crate::status::BackendState;
use crate::wake::WakerRead;
use crate::win32::{MessageWindow, Woken, os_error, pump_messages, wait_for_messages, wide};

/// How long one access keeps retrying `OpenClipboard` while another
/// process holds the clipboard open.
const OPEN_PATIENCE: Duration = Duration::from_millis(500);
/// How often the sequence number is compared when no message arrives.
const POLL: Duration = Duration::from_millis(250);
/// Retry pace while the clipboard is busy.
const BUSY_RETRY: Duration = Duration::from_millis(10);

/// The clipboard, held open; closed on drop.
struct Open;

impl Open {
    /// Opens the clipboard for `owner` (null: no owner, read only), retrying
    /// for up to `patience`. `None` when it stayed busy.
    fn new(owner: HWND, patience: Duration) -> Option<Open> {
        let deadline = Instant::now() + patience;
        loop {
            // SAFETY: plain call; owner is null or this thread's window.
            if unsafe { OpenClipboard(owner) } != 0 {
                return Some(Open);
            }
            if Instant::now() >= deadline {
                return None;
            }
            std::thread::sleep(BUSY_RETRY);
        }
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        // SAFETY: we opened it.
        unsafe { CloseClipboard() };
    }
}

/// Reads the current content. `None` when the clipboard stayed busy.
fn read(owner: HWND, patience: Duration) -> Option<ClipboardContent> {
    let _open = Open::new(owner, patience)?;
    // SAFETY: the clipboard is open.
    if unsafe { CountClipboardFormats() } == 0 {
        return Some(ClipboardContent::Empty);
    }
    // SAFETY: the clipboard is open.
    if unsafe { IsClipboardFormatAvailable(u32::from(CF_UNICODETEXT)) } == 0 {
        return Some(ClipboardContent::NonText);
    }
    // SAFETY: the clipboard is open; the handle stays owned by the clipboard.
    let handle = unsafe { GetClipboardData(u32::from(CF_UNICODETEXT)) };
    if handle.is_null() {
        // Delayed rendering that failed, or memory trouble: there is no text.
        return Some(ClipboardContent::NonText);
    }
    // SAFETY: CF_UNICODETEXT data is a global memory object; lock, copy, unlock.
    let text = unsafe {
        let units = GlobalSize(handle) / 2;
        let data = GlobalLock(handle).cast::<u16>();
        if data.is_null() {
            return Some(ClipboardContent::NonText);
        }
        let all = std::slice::from_raw_parts(data, units);
        let end = all.iter().position(|u| *u == 0).unwrap_or(all.len());
        // Bound the work before converting: MAX_TEXT bytes are at most MAX_TEXT units.
        let text = String::from_utf16_lossy(&all[..end.min(MAX_TEXT)]);
        GlobalUnlock(handle);
        text
    };
    Some(ClipboardContent::Text(truncate_utf8(from_crlf(&text), MAX_TEXT)))
}

/// The registered formats that keep text out of history, cloud and monitors.
fn exclusion_formats() -> &'static [(u32, Option<u32>)] {
    static FORMATS: OnceLock<Vec<(u32, Option<u32>)>> = OnceLock::new();
    FORMATS.get_or_init(|| {
        [
            // Its presence is the signal; the data does not matter.
            ("ExcludeClipboardContentFromMonitorProcessing", None),
            ("CanIncludeInClipboardHistory", Some(0)),
            ("CanUploadToCloudClipboard", Some(0)),
        ]
        .into_iter()
        .filter_map(|(name, value)| {
            let name = wide(name);
            // SAFETY: NUL-terminated name.
            let id = unsafe { RegisterClipboardFormatW(name.as_ptr()) };
            (id != 0).then_some((id, value))
        })
        .collect()
    })
}

/// Copies `bytes` into a new movable global memory object.
fn global_copy(bytes: &[u8]) -> Result<HANDLE> {
    // SAFETY: plain allocation; at least one byte so that the lock succeeds.
    let memory = unsafe { GlobalAlloc(GMEM_MOVEABLE, bytes.len().max(1)) };
    if memory.is_null() {
        return Err(os_error("GlobalAlloc"));
    }
    // SAFETY: lock, copy within the allocation, unlock.
    unsafe {
        let target = GlobalLock(memory).cast::<u8>();
        if target.is_null() {
            GlobalFree(memory);
            return Err(os_error("GlobalLock"));
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), target, bytes.len());
        GlobalUnlock(memory);
    }
    Ok(memory)
}

/// Hands a global memory object to the clipboard, freeing it on failure.
fn put(format: u32, memory: HANDLE) -> Result<()> {
    // SAFETY: the clipboard is open by the caller and emptied with an owner;
    // on success the system owns `memory`.
    if unsafe { SetClipboardData(format, memory) }.is_null() {
        let err = os_error("SetClipboardData");
        // SAFETY: still ours after a failure.
        unsafe { GlobalFree(memory) };
        return Err(err);
    }
    Ok(())
}

/// Replaces the clipboard with `text` (or empties it). Returns the sequence
/// number the clipboard has with exactly this content.
fn write(owner: HWND, text: Option<&str>) -> Result<u32> {
    let _open = Open::new(owner, OPEN_PATIENCE).ok_or_else(|| {
        Error::Timeout("another program kept the clipboard open".into())
    })?;
    // SAFETY: open with an owner window, so the following SetClipboardData calls succeed.
    if unsafe { EmptyClipboard() } == 0 {
        return Err(os_error("EmptyClipboard"));
    }
    if let Some(text) = text {
        let units: Vec<u16> = to_crlf(text).encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: reinterpreting u16 data as bytes for the copy.
        let bytes = unsafe { std::slice::from_raw_parts(units.as_ptr().cast::<u8>(), units.len() * 2) };
        put(u32::from(CF_UNICODETEXT), global_copy(bytes)?)?;
        for (format, value) in exclusion_formats() {
            let data = value.map(u32::to_ne_bytes).unwrap_or_default();
            // Best effort: a Windows without these formats simply ignores them.
            if let Ok(memory) = global_copy(&data) {
                let _ = put(*format, memory);
            }
        }
    }
    // SAFETY: plain call; while we hold the clipboard open nobody else can change it.
    Ok(unsafe { GetClipboardSequenceNumber() })
}

struct Win32Session {
    shared: Arc<Shared>,
    /// The sequence number whose content has been published.
    seen: u32,
}

/// Reads the current content now (on the caller's thread, without an owner
/// window) so that a connected handle knows it at once.
pub(super) fn connect(shared: &Arc<Shared>) -> Result<Box<dyn Session>> {
    // SAFETY: plain call.
    let seen = unsafe { GetClipboardSequenceNumber() };
    let content = read(std::ptr::null_mut(), OPEN_PATIENCE).ok_or_else(|| {
        Error::unsupported(
            "the Win32 clipboard",
            "another program kept the clipboard open for more than half a second; close \
             clipboard tools that hold it (or restart them) and Sextant retries by itself",
        )
    })?;
    shared.publish(content);
    Ok(Box::new(Win32Session {
        shared: Arc::clone(shared),
        seen,
    }))
}

impl Session for Win32Session {
    fn protocol(&self) -> ClipboardProtocol {
        ClipboardProtocol::Win32
    }

    fn run(mut self: Box<Self>, inbox: &Receiver<Command>, wake: &WakerRead) -> Exit {
        // The window must belong to this (the serving) thread: its messages
        // are delivered here, and it is the clipboard owner when writing.
        let window = match MessageWindow::create() {
            Ok(window) => window,
            Err(err) => return Exit::Failed(err.to_string()),
        };
        let hwnd = window.hwnd();
        // SAFETY: our own window.
        let listening = unsafe { AddClipboardFormatListener(hwnd) } != 0;
        if !listening {
            let mut snapshot = self.shared.lock();
            snapshot.state = BackendState::degraded(format!(
                "clipboard changes are noticed by polling every {} ms ({})",
                POLL.as_millis(),
                os_error("AddClipboardFormatListener")
            ));
        }
        // A change that is being waited for while the clipboard is busy.
        let mut busy_since: Option<Instant> = None;
        let exit = 'serve: loop {
            wake.drain();
            loop {
                match inbox.try_recv() {
                    Ok(Command::SetText(text)) => {
                        // On failure nothing is published, and the waiter times
                        // out with an explanation.
                        if let Ok(sequence) = write(hwnd, Some(&text)) {
                            // Publish exactly what was asked for (not its CR LF
                            // round trip), and do not read it back.
                            self.seen = sequence;
                            busy_since = None;
                            self.shared.publish(ClipboardContent::Text(text));
                        }
                    }
                    // Other formats are not kept on Windows (`Clipboard::save` reads none): of
                    // data to restore, the text is written.
                    Ok(Command::SetData(data)) => {
                        let text = ["text/plain;charset=utf-8", "UTF8_STRING", "text/plain"]
                            .iter()
                            .find_map(|name| data.get(name))
                            .map(|bytes| String::from_utf8_lossy(bytes).into_owned());
                        if let Some(text) = text
                            && let Ok(sequence) = write(hwnd, Some(&text))
                        {
                            self.seen = sequence;
                            busy_since = None;
                            self.shared.publish(ClipboardContent::Text(text));
                        }
                    }
                    Ok(Command::Save(answer)) => {
                        let _ = answer.send(Saved::Plain);
                    }
                    Ok(Command::SaveStart(asked, answer)) => {
                        let _ = (answer.send(Saved::Plain), asked.send(()));
                    }
                    Ok(Command::Clear) => {
                        if let Ok(sequence) = write(hwnd, None) {
                            self.seen = sequence;
                            busy_since = None;
                            self.shared.publish(ClipboardContent::Empty);
                        }
                    }
                    Ok(Command::Stop) | Err(TryRecvError::Disconnected) => break 'serve Exit::Stop,
                    Err(TryRecvError::Empty) => break,
                }
            }
            // SAFETY: plain call.
            let sequence = unsafe { GetClipboardSequenceNumber() };
            if sequence != self.seen {
                let started = *busy_since.get_or_insert_with(Instant::now);
                match read(hwnd, Duration::ZERO) {
                    Some(content) => {
                        self.seen = sequence;
                        busy_since = None;
                        self.shared.publish(content);
                    }
                    None if started.elapsed() > READ_TIMEOUT => {
                        // Like a selection owner that never answers on Linux.
                        self.seen = sequence;
                        busy_since = None;
                        self.shared.publish(ClipboardContent::NonText);
                    }
                    // Readers wait while the content is unknown.
                    None => self.shared.pending(),
                }
            }
            let timeout = if busy_since.is_some() { BUSY_RETRY } else { POLL };
            match wait_for_messages(Some(wake), Some(timeout)) {
                Ok(Woken::Messages) => {
                    if !pump_messages() {
                        break 'serve Exit::Failed("the clipboard thread received WM_QUIT".into());
                    }
                }
                Ok(Woken::Waker | Woken::Timeout) => {}
                Err(err) => break 'serve Exit::Failed(err.to_string()),
            }
        };
        if listening {
            // SAFETY: registered above on this window.
            unsafe { RemoveClipboardFormatListener(hwnd) };
        }
        drop(window);
        exit
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clipboard::Clipboard;

    /// Needs an interactive Windows session; leaves the clipboard as it found it.
    #[test]
    fn round_trip_and_change_detection() {
        let clipboard = Clipboard::connect().unwrap();
        assert_eq!(clipboard.protocol(), Some(ClipboardProtocol::Win32));
        clipboard.with_restored(|cb| {
            cb.set_text("Rarity: Rare\nSextant test").unwrap();
            assert_eq!(cb.get_text().unwrap().as_deref(), Some("Rarity: Rare\nSextant test"));
            let mark = cb.mark();
            // Another writer (here: a second handle) is seen as a change.
            let other = Clipboard::connect().unwrap();
            other.set_text("second").unwrap();
            let seen = cb.wait_for_change_since(mark, Duration::from_secs(2), |t| t == "second");
            assert_eq!(seen.as_deref(), Some("second"));
            cb.clear().unwrap();
            assert_eq!(cb.content().unwrap(), ClipboardContent::Empty);
        });
    }

    #[test]
    fn exclusion_formats_register() {
        assert_eq!(exclusion_formats().len(), 3);
    }
}
