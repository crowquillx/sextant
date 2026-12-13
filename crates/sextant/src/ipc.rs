//! The control channel: `sextant trigger <action>` and friends talk to the running instance.
//!
//! - Linux: the Unix socket `$XDG_RUNTIME_DIR/sextant.sock`, mode 0600, and every peer's uid is
//!   checked (`SO_PEERCRED`). Compositor keybinds use it where no hotkey backend fits.
//! - Windows: the named pipe `\\.\pipe\sextant-<user SID>`. Its DACL grants only the current
//!   user (the default pipe DACL lets Everyone read), remote clients are refused, it has a single
//!   instance created with `FILE_FLAG_FIRST_PIPE_INSTANCE` (which is also the single-instance
//!   check), and each side checks that the other end runs as the same user.
//!
//! The protocol is the same on both: one command line, one answer line.

#[cfg(unix)]
use std::io::{BufRead, BufReader, Write};
#[cfg(unix)]
use std::os::unix::net::{UnixListener, UnixStream};
#[cfg(unix)]
use std::path::PathBuf;
use std::time::Duration;

use crate::action::Action;
use crate::bus::{Bus, Cmd};

/// How long either side waits for the other to send its line.
const TIMEOUT: Duration = Duration::from_secs(3);

#[cfg(unix)]
pub fn path() -> PathBuf {
    // A socket path has room for 107 bytes; a runtime directory deeper than that (a sandbox's)
    // falls back to the temp directory like no runtime directory at all.
    const SOCKET_PATH_MAX: usize = 107;
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(|dir| PathBuf::from(dir).join("sextant.sock"))
        .filter(|path| path.as_os_str().len() <= SOCKET_PATH_MAX)
        .unwrap_or_else(|| std::env::temp_dir().join(format!("sextant-{}.sock", std::env::var("USER").unwrap_or_else(|_| "user".into()))))
}

/// The lock that makes one instance the owner of the socket, held open (and so locked) for as
/// long as the process lives; the system releases it however the process ends.
#[cfg(unix)]
static OWNER: std::sync::OnceLock<std::fs::File> = std::sync::OnceLock::new();

/// Takes the instance lock beside the socket. `Ok(false)`: another instance holds it.
#[cfg(unix)]
fn take_lock(path: &std::path::Path) -> std::io::Result<bool> {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::OpenOptionsExt as _;
    // Never through a link someone else planted (the fallback lives in the shared temp dir).
    let file = std::fs::OpenOptions::new().read(true).write(true).create(true).mode(0o600).custom_flags(libc::O_NOFOLLOW).open(path.with_extension("lock"))?;
    // SAFETY: the fd is open for the duration of the call.
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        let e = std::io::Error::last_os_error();
        return if e.kind() == std::io::ErrorKind::WouldBlock { Ok(false) } else { Err(e) };
    }
    let _ = OWNER.set(file);
    Ok(true)
}

/// Removes what [`serve`] left behind, at exit. Only the instance that owns the socket does: a
/// second one that started at the same moment must not take the first one's socket away.
pub fn cleanup() {
    #[cfg(unix)]
    if OWNER.get().is_some() {
        let _ = std::fs::remove_file(path());
    }
    // A pipe disappears with the last handle to it.
}

/// Whether the socket file is ours. In the shared temp directory, which is used when there is
/// no `XDG_RUNTIME_DIR`, another user could have put one there to read our commands.
#[cfg(unix)]
fn owned_by_us(path: &std::path::Path) -> std::io::Result<()> {
    use std::os::unix::fs::MetadataExt as _;
    // SAFETY: `geteuid` has no preconditions.
    if std::fs::symlink_metadata(path)?.uid() != unsafe { libc::geteuid() } {
        return Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, format!("{} belongs to another user", path.display())));
    }
    Ok(())
}

/// Whether the peer runs as the same user as we do (`SO_PEERCRED`).
#[cfg(unix)]
fn same_user(stream: &UnixStream) -> bool {
    use std::os::fd::AsRawFd;
    let mut cred = libc::ucred { pid: 0, uid: 0, gid: 0 };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: `cred` and `len` are valid for writes of the sizes passed, and the fd is open.
    let rc = unsafe { libc::getsockopt(stream.as_raw_fd(), libc::SOL_SOCKET, libc::SO_PEERCRED, (&raw mut cred).cast(), &raw mut len) };
    // SAFETY: `geteuid` has no preconditions.
    rc == 0 && cred.uid == unsafe { libc::geteuid() }
}

/// Sends one command line to the running instance and returns its one-line answer.
#[cfg(unix)]
pub fn send(line: &str) -> std::io::Result<String> {
    let path = path();
    owned_by_us(&path)?;
    let mut stream = UnixStream::connect(&path)?;
    stream.set_read_timeout(Some(TIMEOUT))?;
    stream.set_write_timeout(Some(TIMEOUT))?;
    stream.write_all(line.as_bytes())?;
    stream.write_all(b"\n")?;
    let mut reply = String::new();
    BufReader::new(stream).read_line(&mut reply)?;
    Ok(reply.trim().to_owned())
}

/// Sends one command line to the running instance and returns its one-line answer.
#[cfg(windows)]
pub fn send(line: &str) -> std::io::Result<String> {
    pipe::send(line)
}

/// Whether the game window is focused, as the engine last saw it. A trigger for an action that
/// needs the game is answered honestly instead of with an "ok" that did nothing.
static GAME_FOCUSED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

pub fn set_game_focused(on: bool) {
    GAME_FOCUSED.store(on, std::sync::atomic::Ordering::Relaxed);
    // Windows hotkey hooks keep the keys from the game only while the game has focus; elsewhere
    // they observe, so Ctrl+wheel still zooms a browser.
    crate::desktop::game_focused(on);
}

/// Copied item text is a few kilobytes; a file much larger than this is not one.
pub const CHECK_MAX_BYTES: u64 = 1 << 20;

/// Reads a file of item text for `sextant check`. Only a small regular file is read: the socket
/// has one thread, and a FIFO, a device or a game log would hold it, and every later command,
/// for as long as the read takes.
pub fn read_check_file(path: &std::path::Path) -> Result<String, String> {
    let meta = std::fs::metadata(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    if !meta.is_file() {
        return Err(format!("{} is not a file", path.display()));
    }
    if meta.len() > CHECK_MAX_BYTES {
        return Err(format!("{} is too large to be copied item text", path.display()));
    }
    std::fs::read_to_string(path).map_err(|e| format!("cannot read {}: {e}", path.display()))
}

/// What a command line means; `Err` is the message sent back to the client.
pub fn interpret(line: &str) -> Result<Option<Cmd>, String> {
    let line = line.trim();
    let (verb, rest) = line.split_once(' ').map(|(v, r)| (v, r.trim())).unwrap_or((line, ""));
    match verb {
        "ping" => Ok(None),
        "quit" => Ok(Some(Cmd::Action(Action::Quit))),
        "trigger" => match Action::parse(rest) {
            Some(a) if a.needs_game_focus() && !GAME_FOCUSED.load(std::sync::atomic::Ordering::Relaxed) => {
                Err(format!("“{rest}” was not run: the game window is not focused (Settings → General → “Only react while the game is focused”)"))
            }
            Some(a) => Ok(Some(Cmd::Action(a))),
            None => Err(format!("unknown action “{rest}” (see `sextant actions`)")),
        },
        "check" => read_check_file(std::path::Path::new(rest)).map(|text| Some(Cmd::CheckText(text))),
        "show" if rest == "tree" => Ok(Some(Cmd::TreeOpen)),
        "show" if ["market", "history", "build", "tools", "guide", "session", "trades", "stash", "sales", "account"].contains(&rest) => Ok(Some(Cmd::ShowTab(rest.to_owned()))),
        "show" if rest.is_empty() => Err("missing view (market, history, build, tree, tools, guide, session, trades, stash, sales, account)".into()),
        "show" => Err(format!("unknown view “{rest}” (market, history, build, tree, tools, guide, session, trades, stash, sales, account)")),
        "game" => match rest {
            "1" | "poe1" => Ok(Some(Cmd::SetGame(false))),
            "2" | "poe2" => Ok(Some(Cmd::SetGame(true))),
            "" => Err("missing game (1 or 2)".into()),
            _ => Err(format!("unknown game “{rest}” (1 or 2)")),
        },
        other => Err(format!("unknown command “{other}”")),
    }
}

/// Runs one command line and returns the answer line (without its newline).
fn answer(line: &str, bus: &Bus) -> String {
    match interpret(line) {
        Ok(cmd) => {
            if let Some(cmd) = cmd {
                bus.send(cmd);
            }
            "ok".to_owned()
        }
        Err(e) => format!("error: {e}"),
    }
}

/// Binds the socket and serves it on a background thread. Fails when another instance owns it.
#[cfg(unix)]
pub fn serve(bus: Bus) -> std::io::Result<()> {
    let path = path();
    // Two instances started at once both find nobody answering; the lock lets one through.
    if !take_lock(&path)? || UnixStream::connect(&path).is_ok() {
        return Err(std::io::Error::new(std::io::ErrorKind::AddrInUse, "another Sextant is running"));
    }
    // A socket nobody answers on is left over from a crash.
    let _ = std::fs::remove_file(&path);
    let listener = UnixListener::bind(&path)?;
    // The socket takes commands that type into the game; only its owner may connect.
    std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
    std::thread::Builder::new().name("sextant-ipc".into()).spawn(move || {
        for stream in listener.incoming().flatten() {
            if !same_user(&stream) {
                continue;
            }
            let _ = stream.set_read_timeout(Some(TIMEOUT));
            let mut line = String::new();
            if BufReader::new(&stream).read_line(&mut line).is_err() {
                continue;
            }
            let reply = answer(&line, &bus);
            let _ = (&stream).write_all(format!("{reply}\n").as_bytes());
        }
    })?;
    Ok(())
}

/// Creates the pipe and serves it on a background thread. Fails when another instance owns it.
#[cfg(windows)]
pub fn serve(bus: Bus) -> std::io::Result<()> {
    pipe::serve(bus)
}

/// The pipe's name for a user: one pipe per account, so two people signed in to the same PC
/// (fast user switching) each get their own instance.
#[cfg(any(windows, test))]
fn pipe_name(user_sid: &str) -> String {
    format!(r"\\.\pipe\sextant-{user_sid}")
}

/// The pipe's security descriptor in SDDL.
///
/// - `O:` the user owns it.
/// - `D:P` a protected DACL (nothing inherited) with two entries: network logons are denied
///   outright (`NU`), and the user gets full access. Nobody else is named, so nobody else (not
///   even Everyone for reading, as with the default pipe DACL) can open it.
/// - `S:(ML;;NW;;;ME)` with `labelled`: a medium integrity label, so a sandboxed low-integrity
///   process of the same user (a browser renderer) cannot write to it.
#[cfg(any(windows, test))]
fn pipe_sddl(user_sid: &str, labelled: bool) -> String {
    let label = if labelled { "S:(ML;;NW;;;ME)" } else { "" };
    format!("O:{user_sid}D:P(D;;GA;;;NU)(A;;GA;;;{user_sid}){label}")
}

#[cfg(windows)]
mod pipe {
    //! The named pipe, with overlapped I/O so that every wait has a timeout.

    use std::io;
    use std::time::Instant;

    use windows_sys::Win32::Foundation::{
        ERROR_ACCESS_DENIED, ERROR_BROKEN_PIPE, ERROR_FILE_NOT_FOUND, ERROR_INVALID_PARAMETER, ERROR_INVALID_SECURITY_DESCR, ERROR_IO_PENDING, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, ERROR_PRIVILEGE_NOT_HELD,
        GENERIC_READ, GENERIC_WRITE, GetLastError, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
    };
    use windows_sys::Win32::Security::{RevertToSelf, SECURITY_ATTRIBUTES, TOKEN_QUERY};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, OPEN_EXISTING, PIPE_ACCESS_DUPLEX, ReadFile, SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT, WriteFile,
    };
    use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
    use windows_sys::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeClientProcessId, GetNamedPipeServerProcessId, ImpersonateNamedPipeClient, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS,
        PIPE_TYPE_BYTE, PIPE_WAIT, WaitNamedPipeW,
    };
    use windows_sys::Win32::System::Threading::{CreateEventW, GetCurrentThread, INFINITE, OpenThreadToken, WaitForSingleObject};

    use super::{TIMEOUT, answer, pipe_name, pipe_sddl};
    use crate::bus::Bus;
    use crate::os::win::{Owned, SecurityDescriptor, Sid, current_user, handle_owner, process_user, token_user, wide};

    /// The longest command line accepted (`check` sends a path, not the item text).
    const MAX_LINE: usize = 64 * 1024;

    fn os_error(code: u32) -> io::Error {
        io::Error::from_raw_os_error(code as i32)
    }

    /// One overlapped operation's bookkeeping: its event and OVERLAPPED, which must stay put
    /// while the operation is pending (they live in this value on the caller's stack, and every
    /// path out of [`Io::finish`] leaves nothing pending).
    struct Io {
        event: Owned,
        ov: OVERLAPPED,
    }

    impl Io {
        fn new() -> io::Result<Io> {
            // SAFETY: an unnamed manual-reset event; null is checked.
            let event = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
            if event.is_null() {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: all-zero is a valid OVERLAPPED.
            let mut ov: OVERLAPPED = unsafe { std::mem::zeroed() };
            ov.hEvent = event;
            Ok(Io { event: Owned(event), ov })
        }

        fn reset(&mut self) {
            // SAFETY: all-zero is a valid OVERLAPPED; the event is reused.
            self.ov = unsafe { std::mem::zeroed() };
            self.ov.hEvent = self.event.0;
        }

        /// Waits for the operation just started on `h` (`started` is its return value) and
        /// returns the bytes transferred. On timeout the operation is cancelled and waited for,
        /// so nothing refers to `self` afterwards.
        fn finish(&mut self, h: HANDLE, started: i32, timeout_ms: u32) -> io::Result<u32> {
            if started == 0 {
                // SAFETY: plain call.
                let err = unsafe { GetLastError() };
                if err != ERROR_IO_PENDING {
                    return Err(os_error(err));
                }
                // SAFETY: the event belongs to this operation.
                if unsafe { WaitForSingleObject(self.event.0, timeout_ms) } != WAIT_OBJECT_0 {
                    let mut n = 0;
                    // SAFETY: cancel this operation, then wait until it has really ended.
                    unsafe {
                        CancelIoEx(h, &self.ov);
                        GetOverlappedResult(h, &self.ov, &mut n, 1);
                    }
                    return Err(io::Error::new(io::ErrorKind::TimedOut, "the other end did not answer in time"));
                }
            }
            let mut n = 0;
            // SAFETY: the operation has completed; no wait.
            if unsafe { GetOverlappedResult(h, &self.ov, &mut n, 0) } == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(n)
        }
    }

    fn remaining(deadline: Instant) -> u32 {
        deadline.saturating_duration_since(Instant::now()).as_millis().min(u128::from(u32::MAX - 1)) as u32
    }

    /// Reads until a newline (returned without it), end of stream, or `MAX_LINE` bytes.
    fn read_line(h: HANDLE, io: &mut Io, deadline: Instant) -> io::Result<String> {
        let mut out = Vec::new();
        let mut buf = [0u8; 4096];
        loop {
            io.reset();
            // SAFETY: `buf` and `io.ov` outlive the operation (finish waits for it).
            let started = unsafe { ReadFile(h, buf.as_mut_ptr(), buf.len() as u32, std::ptr::null_mut(), &mut io.ov) };
            let n = match io.finish(h, started, remaining(deadline)) {
                Ok(n) => n as usize,
                Err(e) if e.raw_os_error() == Some(ERROR_BROKEN_PIPE as i32) => 0,
                Err(e) => return Err(e),
            };
            if n == 0 {
                break;
            }
            out.extend_from_slice(&buf[..n]);
            if let Some(end) = out.iter().position(|&b| b == b'\n') {
                out.truncate(end);
                break;
            }
            if out.len() > MAX_LINE {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "command line too long"));
            }
        }
        Ok(String::from_utf8_lossy(&out).into_owned())
    }

    fn write_all(h: HANDLE, io: &mut Io, mut bytes: &[u8], deadline: Instant) -> io::Result<()> {
        while !bytes.is_empty() {
            io.reset();
            // SAFETY: `bytes` and `io.ov` outlive the operation (finish waits for it).
            let started = unsafe { WriteFile(h, bytes.as_ptr(), bytes.len().min(u32::MAX as usize) as u32, std::ptr::null_mut(), &mut io.ov) };
            let n = io.finish(h, started, remaining(deadline))? as usize;
            if n == 0 {
                return Err(io::Error::new(io::ErrorKind::WriteZero, "the pipe took nothing"));
            }
            bytes = &bytes[n..];
        }
        Ok(())
    }

    /// The pipe's name for the user this process runs as.
    fn own_name() -> io::Result<(Sid, String)> {
        let sid = current_user()?;
        let text = sid.to_string_sid()?;
        if !crate::os::is_string_sid(&text) {
            return Err(io::Error::other(format!("unexpected user SID “{text}”")));
        }
        Ok((sid, pipe_name(&text)))
    }

    /// Whether the client connected to our pipe runs as `own`: by its process's token, or, when
    /// that process cannot be opened (it runs elevated and we do not), by impersonating it at
    /// identification level, which only lets us read its identity.
    fn client_is(h: HANDLE, own: &Sid) -> bool {
        let mut pid = 0u32;
        // SAFETY: `h` is a connected server end.
        if unsafe { GetNamedPipeClientProcessId(h, &mut pid) } != 0
            && let Ok(user) = process_user(pid)
        {
            return &user == own;
        }
        // SAFETY: `h` is a connected server end and the client has written its line.
        if unsafe { ImpersonateNamedPipeClient(h) } == 0 {
            return false;
        }
        let mut token: HANDLE = std::ptr::null_mut();
        // SAFETY: the thread token is the client's while impersonating; OpenAsSelf so the check
        // uses our own access to the token.
        let opened = unsafe { OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, 1, &mut token) } != 0;
        let user = opened.then(|| token_user(token)).and_then(Result::ok);
        if opened {
            drop(Owned(token));
        }
        // SAFETY: plain call. Failing to drop the client's identity would leave this thread
        // acting as someone else; never carry on in that state.
        if unsafe { RevertToSelf() } == 0 {
            std::process::abort();
        }
        user.is_some_and(|u| &u == own)
    }

    fn create(name: &[u16], sid: &str, first: bool) -> io::Result<Owned> {
        let mut last = None;
        // The integrity label is an extra; a system that refuses it still gets the DACL.
        for labelled in [true, false] {
            let sd = SecurityDescriptor::from_sddl(&pipe_sddl(sid, labelled))?;
            let sa = SECURITY_ATTRIBUTES { nLength: size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: sd.0, bInheritHandle: 0 };
            let open = PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED | if first { FILE_FLAG_FIRST_PIPE_INSTANCE } else { 0 };
            // SAFETY: `name` is NUL-terminated and `sa` points at a live descriptor. One instance
            // only: nobody, not even the same user, can add a second one beside ours.
            let h = unsafe { CreateNamedPipeW(name.as_ptr(), open, PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS, 1, 4096, 4096, 0, &sa) };
            if h != INVALID_HANDLE_VALUE {
                return Ok(Owned(h));
            }
            // SAFETY: plain call.
            let err = unsafe { GetLastError() };
            if ![ERROR_INVALID_PARAMETER, ERROR_INVALID_SECURITY_DESCR, ERROR_PRIVILEGE_NOT_HELD].contains(&err) {
                return Err(os_error(err));
            }
            last = Some(os_error(err));
        }
        Err(last.unwrap_or_else(|| io::Error::other("the control pipe could not be created")))
    }

    pub fn serve(bus: Bus) -> io::Result<()> {
        let (own, name) = own_name()?;
        let sid = own.to_string_sid()?;
        let wname = wide(&name);
        let pipe = match create(&wname, &sid, true) {
            Ok(p) => p,
            // FILE_FLAG_FIRST_PIPE_INSTANCE: the name exists already.
            Err(e) if [ERROR_ACCESS_DENIED, ERROR_PIPE_BUSY].map(|c| c as i32).contains(&e.raw_os_error().unwrap_or(0)) => {
                return Err(io::Error::new(io::ErrorKind::AddrInUse, "another Sextant is running (or another program holds its control pipe)"));
            }
            Err(e) => return Err(e),
        };
        std::thread::Builder::new().name("sextant-ipc".into()).spawn(move || {
            // Bind the whole handle owner (closures would otherwise capture only the raw field).
            let pipe = pipe;
            let h = pipe.0;
            let mut io = match Io::new() {
                Ok(io) => io,
                Err(e) => {
                    crate::status::error("ipc", "Control pipe", format!("Stopped: {e}"), "Restart Sextant. `sextant trigger` will not work until then.");
                    return;
                }
            };
            let mut refused = 0u32;
            loop {
                io.reset();
                // SAFETY: `io.ov` stays put until the connect completes (waited without limit).
                let started = unsafe { ConnectNamedPipe(h, &mut io.ov) };
                // SAFETY: plain call, right after the one above.
                let connected = started != 0 || unsafe { GetLastError() } == ERROR_PIPE_CONNECTED || io.finish(h, 0, INFINITE).is_ok();
                if connected {
                    let deadline = Instant::now() + TIMEOUT;
                    if let Ok(line) = read_line(h, &mut io, deadline) {
                        if client_is(h, &own) {
                            let reply = answer(&line, &bus);
                            if write_all(h, &mut io, format!("{reply}\n").as_bytes(), deadline).is_ok() {
                                // Let the client read the answer: disconnecting discards what
                                // it has not read. It closes its end once it has the line.
                                let _ = read_line(h, &mut io, Instant::now() + TIMEOUT);
                            }
                        } else {
                            refused += 1;
                            crate::status::warn(
                                "ipc.refused",
                                "Control pipe",
                                format!("Refused {refused} {} from a program running as another user.", if refused == 1 { "connection" } else { "connections" }),
                                "Only your own account can control Sextant. If you did not expect this, check which programs are running.",
                            );
                        }
                    }
                } else {
                    // Not expected; do not spin if the pipe is broken for good.
                    std::thread::sleep(std::time::Duration::from_millis(200));
                }
                // SAFETY: plain call on our own server end.
                unsafe { DisconnectNamedPipe(h) };
            }
        })?;
        Ok(())
    }

    pub fn send(line: &str) -> io::Result<String> {
        let (own, name) = own_name()?;
        let wname = wide(&name);
        let deadline = Instant::now() + TIMEOUT;
        let h = loop {
            // SAFETY: `wname` is NUL-terminated. Identification level: a program squatting on the
            // name may learn who we are, but cannot act as us.
            let h = unsafe { CreateFileW(wname.as_ptr(), GENERIC_READ | GENERIC_WRITE, 0, std::ptr::null(), OPEN_EXISTING, FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION, std::ptr::null_mut()) };
            if h != INVALID_HANDLE_VALUE {
                break Owned(h);
            }
            // SAFETY: plain call.
            let err = unsafe { GetLastError() };
            if err == ERROR_PIPE_BUSY && Instant::now() < deadline {
                // The single instance is answering someone else.
                // SAFETY: `wname` is NUL-terminated.
                unsafe { WaitNamedPipeW(wname.as_ptr(), remaining(deadline).max(1)) };
                continue;
            }
            return Err(if err == ERROR_FILE_NOT_FOUND { io::Error::new(io::ErrorKind::NotFound, "Sextant is not running") } else { os_error(err) });
        };
        // The pipe's name is predictable; make sure the server is really ours before sending
        // anything (a `check` line names a file).
        let mut pid = 0u32;
        // SAFETY: `h` is a connected client end.
        let server = if unsafe { GetNamedPipeServerProcessId(h.0, &mut pid) } != 0 { process_user(pid) } else { Err(io::Error::last_os_error()) };
        let server_ok = match server {
            Ok(user) => user == own,
            // An elevated Sextant's token may not be readable from here. The pipe's owner is
            // then the proof: only a process running as `own` (or an administrator, who owns the
            // machine anyway) can create an object owned by `own`.
            Err(_) => handle_owner(h.0).is_ok_and(|o| o == own),
        };
        if !server_ok {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, "the control pipe is held by a program running as another user"));
        }
        let mut io = Io::new()?;
        write_all(h.0, &mut io, format!("{line}\n").as_bytes(), deadline)?;
        let reply = read_line(h.0, &mut io, deadline)?;
        Ok(reply.trim().to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands() {
        assert!(matches!(interpret("ping"), Ok(None)));
        assert!(matches!(interpret("trigger price-check\n"), Ok(Some(Cmd::Action(Action::PriceCheck)))));
        assert!(matches!(interpret("trigger command:hideout"), Ok(Some(Cmd::Action(Action::Command(_))))));
        assert!(interpret("trigger nope").is_err());
        assert!(interpret("dance").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn check_reads_only_small_regular_files() {
        let dir = std::env::temp_dir().join(format!("sextant-ipc-check-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let item = dir.join("item.txt");
        std::fs::write(&item, "Item Class: Rings\nRarity: Rare\n").unwrap();
        assert!(matches!(interpret(&format!("check {}", item.display())), Ok(Some(Cmd::CheckText(t))) if t.starts_with("Item Class")));
        // A FIFO with no writer would block the read, and the socket with it.
        let fifo = dir.join("fifo");
        let c = std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes()).unwrap();
        // SAFETY: `c` is a valid NUL-terminated path.
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        let started = std::time::Instant::now();
        assert!(interpret(&format!("check {}", fifo.display())).unwrap_err().contains("not a file"));
        assert!(interpret(&format!("check {}", dir.display())).unwrap_err().contains("not a file"));
        assert!(started.elapsed() < std::time::Duration::from_secs(1));
        let big = dir.join("Client.txt");
        std::fs::File::create(&big).unwrap().set_len(CHECK_MAX_BYTES + 1).unwrap();
        assert!(interpret(&format!("check {}", big.display())).unwrap_err().contains("too large"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(unix)]
    #[test]
    fn one_instance_holds_the_lock() {
        let dir = std::env::temp_dir().join(format!("sextant-ipc-lock-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let sock = dir.join("sextant.sock");
        assert!(take_lock(&sock).unwrap(), "the first one gets it");
        // A second open of the lock file (another process, or a second start) is refused.
        assert!(!take_lock(&sock).unwrap());
        // A socket file of our own passes.
        std::fs::write(&sock, "").unwrap();
        assert!(owned_by_us(&sock).is_ok());
        let _ = std::fs::remove_dir_all(dir);
    }

    const SID: &str = "S-1-5-21-1004336348-1177238915-682003330-1001";

    #[test]
    fn pipe_name_is_per_user() {
        assert_eq!(pipe_name(SID), r"\\.\pipe\sextant-S-1-5-21-1004336348-1177238915-682003330-1001");
        assert_ne!(pipe_name(SID), pipe_name("S-1-5-21-1004336348-1177238915-682003330-1002"));
    }

    #[test]
    fn pipe_sddl_grants_only_the_user() {
        let sddl = pipe_sddl(SID, true);
        assert_eq!(sddl, format!("O:{SID}D:P(D;;GA;;;NU)(A;;GA;;;{SID})S:(ML;;NW;;;ME)"));
        // Exactly one allow entry, for the user; none for Everyone (WD), Authenticated Users
        // (AU), Anonymous (AN) or Administrators (BA).
        assert_eq!(sddl.matches("(A;").count(), 1);
        for other in [";WD)", ";AU)", ";AN)", ";BA)", ";SY)"] {
            assert!(!sddl.contains(other), "{other}");
        }
        assert!(sddl.contains("D:P("), "the DACL must be protected from inheritance");
        assert_eq!(pipe_sddl(SID, false), format!("O:{SID}D:P(D;;GA;;;NU)(A;;GA;;;{SID})"));
    }
}
