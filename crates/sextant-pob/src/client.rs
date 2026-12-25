//! Sextant's side: starting the worker process, asking it questions and starting it again when
//! it dies or stops answering.

use std::collections::VecDeque;
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::locate::Install;
use crate::protocol::{Reply, Request};
use crate::stats::{Baseline, Comparison};
use crate::worker;

/// The program that runs as the worker, normally `sextant pob-worker`.
#[derive(Clone, Debug, PartialEq)]
pub struct WorkerCommand {
    pub program: PathBuf,
    pub args: Vec<OsString>,
}

impl WorkerCommand {
    /// This program with the `pob-worker` command.
    pub fn current_exe() -> std::io::Result<WorkerCommand> {
        Ok(WorkerCommand { program: startable(std::env::current_exe()?), args: vec!["pob-worker".into()] })
    }
}

/// Once an upgrade has replaced the running program, Linux gives a path that does not exist
/// (`… (deleted)`), but can still start the program itself.
fn startable(exe: PathBuf) -> PathBuf {
    if cfg!(target_os = "linux") && !exe.exists() { "/proc/self/exe".into() } else { exe }
}

/// How long and how much the worker may take.
#[derive(Clone, Debug, PartialEq)]
pub struct Limits {
    /// Starting PoB: its data, passive trees and mod cache. Longer after a PoB update, when the
    /// mod cache is rebuilt.
    pub start: Duration,
    pub load: Duration,
    pub compare: Duration,
    /// Address space of the worker in MiB (Linux only). PoB with a large build uses about
    /// 400 MiB of memory; LuaJIT reserves more address space than that.
    pub memory_mb: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Limits { start: Duration::from_secs(120), load: Duration::from_secs(60), compare: Duration::from_secs(30), memory_mb: 4096 }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum PobError {
    /// [`Pob::compare`] before a build was loaded.
    NoBuild,
    /// The build is neither PoB XML nor a PoB code.
    BadBuild(String),
    /// The worker could not be started, or PoB failed while starting.
    Start(String),
    /// No answer in time; the worker was stopped.
    Timeout { what: &'static str, secs: u64 },
    /// The worker died. The last lines it wrote to standard error, if any.
    Crashed(String),
    /// PoB answered with an error: an item it can't read, a slot the item doesn't fit, …
    Pob(String),
}

impl std::fmt::Display for PobError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PobError::NoBuild => f.write_str("no build is loaded in Path of Building"),
            PobError::BadBuild(e) => write!(f, "the build can't be read: {e}"),
            PobError::Start(e) => write!(f, "Path of Building did not start: {e}"),
            PobError::Timeout { what, secs } => write!(f, "Path of Building took longer than {secs} s to {what} and was stopped"),
            PobError::Crashed(e) if e.is_empty() => f.write_str("Path of Building stopped unexpectedly"),
            PobError::Crashed(e) => write!(f, "Path of Building stopped unexpectedly: {e}"),
            PobError::Pob(e) => f.write_str(e),
        }
    }
}

impl std::error::Error for PobError {}

/// The last lines a worker wrote to standard error.
type Tail = Arc<Mutex<VecDeque<String>>>;
const TAIL_LINES: usize = 20;

struct Worker {
    child: Child,
    stdin: ChildStdin,
    /// Reply lines; `None` once standard output closes.
    replies: Receiver<Option<String>>,
    stderr: Tail,
}

impl Worker {
    fn tail(&self) -> String {
        let t = self.stderr.lock().map(|t| t.iter().rev().take(3).rev().cloned().collect::<Vec<_>>().join(" | ")).unwrap_or_default();
        t.chars().take(400).collect()
    }

    fn stop(mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// A Path of Building running in its own process, kept running between questions.
pub struct Pob {
    install: Install,
    command: WorkerCommand,
    limits: Limits,
    user_dir: PathBuf,
    worker: Option<Worker>,
    version: Option<String>,
    build: Option<(String, Baseline)>,
}

impl Pob {
    pub fn new(install: Install, command: WorkerCommand) -> Pob {
        Pob { install, command, limits: Limits::default(), user_dir: std::env::temp_dir().join("sextant-pob-user"), worker: None, version: None, build: None }
    }

    pub fn with_limits(mut self, limits: Limits) -> Pob {
        self.limits = limits;
        self
    }

    /// The folder PoB treats as its own user folder, for settings and builds. It is never
    /// created or written; an empty or missing folder gives PoB's defaults.
    pub fn with_user_dir(mut self, dir: PathBuf) -> Pob {
        self.user_dir = dir;
        self
    }

    pub fn install(&self) -> &Install {
        &self.install
    }

    /// PoB's version, once it has started.
    pub fn version(&self) -> Option<&str> {
        self.version.as_deref()
    }

    /// The loaded build's numbers.
    pub fn baseline(&self) -> Option<&Baseline> {
        self.build.as_ref().map(|(_, b)| b)
    }

    pub fn is_running(&self) -> bool {
        self.worker.is_some()
    }

    fn spawn(&mut self) -> Result<Worker, PobError> {
        let args = worker::Args {
            script_dir: self.install.script_dir.clone(),
            lua_dir: self.install.lua_dir.clone(),
            user_dir: self.user_dir.clone(),
            memory_mb: self.limits.memory_mb,
        };
        let mut cmd = Command::new(&self.command.program);
        cmd.args(&self.command.args).args(args.to_args()).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // No console window for the worker.
            cmd.creation_flags(0x0800_0000);
        }
        let mut child = cmd.spawn().map_err(|e| PobError::Start(format!("{}: {e}", self.command.program.display())))?;
        let stdin = child.stdin.take().expect("piped");
        let stdout = child.stdout.take().expect("piped");
        let stderr = child.stderr.take().expect("piped");
        let (tx, replies) = channel();
        std::thread::Builder::new()
            .name("pob-replies".into())
            .spawn(move || {
                for line in BufReader::new(stdout).lines() {
                    match line {
                        Ok(l) => {
                            if tx.send(Some(l)).is_err() {
                                return;
                            }
                        }
                        Err(_) => break,
                    }
                }
                let _ = tx.send(None);
            })
            .map_err(|e| PobError::Start(e.to_string()))?;
        let tail: Tail = Arc::default();
        let t = tail.clone();
        std::thread::Builder::new()
            .name("pob-stderr".into())
            .spawn(move || {
                for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                    if let Ok(mut t) = t.lock() {
                        if t.len() == TAIL_LINES {
                            t.pop_front();
                        }
                        t.push_back(line);
                    }
                }
            })
            .map_err(|e| PobError::Start(e.to_string()))?;
        let mut w = Worker { child, stdin, replies, stderr: tail };
        match wait(&mut w, self.limits.start, "start") {
            Ok(Reply::Ready { version }) => {
                self.version = Some(version);
                Ok(w)
            }
            Ok(Reply::Error { message }) => {
                w.stop();
                Err(PobError::Start(message))
            }
            Ok(other) => {
                w.stop();
                Err(PobError::Start(format!("unexpected first reply {other:?}")))
            }
            Err(e) => {
                w.stop();
                Err(match e {
                    PobError::Crashed(tail) => PobError::Start(if tail.is_empty() { "the worker exited".into() } else { tail }),
                    e => e,
                })
            }
        }
    }

    /// Sends one request to a running worker (started first if need be).
    fn ask(&mut self, req: &Request, timeout: Duration, what: &'static str) -> Result<Reply, PobError> {
        let mut w = match self.worker.take() {
            Some(w) => w,
            None => self.spawn()?,
        };
        let mut line = serde_json::to_string(req).map_err(|e| PobError::Pob(e.to_string()))?;
        line.push('\n');
        if w.stdin.write_all(line.as_bytes()).and_then(|()| w.stdin.flush()).is_err() {
            let tail = w.tail();
            w.stop();
            return Err(PobError::Crashed(tail));
        }
        match wait(&mut w, timeout, what) {
            Ok(reply) => {
                self.worker = Some(w);
                Ok(reply)
            }
            Err(e) => {
                w.stop();
                Err(e)
            }
        }
    }

    /// Loads a build: PoB XML, a PoB code, or a character of the official site as
    /// [`sextant_core::build::BuildExtras::site`] keeps it. Starts PoB if it isn't running.
    pub fn load_build(&mut self, build: &str) -> Result<Baseline, PobError> {
        let text = build.trim();
        if text.starts_with('{') {
            let (baseline, xml) = match self.ask(&Request::Import { character: text.to_owned() }, self.limits.load, "import the character")? {
                Reply::Imported { baseline, xml } => (baseline, xml),
                Reply::Error { message } => return Err(PobError::Pob(message)),
                other => return Err(PobError::Pob(format!("unexpected reply {other:?}"))),
            };
            self.build = Some((xml, baseline.clone()));
            return Ok(baseline);
        }
        let xml = if text.starts_with('<') { text.to_owned() } else { sextant_core::build::decode_pob_code(text).map_err(|e| PobError::BadBuild(e.to_string()))? };
        let baseline = self.load_xml(&xml)?;
        self.build = Some((xml, baseline.clone()));
        Ok(baseline)
    }

    fn load_xml(&mut self, xml: &str) -> Result<Baseline, PobError> {
        match self.ask(&Request::Load { xml: xml.to_owned() }, self.limits.load, "load the build")? {
            Reply::Loaded { baseline } => Ok(baseline),
            Reply::Error { message } => Err(PobError::Pob(message)),
            other => Err(PobError::Pob(format!("unexpected reply {other:?}"))),
        }
    }

    /// What equipping `item` (text copied from the game) would do, in every slot it fits or in
    /// `slot` alone. After a crash, PoB is started again and the build reloaded first.
    pub fn compare(&mut self, item: &str, slot: Option<&str>) -> Result<Comparison, PobError> {
        let Some((xml, _)) = &self.build else { return Err(PobError::NoBuild) };
        if self.worker.is_none() {
            let xml = xml.clone();
            self.load_xml(&xml)?;
        }
        match self.ask(&Request::Compare { item: item.to_owned(), slot: slot.map(str::to_owned) }, self.limits.compare, "compare the item")? {
            Reply::Compared { comparison } => Ok(comparison),
            Reply::Error { message } => Err(PobError::Pob(message)),
            other => Err(PobError::Pob(format!("unexpected reply {other:?}"))),
        }
    }

    /// Stops the worker. The next question starts it again.
    pub fn stop(&mut self) {
        if let Some(mut w) = self.worker.take() {
            let _ = w.stdin.write_all(b"{\"op\":\"quit\"}\n");
            let _ = w.stdin.flush();
            for _ in 0..20 {
                if matches!(w.child.try_wait(), Ok(Some(_))) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            w.stop();
        }
    }
}

impl Drop for Pob {
    fn drop(&mut self) {
        self.stop();
    }
}

fn wait(w: &mut Worker, timeout: Duration, what: &'static str) -> Result<Reply, PobError> {
    loop {
        return match w.replies.recv_timeout(timeout) {
            Ok(Some(line)) if line.trim().is_empty() => continue,
            Ok(Some(line)) => serde_json::from_str(&line).map_err(|e| PobError::Crashed(format!("unreadable reply ({e}): {}", line.chars().take(200).collect::<String>()))),
            Ok(None) | Err(RecvTimeoutError::Disconnected) => {
                // Let the stderr reader catch up with the last lines.
                let _ = w.child.wait();
                std::thread::sleep(Duration::from_millis(20));
                Err(PobError::Crashed(w.tail()))
            }
            Err(RecvTimeoutError::Timeout) => Err(PobError::Timeout { what, secs: timeout.as_secs() }),
        };
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::locate::InstallKind;
    use sextant_core::Game;

    fn install() -> Install {
        Install { game: Game::Poe1, root: "/pob".into(), script_dir: "/pob".into(), lua_dir: None, version: "2.69.1".into(), kind: InstallKind::Configured }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_replaced_program_still_starts_as_the_worker() {
        assert_eq!(startable("/bin/sh".into()), PathBuf::from("/bin/sh"));
        assert_eq!(startable("/nonexistent/sextant (deleted)".into()), PathBuf::from("/proc/self/exe"));
    }

    /// A stand-in worker: a shell script reading requests and printing canned replies.
    fn fake(script: &str) -> WorkerCommand {
        WorkerCommand { program: "/bin/sh".into(), args: vec!["-c".into(), script.into(), "fake-worker".into()] }
    }

    const BASELINE: &str = r#"{"reply":"loaded","baseline":{"pob_version":"2.69.1","main_skill":"Perforate","stats":{"Life":4961}}}"#;
    const COMPARED: &str = r#"{"reply":"compared","comparison":{"item":"Brood Circle, Ruby Ring","before":{"Life":4961},"slots":[{"slot":"Ring 2","label":"Ring 2","replaces":"Blight Whorl, Steel Ring","after":{"Life":4776}}]}}"#;

    fn quick() -> Limits {
        Limits { start: Duration::from_secs(5), load: Duration::from_secs(5), compare: Duration::from_millis(300), memory_mb: 0 }
    }

    #[test]
    fn loads_and_compares_through_the_worker() {
        let script = format!(
            r#"echo '{{"reply":"ready","version":"2.69.1"}}'
            while read -r line; do
              case "$line" in
                *'"op":"load"'*) echo '{BASELINE}' ;;
                *'"op":"compare"'*) echo '{COMPARED}' ;;
                *) exit 0 ;;
              esac
            done"#
        );
        let mut pob = Pob::new(install(), fake(&script)).with_limits(quick());
        assert_eq!(pob.compare("item", None), Err(PobError::NoBuild));
        let base = pob.load_build("<PathOfBuilding/>").unwrap();
        assert_eq!(base.main_skill.as_deref(), Some("Perforate"));
        assert_eq!(pob.version(), Some("2.69.1"));
        let cmp = pob.compare("Rarity: Rare", Some("Ring 2")).unwrap();
        assert_eq!(cmp.slots[0].after.life, Some(4776.0));
        assert_eq!(cmp.changes()[0].1[0].delta(), -185.0);
        assert!(pob.is_running());
    }

    #[test]
    fn a_hung_worker_is_stopped_and_a_crashed_one_started_again() {
        // Answers the load, hangs on the first comparison, and after that (a new process) dies
        // on comparisons; a marker file tells the runs apart.
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("hung");
        let script = format!(
            r#"echo '{{"reply":"ready","version":"1"}}'
            while read -r line; do
              case "$line" in
                *'"op":"load"'*) echo '{BASELINE}' ;;
                *'"op":"compare"'*)
                  if [ -e '{m}' ]; then echo 'Lua panic: out of memory' >&2; exit 3; fi
                  touch '{m}'; exec sleep 30 ;;
              esac
            done"#,
            m = marker.display()
        );
        let mut pob = Pob::new(install(), fake(&script)).with_limits(quick());
        pob.load_build("<PathOfBuilding/>").unwrap();
        assert!(matches!(pob.compare("item", None), Err(PobError::Timeout { what: "compare the item", .. })));
        assert!(!pob.is_running());
        // Started again, the build reloaded, and this time the worker dies.
        match pob.compare("item", None) {
            Err(PobError::Crashed(tail)) => assert!(tail.contains("out of memory"), "{tail}"),
            other => panic!("{other:?}"),
        }
        assert!(!pob.is_running());
    }

    #[test]
    fn start_errors_and_bad_builds_are_reported() {
        let mut pob = Pob::new(install(), fake(r#"echo '{"reply":"error","message":"no Launch.lua"}'"#)).with_limits(quick());
        assert_eq!(pob.load_build("<x/>"), Err(PobError::Start("no Launch.lua".into())));
        assert!(matches!(pob.load_build("not a code!"), Err(PobError::BadBuild(_))));
        let mut pob = Pob::new(install(), WorkerCommand { program: "/nonexistent/sextant".into(), args: vec![] });
        assert!(matches!(pob.load_build("<x/>"), Err(PobError::Start(_))));
        let mut pob = Pob::new(install(), fake("echo 'PoB crashed while loading' >&2; exit 1")).with_limits(quick());
        assert_eq!(pob.load_build("<x/>"), Err(PobError::Start("PoB crashed while loading".into())));
    }
}
