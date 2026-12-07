//! Following `Client.txt` as the game appends to it.

use crate::event::{LogEvent, parse_line};
use sextant_core::game::Game;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::JoinHandle;
use std::time::Duration;

/// Where to start reading an existing file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartAt {
    /// Only lines appended from now on (normal operation).
    End,
    /// The whole file (useful to rebuild session statistics).
    Beginning,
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
    file: Option<File>,
    inode: u64,
    pos: u64,
    partial: Vec<u8>,
    overflow: bool,
    start: StartAt,
}

impl TailReader {
    /// Creates a reader. A missing file is fine: it is picked up (from its beginning)
    /// once it appears.
    pub fn new(path: impl Into<PathBuf>, start: StartAt) -> Self {
        let mut r = Self { path: path.into(), file: None, inode: 0, pos: 0, partial: Vec::new(), overflow: false, start };
        // Position now, so lines appended after construction are never missed.
        if r.open(start == StartAt::End).is_err() {
            // Not there yet: whatever gets created later is new in its entirety.
            r.start = StartAt::Beginning;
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

    fn open(&mut self, at_end: bool) -> io::Result<()> {
        let file = File::open(&self.path)?;
        let meta = file.metadata()?;
        self.inode = meta.ino();
        self.pos = if at_end { meta.len() } else { 0 };
        self.file = Some(file);
        self.partial.clear();
        self.overflow = false;
        Ok(())
    }

    /// Reads every complete line appended since the last call.
    ///
    /// Handles truncation (file shorter than our offset: restart from 0), rotation
    /// (path now points to another inode: reopen from 0) and a file that does not
    /// exist yet. Invalid UTF-8 is replaced lossily. Line endings are stripped.
    pub fn read_new(&mut self) -> io::Result<Vec<String>> {
        let on_disk = match std::fs::metadata(&self.path) {
            Ok(m) => Some(m),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e),
        };
        let Some(on_disk) = on_disk else {
            // Deleted (or not created yet): whatever appears next is read from its start.
            self.file = None;
            self.start = StartAt::Beginning;
            return Ok(Vec::new());
        };
        if self.file.is_none() {
            self.open(self.start == StartAt::End)?;
            self.start = StartAt::Beginning;
        } else if on_disk.ino() != self.inode {
            self.open(false)?;
        } else if on_disk.len() < self.pos {
            self.pos = 0;
            self.partial.clear();
            self.overflow = false;
        }
        let file = self.file.as_mut().expect("file is open");
        file.seek(SeekFrom::Start(self.pos))?;
        let mut lines = Vec::new();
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
        Ok(lines)
    }
}

/// Options of the background tailer.
#[derive(Clone, Copy, Debug)]
pub struct TailerOptions {
    /// Where to start in an existing file.
    pub start: StartAt,
    /// Polling interval; also the fallback when file notifications are unavailable.
    pub poll_interval: Duration,
    /// Use inotify (via `notify`) to wake up immediately on writes.
    pub use_notify: bool,
}

impl Default for TailerOptions {
    fn default() -> Self {
        Self { start: StartAt::End, poll_interval: Duration::from_millis(500), use_notify: true }
    }
}

/// Background thread that follows a log file and sends parsed events over a channel.
/// Dropping it stops the thread.
pub struct LogTailer {
    stop: Arc<AtomicBool>,
    wake: Sender<()>,
    thread: Option<JoinHandle<()>>,
    path: PathBuf,
    game: Game,
}

impl LogTailer {
    /// Starts following `path`. Parsed events arrive on the returned receiver; the
    /// channel closes when the tailer is dropped.
    pub fn spawn(path: impl Into<PathBuf>, game: Game, options: TailerOptions) -> io::Result<(LogTailer, Receiver<LogEvent>)> {
        let path: PathBuf = path.into();
        let (tx, rx) = mpsc::channel();
        let (wake_tx, wake_rx) = mpsc::channel::<()>();
        let stop = Arc::new(AtomicBool::new(false));
        // Open before returning so nothing written after `spawn` is missed.
        let mut reader = TailReader::new(&path, options.start);
        let thread = {
            let stop = stop.clone();
            let wake_tx = wake_tx.clone();
            let watch_path = path.clone();
            std::thread::Builder::new().name(format!("sextant-log-{}", game.short())).spawn(move || {
                // Keep the watcher alive for the lifetime of the thread. Failure to
                // set it up (no inotify, too many watches) just means pure polling.
                let _watcher = if options.use_notify { start_watcher(&watch_path, wake_tx) } else { None };
                while !stop.load(Ordering::Relaxed) {
                    if let Ok(lines) = reader.read_new() {
                        for line in lines {
                            if let Some(ev) = parse_line(&line, game)
                                && tx.send(ev).is_err()
                            {
                                return; // receiver gone
                            }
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
        Ok((LogTailer { stop, wake: wake_tx, thread: Some(thread), path, game }, rx))
    }

    /// The file being followed.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The game whose log this is.
    pub fn game(&self) -> Game {
        self.game
    }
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
}
