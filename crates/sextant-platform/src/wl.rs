//! Small Wayland helpers shared by the protocol clients in this crate.

use std::fs::File;
use std::io::Write;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::fs::FileExt;
use std::time::Duration;

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use wayland_client::globals::GlobalList;
use wayland_client::{Connection, EventQueue};

use crate::error::{Error, Result};

/// Connects to the compositor named by `WAYLAND_DISPLAY` / `WAYLAND_SOCKET`.
pub(crate) fn connect() -> Result<Connection> {
    Connection::connect_to_env().map_err(|err| {
        Error::unsupported(
            "Wayland display",
            format!(
                "could not connect ({err}); is WAYLAND_DISPLAY set and the compositor running?"
            ),
        )
    })
}

/// True when the registry advertises `interface`.
pub(crate) fn has_global(globals: &GlobalList, interface: &str) -> bool {
    globals
        .contents()
        .with_list(|list| list.iter().any(|g| g.interface == interface))
}

/// Creates a sealed-size anonymous file holding `data` (plus a trailing NUL),
/// for requests such as `zwp_virtual_keyboard_v1.keymap`. Returns the fd and
/// the size including the NUL.
pub(crate) fn memfd_with(data: &str) -> Result<(OwnedFd, u32)> {
    let fd = rustix::fs::memfd_create("sextant-keymap", rustix::fs::MemfdFlags::CLOEXEC)?;
    let mut file = File::from(fd);
    file.write_all(data.as_bytes())?;
    file.write_all(&[0])?;
    file.flush()?;
    let size =
        u32::try_from(data.len() + 1).map_err(|_| Error::Parse("keymap too large".into()))?;
    Ok((file.into(), size))
}

/// Reads the keymap text of `size` bytes (trailing NULs included) behind `fd`.
pub(crate) fn keymap_text(fd: OwnedFd, size: u32) -> Option<String> {
    let mut buf = vec![0u8; size as usize];
    // The compositor may hand out a sealed, read-only shm file; a
    // positional read works on those without mapping it.
    File::from(fd).read_exact_at(&mut buf, 0).ok()?;
    while buf.last() == Some(&0) {
        buf.pop();
    }
    String::from_utf8(buf).ok()
}

fn timespec(duration: Duration) -> Timespec {
    Timespec {
        tv_sec: duration.as_secs() as i64,
        tv_nsec: i64::from(duration.subsec_nanos()),
    }
}

/// Waits until any of `fds` is readable (or hung up). Returns one flag per fd.
pub(crate) fn poll_readable(
    fds: &[BorrowedFd<'_>],
    timeout: Option<Duration>,
) -> Result<Vec<bool>> {
    let mut pollfds: Vec<PollFd<'_>> = fds
        .iter()
        .map(|fd| PollFd::new(fd, PollFlags::IN))
        .collect();
    let ts = timeout.map(timespec);
    loop {
        match poll(&mut pollfds, ts.as_ref()) {
            Ok(_) => break,
            Err(rustix::io::Errno::INTR) => continue,
            Err(err) => return Err(err.into()),
        }
    }
    Ok(pollfds
        .iter()
        .map(|p| {
            p.revents()
                .intersects(PollFlags::IN | PollFlags::HUP | PollFlags::ERR)
        })
        .collect())
}

/// One iteration of an event loop: flushes requests, waits for the Wayland
/// socket or any of `extra` to become readable (up to `timeout`), reads and
/// dispatches Wayland events. Returns readiness flags for `extra`.
pub(crate) fn pump<S>(
    conn: &Connection,
    queue: &mut EventQueue<S>,
    state: &mut S,
    extra: &[BorrowedFd<'_>],
    timeout: Option<Duration>,
) -> Result<Vec<bool>> {
    queue.dispatch_pending(state).map_err(Error::wl)?;
    conn.flush().map_err(Error::wl)?;
    let guard = loop {
        match queue.prepare_read() {
            Some(guard) => break guard,
            None => {
                queue.dispatch_pending(state).map_err(Error::wl)?;
            }
        }
    };
    let ready = {
        let wl_fd = guard.connection_fd();
        let mut fds = Vec::with_capacity(extra.len() + 1);
        fds.push(wl_fd.as_fd());
        fds.extend_from_slice(extra);
        poll_readable(&fds, timeout)?
    };
    if ready[0] {
        match guard.read() {
            Ok(_) => {}
            Err(wayland_client::backend::WaylandError::Io(err))
                if err.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(err) => return Err(Error::wl(err)),
        }
    } else {
        drop(guard);
    }
    queue.dispatch_pending(state).map_err(Error::wl)?;
    conn.flush().map_err(Error::wl)?;
    Ok(ready[1..].to_vec())
}

/// Creates a self-pipe used to wake worker threads blocked in [`pump`].
pub(crate) fn waker() -> Result<(WakerRead, WakerWrite)> {
    let flags = rustix::pipe::PipeFlags::CLOEXEC | rustix::pipe::PipeFlags::NONBLOCK;
    let (read, write) = rustix::pipe::pipe_with(flags)?;
    Ok((WakerRead(read), WakerWrite(write)))
}

/// Read end of a [`waker`] pipe.
pub(crate) struct WakerRead(OwnedFd);

impl WakerRead {
    pub(crate) fn fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }

    /// Waits until a wake-up is pending (true) or `timeout` passes (false).
    /// Does not consume the wake-up; see [`drain`](Self::drain).
    pub(crate) fn wait(&self, timeout: Option<Duration>) -> Result<bool> {
        Ok(poll_readable(&[self.fd()], timeout)?[0])
    }

    /// Discards pending wake-up bytes.
    pub(crate) fn drain(&self) {
        let mut buf = [0u8; 64];
        while matches!(rustix::io::read(&self.0, &mut buf), Ok(n) if n > 0) {}
    }
}

/// Write end of a [`waker`] pipe.
pub(crate) struct WakerWrite(OwnedFd);

impl WakerWrite {
    pub(crate) fn wake(&self) {
        // A full pipe already guarantees a wake-up, so the result is irrelevant.
        let _ = rustix::io::write(&self.0, &[1]);
    }
}
