//! Surviving a lost display connection, and keeping what the libraries print.
//!
//! A Wayland protocol error is fatal to the connection, and with it to every window and
//! overlay. libwayland and the UI toolkit report it on stderr only, which nobody reads when
//! Sextant was started from autostart. So stderr is copied into `sextant.log`, the failure is
//! logged, the engine is stopped so it saves its state, and Sextant starts itself again, a
//! few times at most, while the compositor is still there.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Environment variable carrying the Unix times of earlier automatic restarts.
pub const RESTARTS_ENV: &str = "SEXTANT_RESTARTS";
/// Restarts counted within this window…
const RESTART_WINDOW: Duration = Duration::from_secs(600);
/// …and how many of them are allowed before giving up.
const MAX_RESTARTS: usize = 3;

/// Whether the UI stopped because the display connection failed (not because it could not start).
pub fn is_display_failure(error: &str) -> bool {
    error.contains("display connection failed")
}

/// The restart history to hand to the next process, or `None` when Sextant has restarted too
/// often lately and should stay down. `previous` is the variable's value, `now` Unix seconds.
pub fn restart_budget(previous: Option<&str>, now: u64) -> Option<String> {
    let mut recent: Vec<u64> = previous
        .unwrap_or_default()
        .split(',')
        .filter_map(|t| t.trim().parse().ok())
        .filter(|t: &u64| now.saturating_sub(*t) < RESTART_WINDOW.as_secs() && *t <= now)
        .collect();
    if recent.len() >= MAX_RESTARTS {
        return None;
    }
    recent.push(now);
    Some(recent.iter().map(u64::to_string).collect::<Vec<_>>().join(","))
}

pub fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Whether the compositor still accepts connections (the session did not end).
#[cfg(unix)]
pub fn display_reachable() -> bool {
    use std::path::PathBuf;
    if let Some(name) = std::env::var_os("WAYLAND_DISPLAY") {
        let path = PathBuf::from(&name);
        let path = if path.is_absolute() {
            path
        } else {
            match std::env::var_os("XDG_RUNTIME_DIR") {
                Some(dir) => PathBuf::from(dir).join(path),
                None => return false,
            }
        };
        return std::os::unix::net::UnixStream::connect(path).is_ok();
    }
    // X11: the server's socket is enough of a sign of life.
    std::env::var_os("DISPLAY").is_some()
}

#[cfg(not(unix))]
pub fn display_reachable() -> bool {
    false
}

/// Replaces this process with a fresh Sextant. Returns only when that failed.
#[cfg(unix)]
pub fn restart(history: &str) -> std::io::Error {
    use std::os::unix::process::CommandExt;
    restore_stderr();
    let exe = crate::os::current_exe().ok().filter(|exe| exe.exists()).unwrap_or_else(|| "/proc/self/exe".into());
    std::process::Command::new(exe).args(std::env::args_os().skip(1)).env(RESTARTS_ENV, history).exec()
}

#[cfg(not(unix))]
pub fn restart(_: &str) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::Unsupported, "not on this system")
}

#[cfg(unix)]
static ORIGINAL_STDERR: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(-1);

/// Copies everything written to stderr (libwayland, the UI toolkit, panics) into the log file
/// as well, line by line. Sextant's own lines are already in the log and are not doubled.
#[cfg(unix)]
pub fn tee_stderr() {
    use std::io::{BufRead, BufReader, Write};
    use std::os::fd::{FromRawFd, OwnedFd};

    let mut fds = [0; 2];
    // SAFETY: plain POSIX calls on descriptors this function owns.
    unsafe {
        if libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) != 0 {
            return;
        }
        let original = libc::fcntl(2, libc::F_DUPFD_CLOEXEC, 3);
        if original < 0 {
            libc::close(fds[0]);
            libc::close(fds[1]);
            return;
        }
        if libc::dup2(fds[1], 2) < 0 {
            libc::close(fds[0]);
            libc::close(fds[1]);
            libc::close(original);
            return;
        }
        libc::close(fds[1]);
        ORIGINAL_STDERR.store(original, std::sync::atomic::Ordering::SeqCst);
    }
    // SAFETY: the read end is ours alone from here on.
    let read = unsafe { OwnedFd::from_raw_fd(fds[0]) };
    let spawned = std::thread::Builder::new().name("sextant-stderr".into()).spawn(move || {
        let reader = BufReader::new(std::fs::File::from(read));
        for line in reader.split(b'\n') {
            let Ok(line) = line else { break };
            let fd = ORIGINAL_STDERR.load(std::sync::atomic::Ordering::SeqCst);
            if fd >= 0 {
                // SAFETY: `fd` stays open for the life of the process (only `restore_stderr`
                // moves it, and it keeps it open); ManuallyDrop keeps this File from closing it.
                let mut out = std::mem::ManuallyDrop::new(unsafe { std::fs::File::from_raw_fd(fd) });
                let _ = out.write_all(&line);
                let _ = out.write_all(b"\n");
            }
            let text = String::from_utf8_lossy(&line);
            if !text.starts_with("sextant: ") && !text.trim().is_empty() {
                crate::status::append(&format!("[stderr] {}", text.trim_end()));
            }
        }
        // The copy stopped: give stderr back rather than let writers block on a full pipe.
        restore_stderr();
    });
    if spawned.is_err() {
        restore_stderr();
    }
}

#[cfg(not(unix))]
pub fn tee_stderr() {}

/// Points stderr back at where it went before [`tee_stderr`].
#[cfg(unix)]
pub fn restore_stderr() {
    let fd = ORIGINAL_STDERR.load(std::sync::atomic::Ordering::SeqCst);
    if fd >= 0 {
        // SAFETY: duplicating a descriptor we keep open onto stderr.
        unsafe {
            libc::dup2(fd, 2);
        }
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_toolkits_display_failure_is_recognised() {
        assert!(is_display_failure("run: the display connection failed: Invalid argument (os error 22)"));
        assert!(!is_display_failure("event loop: no display"));
    }

    #[test]
    fn restarts_are_limited_to_three_in_ten_minutes() {
        let now = 1_000_000;
        assert_eq!(restart_budget(None, now).as_deref(), Some("1000000"));
        assert_eq!(restart_budget(Some("999900"), now).as_deref(), Some("999900,1000000"));
        assert_eq!(restart_budget(Some("999500,999700,999900"), now), None, "three within ten minutes: stay down");
        assert_eq!(
            restart_budget(Some("990000,999500,999900"), now).as_deref(),
            Some("999500,999900,1000000"),
            "one is older than ten minutes and no longer counts"
        );
        assert_eq!(restart_budget(Some("garbage,,"), now).as_deref(), Some("1000000"));
        assert_eq!(restart_budget(Some("2000000"), now).as_deref(), Some("1000000"), "a time in the future is ignored");
    }
}
