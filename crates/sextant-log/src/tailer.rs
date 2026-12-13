//! Following `Client.txt` as the game appends to it.
//!
//! On Unix the reader keeps the file open between polls and recognises a replaced file by
//! its inode. On Windows it opens the file for each poll with full sharing
//! (`FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE`) and closes it again, so the
//! game can always keep writing, rename or delete its log while Sextant follows it (an
//! open handle would otherwise keep a deleted file "delete pending" and stop the game
//! from creating a new one under the same name). A replaced file is recognised by its
//! volume serial number and 128-bit file id, which, unlike the creation time, are not
//! inherited through NTFS file-name tunnelling.

use crate::event::{LogEvent, LogTime, line_time, parse_line};
use sextant_core::game::Game;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime};

/// Where to start reading an existing file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartAt {
    /// Only lines appended from now on (normal operation).
    End,
    /// The whole file (useful to rebuild session statistics).
    Beginning,
    /// The last so many bytes of the file, from the first complete line in that range, and
    /// everything appended afterwards. This is how the trackers are rebuilt at start-up
    /// (`replay`) without reading a log of several hundred megabytes: 4 MiB cover many
    /// hours of play.
    LastBytes(u64),
}

/// Longest line kept in memory; longer garbage is dropped up to the next newline.
const MAX_LINE: usize = 64 * 1024;
/// Read chunk size.
const CHUNK: usize = 64 * 1024;

/// Incremental reader of new complete lines. Synchronous and deterministic; the
/// background [`LogTailer`] drives it, tests call it directly.
#[derive(Debug)]
pub struct TailReader {
    path: PathBuf,
    /// The open file between polls (Unix only; on Windows the file is opened per poll).
    file: Option<File>,
    /// Whether a file is being followed (it existed at the last poll).
    open: bool,
    id: FileId,
    pos: u64,
    partial: Vec<u8>,
    overflow: bool,
    start: StartAt,
    rotated: bool,
}

impl TailReader {
    /// Creates a reader. A missing file is fine: it is picked up (from its beginning)
    /// once it appears.
    pub fn new(path: impl Into<PathBuf>, start: StartAt) -> Self {
        let mut r = Self { path: path.into(), file: None, open: false, id: FileId::default(), pos: 0, partial: Vec::new(), overflow: false, start, rotated: false };
        // Position now, so lines appended after construction are never missed.
        match probe(&r.path) {
            Ok(Some(found)) => {
                // There but not readable yet (permissions, a Windows sharing lock): it is
                // opened where asked once it can be, not read whole as if it were new.
                let _ = r.open(start, found);
            }
            // Not there yet: whatever gets created later is new in its entirety.
            Ok(None) => r.start = StartAt::Beginning,
            Err(_) => {}
        }
        r
    }

    /// The file being followed.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Current byte offset in the file.
    pub fn position(&self) -> u64 {
        self.pos
    }

    /// Whether the file is currently open (it exists and could be read).
    pub fn is_open(&self) -> bool {
        self.open
    }

    /// `true` once after the file was replaced, truncated or deleted (the reader started
    /// over from the beginning of the new content).
    pub fn take_rotated(&mut self) -> bool {
        std::mem::take(&mut self.rotated)
    }

    fn open(&mut self, start: StartAt, found: Probe) -> io::Result<()> {
        fn byte_at(path: &Path, at: u64) -> Option<u8> {
            let mut f = File::open(path).ok()?;
            f.seek(SeekFrom::Start(at)).ok()?;
            let mut b = [0u8; 1];
            f.read_exact(&mut b).ok()?;
            Some(b[0])
        }
        // Unix: keep a handle; the identity comes from the path's metadata, as before.
        #[cfg(not(windows))]
        let file = Some(File::open(&self.path)?);
        #[cfg(windows)]
        let file = None;
        self.id = found.id;
        self.partial.clear();
        self.overflow = false;
        self.pos = match start {
            StartAt::End => found.len,
            StartAt::Beginning => 0,
            StartAt::LastBytes(n) => {
                let pos = found.len.saturating_sub(n);
                // Mid-file the first bytes are the rest of a line: drop up to the newline. Not
                // when the cut falls just after one: then they are a whole line.
                self.overflow = pos > 0 && byte_at(&self.path, pos - 1) != Some(b'\n');
                pos
            }
        };
        self.file = file;
        self.open = true;
        Ok(())
    }

    /// Reads every complete line appended since the last call.
    ///
    /// Handles truncation (file shorter than our offset: restart from 0), rotation
    /// (path now points to another inode: reopen from 0) and a file that does not
    /// exist yet. Invalid UTF-8 is replaced lossily. Line endings are stripped.
    pub fn read_new(&mut self) -> io::Result<Vec<String>> {
        let mut lines = Vec::new();
        let Some(mut on_disk) = probe(&self.path)? else {
            // Deleted (or not created yet): whatever appears next is read from its start. What
            // was written to the old file before it went is still read through the kept handle.
            if let Some(mut old) = self.file.take() {
                let _ = self.read_from(&mut old, &mut lines);
            }
            if std::mem::take(&mut self.open) {
                self.rotated = true;
            }
            self.start = StartAt::Beginning;
            return Ok(lines);
        };
        let len = on_disk.len;
        let id = on_disk.id;
        if !self.open {
            self.open(self.start, on_disk.take())?;
            self.start = StartAt::Beginning;
        } else if id != self.id {
            // Replaced: first the rest of the old file, which the kept handle still reads.
            if let Some(mut old) = self.file.take() {
                let _ = self.read_from(&mut old, &mut lines);
            }
            self.open(StartAt::Beginning, on_disk.take())?;
            self.rotated = true;
        } else if len < self.pos {
            self.rotated = true;
            self.pos = 0;
            self.partial.clear();
            self.overflow = false;
        }
        // Windows: read through the handle of this poll (closed when `on_disk` drops).
        let mut file = match (self.file.take(), on_disk.file.take()) {
            (Some(kept), _) => (kept, true),
            (None, Some(polled)) => (polled, false),
            (None, None) => return Err(io::Error::other("the log file is not open")),
        };
        let read = self.read_from(&mut file.0, &mut lines);
        if file.1 {
            self.file = Some(file.0);
        }
        // Lines read before a failing read are not lost: the position is past them already.
        match read {
            Err(e) if lines.is_empty() => Err(e),
            _ => Ok(lines),
        }
    }

    /// Reads `file` from the current position to its end, adding each complete line.
    fn read_from(&mut self, file: &mut File, lines: &mut Vec<String>) -> io::Result<()> {
        file.seek(SeekFrom::Start(self.pos))?;
        let mut buf = vec![0u8; CHUNK];
        loop {
            let n = file.read(&mut buf)?;
            if n == 0 {
                break;
            }
            self.pos += n as u64;
            for &b in &buf[..n] {
                if b == b'\n' {
                    if !self.overflow {
                        let mut line = String::from_utf8_lossy(&self.partial).into_owned();
                        if line.ends_with('\r') {
                            line.pop();
                        }
                        if !line.is_empty() {
                            lines.push(line);
                        }
                    }
                    self.partial.clear();
                    self.overflow = false;
                } else if self.partial.len() < MAX_LINE {
                    self.partial.push(b);
                } else {
                    self.overflow = true;
                }
            }
        }
        Ok(())
    }
}

/// Options of the background tailer.
#[derive(Clone, Copy, Debug)]
pub struct TailerOptions {
    /// Where to start in an existing file.
    pub start: StartAt,
    /// Polling interval; also the fallback when file notifications are unavailable.
    pub poll_interval: Duration,
    /// Use file notifications (via `notify`: inotify on Linux, `ReadDirectoryChangesW` on
    /// Windows) to wake up immediately on writes. On Windows NTFS may report the size change
    /// of a file that another process keeps open late, so polling stays the safety net there.
    pub use_notify: bool,
}

impl Default for TailerOptions {
    fn default() -> Self {
        Self { start: StartAt::End, poll_interval: Duration::from_millis(500), use_notify: true }
    }
}

/// What the background tailer reports ([`LogTailer::spawn_with`]).
#[derive(Clone, Debug, PartialEq)]
pub enum TailMessage {
    /// A parsed log line.
    Event(LogEvent),
    /// Everything that was in the file when the tailer started has been delivered; events
    /// from here on are live. Sent once (also when the file does not exist yet).
    CaughtUp,
    /// Reading failed (permissions, I/O error). Sent when the error text changes, not on
    /// every poll; [`LogTailer::status`] has the current state.
    Error(String),
    /// The file was replaced, truncated or deleted and is read from its start again.
    Rotated,
}

/// Health of a tailer, for a settings page or tray tooltip ([`LogTailer::status`]).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TailStatus {
    /// The file being followed.
    pub path: PathBuf,
    /// The file exists and is open.
    pub open: bool,
    /// Byte offset read up to.
    pub position: u64,
    /// The last read error; `None` after a successful read.
    pub last_error: Option<String>,
    /// When the file was last read successfully.
    pub last_read: Option<SystemTime>,
    /// When new lines were last found.
    pub last_new_data: Option<SystemTime>,
    /// Timestamp of the newest log line seen (parsed or not).
    pub last_line_time: Option<LogTime>,
    /// Complete lines read.
    pub lines: u64,
    /// Lines that became events.
    pub events: u64,
    /// The initial backlog has been delivered.
    pub caught_up: bool,
    /// File-change notifications are active (otherwise the file is polled).
    pub notify: bool,
    /// Times the file was replaced or truncated.
    pub rotations: u32,
}

/// Background thread that follows a log file and sends parsed events over a channel.
/// Dropping it stops the thread.
pub struct LogTailer {
    stop: Arc<AtomicBool>,
    wake: Sender<()>,
    thread: Option<JoinHandle<()>>,
    path: PathBuf,
    game: Game,
    status: Arc<Mutex<TailStatus>>,
}

impl LogTailer {
    /// Starts following `path`. Parsed events arrive on the returned receiver; the
    /// channel closes when the tailer is dropped. Read errors are not sent on this
    /// channel: see [`LogTailer::status`], or use [`LogTailer::spawn_with`].
    pub fn spawn(path: impl Into<PathBuf>, game: Game, options: TailerOptions) -> io::Result<(LogTailer, Receiver<LogEvent>)> {
        let (tx, rx) = mpsc::channel();
        let tailer = Self::start(path.into(), game, options, move |msg| match msg {
            TailMessage::Event(ev) => tx.send(ev).is_ok(),
            _ => true,
        })?;
        Ok((tailer, rx))
    }

    /// Like [`LogTailer::spawn`], but the channel also carries read errors, rotations and
    /// the end of the initial backlog ([`TailMessage`]).
    pub fn spawn_with(path: impl Into<PathBuf>, game: Game, options: TailerOptions) -> io::Result<(LogTailer, Receiver<TailMessage>)> {
        let (tx, rx) = mpsc::channel();
        let tailer = Self::start(path.into(), game, options, move |msg| tx.send(msg).is_ok())?;
        Ok((tailer, rx))
    }

    fn start(path: PathBuf, game: Game, options: TailerOptions, mut emit: impl FnMut(TailMessage) -> bool + Send + 'static) -> io::Result<LogTailer> {
        let (wake_tx, wake_rx) = mpsc::channel::<()>();
        let stop = Arc::new(AtomicBool::new(false));
        // Open before returning so nothing written after `spawn` is missed.
        let mut reader = TailReader::new(&path, options.start);
        // Whether the file is there is known now, not only after the thread's first read: a
        // status taken in between must not say the game has not created it yet.
        let status = Arc::new(Mutex::new(TailStatus { path: path.clone(), open: reader.is_open(), position: reader.position(), ..TailStatus::default() }));
        let thread = {
            let stop = stop.clone();
            let wake_tx = wake_tx.clone();
            let watch_path = path.clone();
            let status = status.clone();
            std::thread::Builder::new().name(format!("sextant-log-{}", game.short())).spawn(move || {
                // Keep the watcher alive for the lifetime of the thread. Failure to
                // set it up (no inotify, too many watches) just means pure polling.
                let _watcher = if options.use_notify { start_watcher(&watch_path, wake_tx) } else { None };
                status.lock().unwrap_or_else(|e| e.into_inner()).notify = _watcher.is_some();
                let mut caught_up = false;
                let mut last_error: Option<String> = None;
                while !stop.load(Ordering::Relaxed) {
                    let result = reader.read_new();
                    let rotated = reader.take_rotated();
                    let mut out = Vec::new();
                    {
                        let mut st = status.lock().unwrap_or_else(|e| e.into_inner());
                        st.open = reader.is_open();
                        st.position = reader.position();
                        if rotated {
                            st.rotations += 1;
                            out.push(TailMessage::Rotated);
                        }
                        match result {
                            Ok(lines) => {
                                let now = SystemTime::now();
                                st.last_read = Some(now);
                                st.last_error = None;
                                last_error = None;
                                // The backlog read at start was written before Sextant
                                // started: it is not the game writing now.
                                if !lines.is_empty() && caught_up {
                                    st.last_new_data = Some(now);
                                }
                                for line in lines {
                                    st.lines += 1;
                                    if let Some(time) = line_time(&line) {
                                        st.last_line_time = Some(time);
                                    }
                                    if let Some(ev) = parse_line(&line, game) {
                                        st.events += 1;
                                        out.push(TailMessage::Event(ev));
                                    }
                                }
                                if !caught_up {
                                    caught_up = true;
                                    st.caught_up = true;
                                    out.push(TailMessage::CaughtUp);
                                }
                            }
                            Err(e) => {
                                let text = e.to_string();
                                st.last_error = Some(text.clone());
                                if last_error.as_deref() != Some(text.as_str()) {
                                    last_error = Some(text.clone());
                                    out.push(TailMessage::Error(text));
                                }
                            }
                        }
                    }
                    for msg in out {
                        if !emit(msg) {
                            return; // receiver gone
                        }
                    }
                    match wake_rx.recv_timeout(options.poll_interval) {
                        Ok(()) => while wake_rx.try_recv().is_ok() {}, // coalesce bursts
                        Err(RecvTimeoutError::Timeout) => {}
                        Err(RecvTimeoutError::Disconnected) => return,
                    }
                }
            })?
        };
        Ok(LogTailer { stop, wake: wake_tx, thread: Some(thread), path, game, status })
    }

    /// The file being followed.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The game whose log this is.
    pub fn game(&self) -> Game {
        self.game
    }

    /// Current health: whether the file is open, the last read error, how far it has read.
    pub fn status(&self) -> TailStatus {
        self.status.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

/// Reads and parses a log file once, from `start` to its current end: the events to hand
/// to the trackers' `replay` functions at start-up. Use [`StartAt::LastBytes`] for a big log.
pub fn read_events(path: impl AsRef<Path>, game: Game, start: StartAt) -> io::Result<Vec<LogEvent>> {
    // Unlike the tailer, a missing file is an error here: there is nothing to replay.
    std::fs::metadata(path.as_ref())?;
    let mut reader = TailReader::new(path.as_ref(), start);
    Ok(reader.read_new()?.iter().filter_map(|line| parse_line(line, game)).collect())
}

impl Drop for LogTailer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.wake.send(());
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn start_watcher(path: &Path, wake: Sender<()>) -> Option<notify::RecommendedWatcher> {
    use notify::Watcher;
    // Watch the directory rather than the file so rotation and late creation are seen.
    let dir = path.parent().filter(|p| p.is_dir())?;
    let name = path.file_name()?.to_os_string();
    let mut watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
        if let Ok(ev) = res
            && (ev.paths.is_empty() || ev.paths.iter().any(|p| p.file_name() == Some(name.as_os_str())))
        {
            let _ = wake.send(());
        }
    })
    .ok()?;
    watcher.watch(dir, notify::RecursiveMode::NonRecursive).ok()?;
    Some(watcher)
}

/// Identity of a file on its volume: the inode on Unix; the volume serial number and the
/// 128-bit file id on Windows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct FileId(u64, u128);

/// What one poll found at the log path.
struct Probe {
    id: FileId,
    len: u64,
    /// Windows: the handle this poll reads through; dropped (closed) after the poll.
    #[cfg_attr(not(windows), allow(dead_code))]
    file: Option<File>,
}

impl Probe {
    /// The identity and length only (the handle stays with the caller for reading).
    fn take(&mut self) -> Probe {
        Probe { id: self.id, len: self.len, file: None }
    }
}

/// Looks at the path: `Ok(None)` when nothing is there.
#[cfg(not(windows))]
fn probe(path: &Path) -> io::Result<Option<Probe>> {
    use std::os::unix::fs::MetadataExt;
    match std::fs::metadata(path) {
        Ok(m) => Ok(Some(Probe { id: FileId(0, u128::from(m.ino())), len: m.len(), file: None })),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// Looks at the path: `Ok(None)` when nothing is there. Opens the file with full sharing so
/// the game's own handle (which writes) is never refused and it can rename or delete the
/// file while we hold ours; the handle is returned for this poll's read only.
#[cfg(windows)]
fn probe(path: &Path) -> io::Result<Option<Probe>> {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_ID_INFO, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FileIdInfo, GetFileInformationByHandle,
        GetFileInformationByHandleEx,
    };
    let file = match std::fs::OpenOptions::new().read(true).share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE).open(path) {
        Ok(f) => f,
        // ERROR_FILE_NOT_FOUND and ERROR_PATH_NOT_FOUND (no `logs` folder yet) map to NotFound.
        // A file the game is deleting ("delete pending") gives ERROR_ACCESS_DENIED for a
        // moment: that surfaces as one transient read error, then the new file is picked up.
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(io::Error::other("the log path is not a regular file"));
    }
    let handle = file.as_raw_handle() as HANDLE;
    let mut info = FILE_ID_INFO::default();
    // SAFETY: `handle` is a live file handle owned by `file`; `info` is a correctly sized
    // FILE_ID_INFO buffer for the FileIdInfo class.
    let ok = unsafe { GetFileInformationByHandleEx(handle, FileIdInfo, (&raw mut info).cast(), std::mem::size_of::<FILE_ID_INFO>() as u32) };
    let id = if ok != 0 {
        FileId(info.VolumeSerialNumber, u128::from_le_bytes(info.FileId.Identifier))
    } else {
        // FileIdInfo is missing on some file systems (FAT, some network redirectors):
        // fall back to the 64-bit index.
        let mut bh = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: as above, with a BY_HANDLE_FILE_INFORMATION buffer.
        if unsafe { GetFileInformationByHandle(handle, &mut bh) } == 0 {
            return Err(io::Error::last_os_error());
        }
        FileId(u64::from(bh.dwVolumeSerialNumber), (u128::from(bh.nFileIndexHigh) << 32) | u128::from(bh.nFileIndexLow))
    };
    Ok(Some(Probe { id, len: meta.len(), file: Some(file) }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::EventKind;
    use std::fs::OpenOptions;
    use std::io::Write;

    fn append(path: &Path, data: &[u8]) {
        let mut f = OpenOptions::new().create(true).append(true).open(path).unwrap();
        f.write_all(data).unwrap();
        f.flush().unwrap();
    }

    fn line(n: u32, payload: &str) -> String {
        format!("2024/12/07 12:00:{n:02} 1 cff945b9 [INFO Client 1] {payload}\r\n")
    }

    #[test]
    fn starts_at_end_and_reads_only_new_lines() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Client.txt");
        append(&path, b"old line 1\r\nold line 2\r\n");
        let mut r = TailReader::new(&path, StartAt::End);
        assert!(r.read_new().unwrap().is_empty());
        append(&path, b"new 1\r\nnew 2\n\r\npartial");
        assert_eq!(r.read_new().unwrap(), vec!["new 1", "new 2"]);
        // The partial line is completed later.
        append(&path, b" line\r\n");
        assert_eq!(r.read_new().unwrap(), vec!["partial line"]);
        assert!(r.read_new().unwrap().is_empty());
        assert_eq!(r.position(), std::fs::metadata(&path).unwrap().len());
    }

    #[test]
    fn can_start_from_beginning() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Client.txt");
        append(&path, b"a\nb\n");
        let mut r = TailReader::new(&path, StartAt::Beginning);
        assert_eq!(r.read_new().unwrap(), vec!["a", "b"]);
    }

    #[test]
    fn survives_truncation() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Client.txt");
        append(&path, b"one\ntwo\nthree\n");
        let mut r = TailReader::new(&path, StartAt::End);
        std::fs::write(&path, b"fresh\n").unwrap(); // truncates in place
        assert_eq!(r.read_new().unwrap(), vec!["fresh"]);
        append(&path, b"more\n");
        assert_eq!(r.read_new().unwrap(), vec!["more"]);
    }

    #[test]
    fn survives_rotation_and_deletion() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Client.txt");
        append(&path, b"one\n");
        let mut r = TailReader::new(&path, StartAt::End);
        append(&path, b"two\n");
        assert_eq!(r.read_new().unwrap(), vec!["two"]);
        // Rotate: the old file is renamed and a new, *longer* one takes its place.
        std::fs::rename(&path, dir.path().join("Client.old.txt")).unwrap();
        append(&path, b"a long first line in the new file\nsecond\n");
        assert_eq!(r.read_new().unwrap(), vec!["a long first line in the new file", "second"]);
        // Delete, poll while missing, recreate.
        std::fs::remove_file(&path).unwrap();
        assert!(r.read_new().unwrap().is_empty());
        append(&path, b"reborn\n");
        assert_eq!(r.read_new().unwrap(), vec!["reborn"]);
    }

    /// On Unix the old file stays readable through the kept handle: what the game wrote to it
    /// between the last poll and its replacement or removal is not lost.
    #[cfg(unix)]
    #[test]
    fn the_last_lines_of_a_replaced_or_deleted_file_are_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Client.txt");
        append(&path, b"one\n");
        let mut r = TailReader::new(&path, StartAt::End);
        append(&path, b"whisper before the swap\n");
        std::fs::rename(&path, dir.path().join("Client.old.txt")).unwrap();
        append(&path, b"new file\n");
        assert_eq!(r.read_new().unwrap(), vec!["whisper before the swap", "new file"]);
        append(&path, b"last words\n");
        std::fs::remove_file(&path).unwrap();
        assert_eq!(r.read_new().unwrap(), vec!["last words"]);
        append(&path, b"reborn\n");
        assert_eq!(r.read_new().unwrap(), vec!["reborn"]);
    }

    /// A log that is there but cannot be read yet is opened where asked once it can be.
    #[cfg(unix)]
    #[test]
    fn an_unreadable_log_is_not_read_whole_later() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Client.txt");
        append(&path, b"old 1\nold 2\n");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::File::open(&path).is_ok() {
            return; // root reads anything
        }
        let mut r = TailReader::new(&path, StartAt::End);
        assert!(r.read_new().is_err());
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(r.read_new().unwrap().is_empty(), "the old lines are not news");
        append(&path, b"new\n");
        assert_eq!(r.read_new().unwrap(), vec!["new"]);
    }

    #[test]
    fn missing_file_is_read_from_start_once_created() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("logs").join("Client.txt");
        let mut r = TailReader::new(&path, StartAt::End);
        assert!(r.read_new().unwrap().is_empty());
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        append(&path, b"first ever line\n");
        assert_eq!(r.read_new().unwrap(), vec!["first ever line"]);
    }

    #[test]
    fn invalid_utf8_is_lossy_and_huge_lines_are_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Client.txt");
        let mut r = TailReader::new(&path, StartAt::End);
        append(&path, b"caf\xff latte\n");
        assert_eq!(r.read_new().unwrap(), vec!["caf\u{fffd} latte"]);
        let mut big = vec![b'x'; MAX_LINE * 3];
        big.push(b'\n');
        append(&path, &big);
        append(&path, b"after\n");
        assert_eq!(r.read_new().unwrap(), vec!["after"]);
    }

    #[test]
    fn large_existing_file_is_not_read_when_starting_at_end() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Client.txt");
        let chunk = line(1, ": You have entered The Coast.").repeat(20_000); // ~1.5 MB
        append(&path, chunk.as_bytes());
        let mut r = TailReader::new(&path, StartAt::End);
        assert_eq!(r.position(), chunk.len() as u64);
        append(&path, line(2, ": Trade accepted.").as_bytes());
        assert_eq!(r.read_new().unwrap().len(), 1);
    }

    fn collect(rx: &Receiver<LogEvent>, n: usize) -> Vec<EventKind> {
        (0..n).map(|_| rx.recv_timeout(Duration::from_secs(10)).expect("event").kind).collect()
    }

    fn tailer_delivers(use_notify: bool) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Client.txt");
        append(&path, line(0, ": You have entered Old Zone.").as_bytes());
        let opts = TailerOptions { start: StartAt::End, poll_interval: Duration::from_millis(20), use_notify };
        let (tailer, rx) = LogTailer::spawn(&path, Game::Poe2, opts).unwrap();
        assert_eq!(tailer.game(), Game::Poe2);
        append(&path, line(1, ": You have entered The Coast.").as_bytes());
        append(&path, b"2024/12/07 12:00:02 1 abc [DEBUG Client 1] some noise\r\n");
        append(&path, line(3, "@From Buyer: hi").as_bytes());
        let got = collect(&rx, 2);
        assert_eq!(got[0], EventKind::AreaEntered { area: "The Coast".into() });
        assert!(matches!(&got[1], EventKind::WhisperFrom { player, .. } if player == "Buyer"));
        // Truncation while running.
        std::fs::write(&path, line(4, ": Trade accepted.")).unwrap();
        assert_eq!(collect(&rx, 1), vec![EventKind::TradeAccepted]);
        drop(tailer);
        // Thread stopped: the channel is closed.
        assert!(rx.recv_timeout(Duration::from_secs(5)).is_err());
    }

    #[test]
    fn background_tailer_with_polling() {
        tailer_delivers(false);
    }

    #[test]
    fn background_tailer_with_notify() {
        tailer_delivers(true);
    }

    #[test]
    fn last_bytes_starts_at_a_line_boundary() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Client.txt");
        append(&path, b"first line\r\nsecond line\r\nthird line\r\n");
        // 15 bytes back lands inside "second line": only the complete third line is read.
        let mut r = TailReader::new(&path, StartAt::LastBytes(15));
        assert_eq!(r.read_new().unwrap(), vec!["third line"]);
        append(&path, b"fourth\n");
        assert_eq!(r.read_new().unwrap(), vec!["fourth"]);
        // Exactly at the start of a line: that line is whole and kept.
        let mut r = TailReader::new(&path, StartAt::LastBytes(19));
        assert_eq!(r.read_new().unwrap(), vec!["third line", "fourth"]);
        // More than the file holds: everything.
        let mut r = TailReader::new(&path, StartAt::LastBytes(1 << 20));
        assert_eq!(r.read_new().unwrap().len(), 4);
        assert!(!r.take_rotated());
        // Truncation is reported once.
        std::fs::write(&path, b"new\n").unwrap();
        assert_eq!(r.read_new().unwrap(), vec!["new"]);
        assert!(r.take_rotated() && !r.take_rotated());
    }

    #[test]
    fn an_old_log_is_open_from_the_start_and_its_backlog_is_not_news() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Client.txt");
        append(&path, line(1, ": You have entered The Coast.").as_bytes());
        let options = TailerOptions { start: StartAt::LastBytes(1 << 20), poll_interval: Duration::from_millis(10), use_notify: false };
        let (tailer, rx) = LogTailer::spawn_with(&path, Game::Poe1, options).unwrap();
        // Before the reading thread has run: the file exists, so it is not "not created yet".
        assert!(tailer.status().open);
        let wait = Duration::from_secs(10);
        while rx.recv_timeout(wait).unwrap() != TailMessage::CaughtUp {}
        let st = tailer.status();
        assert!(st.open && st.caught_up);
        assert_eq!(st.last_new_data, None, "lines written before Sextant started are not the game writing now");
        // A line written now is.
        append(&path, line(2, ": Trade accepted.").as_bytes());
        assert!(matches!(rx.recv_timeout(wait).unwrap(), TailMessage::Event(_)));
        assert!(tailer.status().last_new_data.is_some());
    }

    #[test]
    fn tailer_reports_backlog_errors_and_status() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Client.txt");
        append(&path, line(1, ": You have entered The Coast.").as_bytes());
        append(&path, b"not a log line\r\n");
        let options = TailerOptions { start: StartAt::Beginning, poll_interval: Duration::from_millis(10), use_notify: false };
        let (tailer, rx) = LogTailer::spawn_with(&path, Game::Poe1, options).unwrap();
        let wait = Duration::from_secs(10);
        assert!(matches!(rx.recv_timeout(wait).unwrap(), TailMessage::Event(ev) if matches!(ev.kind, EventKind::AreaEntered { .. })));
        assert_eq!(rx.recv_timeout(wait).unwrap(), TailMessage::CaughtUp);
        let st = tailer.status();
        assert!(st.open && st.caught_up && !st.notify && st.last_error.is_none() && st.last_read.is_some());
        assert_eq!((st.lines, st.events, st.path.clone()), (2, 1, path.clone()));
        assert_eq!(st.last_line_time, Some(LogTime::new(2024, 12, 7, 12, 0, 1)));
        assert_eq!(st.position, std::fs::metadata(&path).unwrap().len());

        // A directory in place of the file cannot be read: the error is surfaced once.
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        let mut saw_rotation = false;
        let error = loop {
            match rx.recv_timeout(wait).unwrap() {
                TailMessage::Rotated => saw_rotation = true,
                TailMessage::Error(e) => break e,
                other => panic!("{other:?}"),
            }
        };
        assert!(!error.is_empty());
        assert_eq!(tailer.status().last_error.as_deref(), Some(error.as_str()));
        // Once the file is back it is read from the start and the error clears.
        std::fs::remove_dir(&path).unwrap();
        append(&path, line(2, ": Trade accepted.").as_bytes());
        loop {
            match rx.recv_timeout(wait).unwrap() {
                TailMessage::Event(ev) => {
                    assert_eq!(ev.kind, EventKind::TradeAccepted);
                    break;
                }
                TailMessage::Rotated => saw_rotation = true,
                other => panic!("{other:?}"),
            }
        }
        assert!(saw_rotation);
        let st = tailer.status();
        assert!(st.last_error.is_none() && st.rotations >= 1);

        // One-shot reading for replay.
        let events = read_events(&path, Game::Poe1, StartAt::Beginning).unwrap();
        assert_eq!(events.len(), 1);
        assert!(read_events(dir.path().join("missing.txt"), Game::Poe1, StartAt::Beginning).is_err());
    }
}
