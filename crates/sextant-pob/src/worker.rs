//! The worker process: `sextant pob-worker`, started by [`crate::Pob`].
//!
//! It runs Path of Building and answers [`Request`]s, one JSON line each, until its standard
//! input closes. Everything PoB prints goes to standard error, so standard output carries only
//! replies. On Linux it limits its own address space and dies with the process that started it.

use std::ffi::OsString;
use std::io::{BufRead, Write};
use std::path::PathBuf;

use crate::protocol::Reply;
#[cfg(any(feature = "engine", test))]
use crate::protocol::Request;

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
    let answer = |request| match request {
        Request::Quit => None,
        Request::Load { xml } => Some(engine.load(&xml).map(|baseline| Reply::Loaded { baseline })),
        Request::Import { character } => Some(engine.import(&character).map(|(baseline, xml)| Reply::Imported { baseline, xml })),
        Request::Compare { item, slot } => Some(engine.compare(&item, slot.as_deref()).map(|comparison| Reply::Compared { comparison })),
    };
    answer_requests(out, input, answer, || {
        engine.collect_if_grown();
    })
}

/// Answers requests until the input closes or `answer` has nothing to say (quit); returns the exit
/// code. `tidy` runs after each reply, errors too, once the reply is out: nobody waits for it
/// unless they ask again meanwhile.
#[cfg(any(feature = "engine", test))]
fn answer_requests(out: &mut dyn Write, input: &mut dyn BufRead, mut answer: impl FnMut(Request) -> Option<Result<Reply, String>>, mut tidy: impl FnMut()) -> i32 {
    let mut line = String::new();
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
            Ok(request) => match answer(request) {
                Some(reply) => reply,
                None => return 0,
            },
            Err(e) => Err(format!("request not understood: {e}")),
        }
        .unwrap_or_else(|message| Reply::Error { message });
        if send(out, &reply).is_err() {
            return 1;
        }
        tidy();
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
    use std::cell::RefCell;

    #[test]
    fn arguments_round_trip() {
        let a = Args { script_dir: "/pob/src".into(), lua_dir: Some("/pob/runtime/lua".into()), user_dir: "/cache/pob".into(), memory_mb: 3072 };
        assert_eq!(Args::parse(a.to_args()).unwrap(), a);
        assert!(Args::parse(Vec::<OsString>::new()).is_err());
        assert!(Args::parse(["--script-dir".into()]).is_err());
        assert!(Args::parse(["--bogus".into(), "x".into()]).is_err());
    }

    /// Notes what reaches the client and when, in one list with everything else that happens.
    struct Pipe<'a> {
        log: &'a RefCell<Vec<String>>,
        broken: bool,
    }

    impl Write for Pipe<'_> {
        fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
            if self.broken {
                return Err(std::io::ErrorKind::BrokenPipe.into());
            }
            self.log.borrow_mut().push(String::from_utf8_lossy(data).trim().to_owned());
            Ok(data.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            self.log.borrow_mut().push("flush".into());
            Ok(())
        }
    }

    fn serve_fake(input: &str, broken: bool) -> (i32, Vec<String>) {
        let log = RefCell::new(Vec::new());
        let answer = |request| match request {
            Request::Quit => None,
            Request::Load { .. } => Some(Ok(Reply::Ready { version: "1".into() })),
            _ => Some(Err("no such item".into())),
        };
        let code = answer_requests(&mut Pipe { log: &log, broken }, &mut input.as_bytes(), answer, || log.borrow_mut().push("tidy".into()));
        (code, log.into_inner())
    }

    #[test]
    fn replies_are_out_before_memory_is_tidied() {
        let requests = "{\"op\":\"load\",\"xml\":\"x\"}\n\n{\"op\":\"compare\",\"item\":\"x\",\"slot\":null}\nnonsense\n";
        let (code, log) = serve_fake(requests, false);
        assert_eq!(code, 0);
        assert_eq!(log.len(), 9, "{log:?}");
        for (i, reply) in ["ready", "no such item", "request not understood"].iter().enumerate() {
            assert!(log[i * 3].contains(reply), "{log:?}");
            assert_eq!(log[i * 3 + 1..i * 3 + 3], ["flush", "tidy"]);
        }
    }

    #[test]
    fn quitting_or_a_closed_pipe_ends_the_worker_without_tidying() {
        assert_eq!(serve_fake("{\"op\":\"quit\"}\n{\"op\":\"load\",\"xml\":\"x\"}\n", false), (0, vec![]));
        assert_eq!(serve_fake("{\"op\":\"load\",\"xml\":\"x\"}\n", true), (1, vec![]));
    }
}
