//! Cross-thread wake-ups for worker threads.
//!
//! A worker that blocks on its event source (a Wayland or X11 socket on
//! Linux, a Win32 message queue on Windows) also has to wake up when another
//! thread hands it a command. Both systems provide the same three operations:
//!
//! * [`waker`] creates a connected pair,
//! * `WakerWrite::wake` makes the read side ready,
//! * `WakerRead::drain` resets it and `WakerRead::wait` blocks until it is
//!   ready or a timeout passes.
//!
//! On Linux the pair is a non-blocking self-pipe (its read end can join a
//! `poll` set with the Wayland socket); on Windows it is an auto-reset event
//! object (which `MsgWaitForMultipleObjects` can wait on together with the
//! thread's message queue).

#[cfg(target_os = "linux")]
pub(crate) use crate::wl::{WakerRead, WakerWrite, waker};

#[cfg(windows)]
pub(crate) use crate::win32::{WakerRead, WakerWrite, waker};

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    #[test]
    fn wake_wait_and_drain() {
        let (read, write) = waker().unwrap();
        assert!(!read.wait(Some(Duration::from_millis(10))).unwrap());
        write.wake();
        assert!(read.wait(Some(Duration::from_millis(1000))).unwrap());
        read.drain();
        let started = Instant::now();
        assert!(!read.wait(Some(Duration::from_millis(20))).unwrap());
        assert!(started.elapsed() >= Duration::from_millis(15));
    }
}
