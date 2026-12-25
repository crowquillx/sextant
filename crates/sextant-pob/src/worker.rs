//! The worker process: `sextant pob-worker`, started by [`crate::Pob`].
//!
//! It runs Path of Building and answers [`Request`]s, one JSON line each, until its standard
//! input closes. Everything PoB prints goes to standard error, so standard output carries only
//! replies. On Linux it limits its own address space and dies with the process that started it.

use std::ffi::OsString;
use std::io::{BufRead, Write};
use std::path::PathBuf;

use crate::protocol::Reply;

/// What the worker is told on its command line.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Args {
    pub script_dir: PathBuf,
    pub lua_dir: Option<PathBuf>,
    pub user_dir: PathBuf,
    /// Address-space limit in MiB; 0 for none.
    pub memory_mb: u64,
}

impl Args {
    /// The arguments that [`Args::parse`] reads back.
    pub fn to_args(&self) -> Vec<OsString> {
        let mut out: Vec<OsString> = vec!["--script-dir".into(), self.script_dir.clone().into()];
        if let Some(d) = &self.lua_dir {
            out.extend(["--lua-dir".into(), d.clone().into()]);
        }
        out.extend(["--user-dir".into(), self.user_dir.clone().into(), "--memory-mb".into(), self.memory_mb.to_string().into()]);
        out
    }

    pub fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Args, String> {
        let mut a = Args::default();
        let mut it = args.into_iter();
        while let Some(flag) = it.next() {
            let mut value = || it.next().ok_or_else(|| format!("{} needs a value", flag.to_string_lossy()));
            match flag.to_str() {
                Some("--script-dir") => a.script_dir = value()?.into(),
                Some("--lua-dir") => a.lua_dir = Some(value()?.into()),
                Some("--user-dir") => a.user_dir = value()?.into(),
                Some("--memory-mb") => a.memory_mb = value()?.to_string_lossy().parse().map_err(|_| "--memory-mb needs a number".to_owned())?,
                _ => return Err(format!("unknown argument {}", flag.to_string_lossy())),
            }
        }
        if a.script_dir.as_os_str().is_empty() {
            return Err("--script-dir is required".into());
        }
        Ok(a)
    }
}

/// The reply channel: the real standard output, after standard output itself has been pointed
/// at standard error so that nothing PoB or LuaJIT prints can be mistaken for a reply.
fn reply_channel() -> Box<dyn Write> {
    #[cfg(unix)]
    {
        use std::os::fd::FromRawFd;
        // SAFETY: plain descriptor calls on this process's own standard streams.
        unsafe {
            let fd = libc::dup(1);
            if fd >= 0 && libc::dup2(2, 1) >= 0 {
                return Box::new(std::fs::File::from_raw_fd(fd));
            }
        }
    }
    Box::new(std::io::stdout())
}

#[cfg(target_os = "linux")]
fn limit_self(memory_mb: u64) {
    // SAFETY: setrlimit and prctl on this process only.
    unsafe {
        if memory_mb > 0 {
            let bytes = memory_mb.saturating_mul(1024 * 1024) as libc::rlim_t;
            let lim = libc::rlimit { rlim_cur: bytes, rlim_max: bytes };
            libc::setrlimit(libc::RLIMIT_AS, &lim);
        }
        // Gone with Sextant, even if it is killed.
        libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL);
    }
}

#[cfg(not(target_os = "linux"))]
fn limit_self(_memory_mb: u64) {}

fn send(out: &mut dyn Write, reply: &Reply) -> std::io::Result<()> {
    let mut line = serde_json::to_string(reply).unwrap_or_else(|e| format!(r#"{{"reply":"error","message":"{e}"}}"#));
    line.push('\n');
    out.write_all(line.as_bytes())?;
    out.flush()
}

/// Runs the worker; returns the process exit code.
pub fn run(args: impl IntoIterator<Item = OsString>) -> i32 {
    let args = match Args::parse(args) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("sextant pob-worker: {e}");
            return 2;
        }
    };
    limit_self(args.memory_mb);
    let mut out = reply_channel();
    serve(&args, &mut *out, &mut std::io::stdin().lock())
}

#[cfg(feature = "engine")]
fn serve(args: &Args, out: &mut dyn Write, input: &mut dyn BufRead) -> i32 {
    use crate::engine::{Engine, Paths};
    use crate::protocol::Request;
    let engine = match Engine::start(&Paths { script_dir: &args.script_dir, lua_dir: args.lua_dir.as_deref(), user_dir: &args.user_dir }) {
        Ok(e) => e,
        Err(message) => {
            let _ = send(out, &Reply::Error { message });
            return 1;
        }
    };
    if send(out, &Reply::Ready { version: engine.version().to_owned() }).is_err() {
        return 1;
    }
    let mut line = String::new();
    let mut floor = 0;
    loop {
        line.clear();
        match input.read_line(&mut line) {
            Ok(0) | Err(_) => return 0,
            Ok(_) => {}
        }
        if line.trim().is_empty() {
            continue;
        }
        let reply = match serde_json::from_str::<Request>(&line) {
            Ok(Request::Quit) => return 0,
            Ok(Request::Load { xml }) => engine.load(&xml).map(|baseline| Reply::Loaded { baseline }),
            Ok(Request::Import { character }) => engine.import(&character).map(|(baseline, xml)| Reply::Imported { baseline, xml }),
            Ok(Request::Compare { item, slot }) => engine.compare(&item, slot.as_deref()).map(|comparison| Reply::Compared { comparison }),
            Err(e) => Err(format!("request not understood: {e}")),
        }
        .unwrap_or_else(|message| Reply::Error { message });
        if send(out, &reply).is_err() {
            return 1;
        }
        if std::env::var_os("HUNT_LAZYGC").is_some() {
            engine.tidy(&mut floor);
        }
    }
}

#[cfg(not(feature = "engine"))]
fn serve(_args: &Args, out: &mut dyn Write, _input: &mut dyn BufRead) -> i32 {
    let _ = send(out, &Reply::Error { message: "this Sextant was built without the Path of Building engine".into() });
    1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_round_trip() {
        let a = Args { script_dir: "/pob/src".into(), lua_dir: Some("/pob/runtime/lua".into()), user_dir: "/cache/pob".into(), memory_mb: 3072 };
        assert_eq!(Args::parse(a.to_args()).unwrap(), a);
        assert!(Args::parse(Vec::<OsString>::new()).is_err());
        assert!(Args::parse(["--script-dir".into()]).is_err());
        assert!(Args::parse(["--bogus".into(), "x".into()]).is_err());
    }
}
