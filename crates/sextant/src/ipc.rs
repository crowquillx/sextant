//! The control socket: `sextant trigger <action>` and friends talk to the running instance over
//! `$XDG_RUNTIME_DIR/sextant.sock`. Compositor keybinds use it where no hotkey backend fits.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::time::Duration;

use crate::action::Action;
use crate::bus::{Bus, Cmd};

pub fn path() -> PathBuf {
    match std::env::var_os("XDG_RUNTIME_DIR") {
        Some(dir) => PathBuf::from(dir).join("sextant.sock"),
        None => std::env::temp_dir().join(format!("sextant-{}.sock", std::env::var("USER").unwrap_or_else(|_| "user".into()))),
    }
}

/// Whether the peer runs as the same user as we do (`SO_PEERCRED`).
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
pub fn send(line: &str) -> std::io::Result<String> {
    let mut stream = UnixStream::connect(path())?;
    stream.set_read_timeout(Some(Duration::from_secs(3)))?;
    stream.set_write_timeout(Some(Duration::from_secs(3)))?;
    stream.write_all(line.as_bytes())?;
    stream.write_all(b"\n")?;
    let mut reply = String::new();
    BufReader::new(stream).read_line(&mut reply)?;
    Ok(reply.trim().to_owned())
}

/// What a command line means; `Err` is the message sent back to the client.
pub fn interpret(line: &str) -> Result<Option<Cmd>, String> {
    let line = line.trim();
    let (verb, rest) = line.split_once(' ').map(|(v, r)| (v, r.trim())).unwrap_or((line, ""));
    match verb {
        "ping" => Ok(None),
        "quit" => Ok(Some(Cmd::Action(Action::Quit))),
        "trigger" => Action::parse(rest).map(|a| Some(Cmd::Action(a))).ok_or_else(|| format!("unknown action “{rest}” (see `sextant actions`)")),
        "check" => match std::fs::read_to_string(rest) {
            Ok(text) => Ok(Some(Cmd::CheckText(text))),
            Err(e) => Err(format!("cannot read {rest}: {e}")),
        },
        "show" if ["market", "history", "stash", "account"].contains(&rest) => Ok(Some(Cmd::ShowTab(rest.to_owned()))),
        "show" => Err(format!("unknown tab “{rest}” (market, history, stash, account)")),
        "game" => match rest {
            "1" | "poe1" => Ok(Some(Cmd::SetGame(false))),
            "2" | "poe2" => Ok(Some(Cmd::SetGame(true))),
            _ => Err(format!("unknown game “{rest}” (1 or 2)")),
        },
        other => Err(format!("unknown command “{other}”")),
    }
}

/// Binds the socket and serves it on a background thread. Fails when another instance owns it.
pub fn serve(bus: Bus) -> std::io::Result<()> {
    let path = path();
    if UnixStream::connect(&path).is_ok() {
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
            let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
            let mut line = String::new();
            if BufReader::new(&stream).read_line(&mut line).is_err() {
                continue;
            }
            let reply = match interpret(&line) {
                Ok(cmd) => {
                    if let Some(cmd) = cmd {
                        bus.send(cmd);
                    }
                    "ok".to_owned()
                }
                Err(e) => format!("error: {e}"),
            };
            let _ = (&stream).write_all(format!("{reply}\n").as_bytes());
        }
    })?;
    Ok(())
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
}
