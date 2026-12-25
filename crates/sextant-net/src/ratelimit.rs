//! Client-side rate limiter driven by the `X-Rate-Limit-*` response headers
//! of the official Path of Exile web APIs.
//!
//! The server announces, per response, a *policy* (e.g. `trade-search-request-limit`),
//! the *rules* that apply (`Ip`, `Account`, `Client`), and for every rule a list of
//! windows `hits:period:penalty` plus the current state `hits:period:restricted`.
//! Exceeding a window locks the caller out for `penalty` seconds, so the limiter keeps
//! a safety margin and never lets a request go out when any window would overflow.
//!
//! What a limiter knows can be kept in a file ([`RateLimiter::persist`], [`persist_rate_limits`]),
//! so that a restart during a lockout does not send a request straight into it, and so that
//! two copies of Sextant on one computer (the overlay and `sextant mcp`, say) count each
//! other's requests.

use crate::error::NetError;
use crate::http::HttpResponse;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Monotonic time source; replaceable in tests.
pub trait Clock: Send + Sync {
    /// Monotonic time since an arbitrary origin.
    fn now(&self) -> Duration;
    /// Blocks the calling thread for `d`.
    fn sleep(&self, d: Duration);
    /// Wall-clock time since the Unix epoch, used only to date what is kept in the state file.
    fn wall(&self) -> Duration {
        SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default()
    }
}

/// Real clock.
pub struct SystemClock(Instant);

impl Default for SystemClock {
    fn default() -> Self {
        Self(Instant::now())
    }
}

impl Clock for SystemClock {
    fn now(&self) -> Duration {
        self.0.elapsed()
    }
    fn sleep(&self, d: Duration) {
        std::thread::sleep(d);
    }
}

/// Deterministic clock for tests: `sleep` simply advances time.
pub struct FakeClock {
    now: Mutex<Duration>,
    /// Wall-clock time (since the Unix epoch) when this clock's time was zero.
    wall_at_zero: Duration,
}

impl Default for FakeClock {
    fn default() -> Self {
        Self::with_wall(Duration::from_secs(1_800_000_000))
    }
}

impl FakeClock {
    /// A clock whose time zero is `wall` on the wall clock (since the Unix epoch): two of them
    /// stand for two processes started at different times.
    pub fn with_wall(wall: Duration) -> Self {
        Self { now: Mutex::new(Duration::ZERO), wall_at_zero: wall }
    }

    /// Moves time forward.
    pub fn advance(&self, d: Duration) {
        *self.now.lock().unwrap() += d;
    }
}

impl Clock for FakeClock {
    fn now(&self) -> Duration {
        *self.now.lock().unwrap()
    }
    fn sleep(&self, d: Duration) {
        self.advance(d);
    }
    fn wall(&self) -> Duration {
        self.wall_at_zero + self.now()
    }
}

/// What to do when a request would exceed a window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LimitMode {
    /// Sleep until the request is allowed, unless that takes longer than `max_wait`,
    /// in which case fail with [`NetError::RateLimited`].
    Wait {
        /// Longest acceptable blocking time for one call.
        max_wait: Duration,
    },
    /// Never block: fail immediately with [`NetError::RateLimited`] ("wait N seconds").
    Refuse,
}

/// Limiter tuning.
#[derive(Clone, Copy, Debug)]
pub struct LimiterConfig {
    /// Blocking behaviour.
    pub mode: LimitMode,
    /// Hits kept in reserve per window (a `5:10` window is used as `4:10` with margin 1).
    pub hit_margin: u32,
    /// Extra time added to every window, for a server that counts in whole seconds: its
    /// windows can hold a hit up to a second longer than they say.
    pub time_margin: Duration,
}

impl Default for LimiterConfig {
    fn default() -> Self {
        Self {
            mode: LimitMode::Wait { max_wait: Duration::from_secs(12) },
            hit_margin: 1,
            time_margin: Duration::from_secs(1),
        }
    }
}

/// One window of a rule: at most `max_hits` per `period`, else locked out for `penalty`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RateRule {
    /// Rule name as announced by the server (`Ip`, `Account`, `Client`).
    pub rule: String,
    /// Allowed hits in the period.
    pub max_hits: u32,
    /// Window length.
    pub period: Duration,
    /// Lock-out applied when the window is exceeded.
    pub penalty: Duration,
}

impl RateRule {
    /// Convenience constructor with seconds.
    pub fn new(rule: &str, max_hits: u32, period_secs: u64, penalty_secs: u64) -> Self {
        Self {
            rule: rule.to_string(),
            max_hits,
            period: Duration::from_secs(period_secs),
            penalty: Duration::from_secs(penalty_secs),
        }
    }
}

/// Server-reported usage of one window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuleState {
    /// Rule name.
    pub rule: String,
    /// Hits the server has counted in the window.
    pub hits: u32,
    /// Window length.
    pub period: Duration,
    /// Remaining lock-out, zero when not restricted.
    pub restricted: Duration,
}

/// Rate-limit information extracted from one response.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RateLimitHeaders {
    /// `X-Rate-Limit-Policy`.
    pub policy: Option<String>,
    /// Every window of every rule.
    pub rules: Vec<RateRule>,
    /// Current state of every window.
    pub states: Vec<RuleState>,
    /// `Retry-After`, when present.
    pub retry_after: Option<Duration>,
}

impl RateLimitHeaders {
    /// Parses the rate-limit headers of a response. Malformed parts are skipped.
    pub fn parse(resp: &HttpResponse) -> Self {
        let mut out = RateLimitHeaders {
            policy: resp.header("x-rate-limit-policy").map(|s| s.trim().to_string()).filter(|s| !s.is_empty()),
            retry_after: resp.header("retry-after").and_then(retry_after),
            ..Default::default()
        };
        let Some(rule_names) = resp.header("x-rate-limit-rules") else {
            return out;
        };
        for name in rule_names.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            if let Some(v) = resp.header(&format!("x-rate-limit-{name}")) {
                for (max_hits, period, penalty) in parse_triples(v) {
                    out.rules.push(RateRule { rule: name.to_string(), max_hits, period, penalty });
                }
            }
            if let Some(v) = resp.header(&format!("x-rate-limit-{name}-state")) {
                for (hits, period, restricted) in parse_triples(v) {
                    out.states.push(RuleState { rule: name.to_string(), hits, period, restricted });
                }
            }
        }
        out
    }
}

/// The longest period, penalty or wait a header is believed to name: GGG's longest windows are
/// six hours with penalties up to an hour (`testdata/net/headers_search.txt`), and a larger
/// number (a broken or hostile answer) must not overflow the clock.
const MAX_HEADER_SECS: u64 = 6 * 3600;

/// The most hits a header is believed to allow or report in one window: GGG's largest window
/// allows 1000 (`testdata/net/headers_fetch.txt`), and each hit believed to be in a window is
/// kept in memory, so a much larger number (a broken or hostile answer) must not become
/// billions of entries.
const MAX_HEADER_HITS: u32 = 5000;

/// Seconds from a header, capped at [`MAX_HEADER_SECS`].
fn header_secs(secs: u64) -> Duration {
    Duration::from_secs(secs.min(MAX_HEADER_SECS))
}

/// The wait a `Retry-After` header asks for, in seconds and within reason ([`MAX_HEADER_SECS`]).
/// `None` for the date form, which none of the sites used here sends.
pub(crate) fn retry_after(header: &str) -> Option<Duration> {
    header.trim().parse().ok().map(header_secs)
}

fn parse_triples(v: &str) -> Vec<(u32, Duration, Duration)> {
    v.split(',')
        .filter_map(|part| {
            let mut it = part.trim().split(':').map(|n| n.trim().parse::<u64>());
            match (it.next(), it.next(), it.next()) {
                (Some(Ok(a)), Some(Ok(b)), Some(Ok(c))) => Some((u32::try_from(a).unwrap_or(u32::MAX).min(MAX_HEADER_HITS), header_secs(b), header_secs(c))),
                _ => None,
            }
        })
        .collect()
}

/// Locks a mutex, carrying on with its data when another thread panicked while holding it:
/// the limiter's counts stay usable, where a poisoned lock would stop every later request.
fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// How long the requests after the first one wait for its answer ([`Policy::answered`]): on a
/// connection that does not answer at all, they are let go rather than refused.
const FIRST_ANSWER_WAIT: Duration = Duration::from_secs(5);

/// How often a request held back for the first answer looks again.
const FIRST_ANSWER_POLL: Duration = Duration::from_millis(100);

/// Research prototype: whether the server's counts also put right the hits known here.
#[doc(hidden)]
pub static RECONCILE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

struct Window {
    rule: RateRule,
    /// Times of hits believed to be inside the server's window (ours plus
    /// "phantom" hits that the server reported but we did not send).
    hits: VecDeque<Duration>,
    /// Hits that another process (or an earlier run) wrote to the state file, oldest first.
    /// Replaced each time the file is read, never written back as this limiter's own.
    foreign: Vec<Duration>,
}

impl Window {
    /// The hits counted against the window.
    fn len(&self) -> usize {
        self.hits.len() + self.foreign.len()
    }

    /// The `n`th oldest hit, this limiter's and other processes' together.
    fn nth(&self, n: usize) -> Option<Duration> {
        if self.foreign.is_empty() {
            return self.hits.get(n).copied();
        }
        let mut all: Vec<Duration> = self.hits.iter().chain(&self.foreign).copied().collect();
        all.sort_unstable();
        all.get(n).copied()
    }
}

#[derive(Default)]
struct Policy {
    windows: Vec<Window>,
    /// Requests sent and not answered yet. The server counts one when it arrives, which on a
    /// slow connection is later than it was sent: until the answer is here, it takes up room
    /// in every window as if it arrived this instant.
    under_way: usize,
    /// When the request that is (or was last) alone under way was sent.
    sent_alone: Duration,
    /// Whether the server has answered since this limiter was made. Until then the requests
    /// of an earlier run of Sextant, or a lockout it ran into, are unknown: the first request
    /// goes out alone, and its answer says how full the windows are.
    answered: bool,
    blocked_until: Option<Duration>,
    /// The latest lockout that another process (or an earlier run) wrote to the state file.
    foreign_blocked: Option<Duration>,
    /// Whether the windows are the server's own, from its headers, rather than the defaults
    /// built into Sextant.
    learned: bool,
}

impl Policy {
    fn set_rules(&mut self, rules: &[RateRule]) {
        let mut old: Vec<Window> = std::mem::take(&mut self.windows);
        for r in rules {
            let (hits, foreign) = old
                .iter()
                .position(|w| w.rule.rule == r.rule && w.rule.period == r.period)
                .map(|i| {
                    let w = old.swap_remove(i);
                    (w.hits, w.foreign)
                })
                .unwrap_or_default();
            self.windows.push(Window { rule: r.clone(), hits, foreign });
        }
    }

    fn prune(&mut self, now: Duration, margin: Duration) {
        for w in &mut self.windows {
            let keep = w.rule.period + margin;
            while w.hits.front().is_some_and(|t| *t + keep <= now) {
                w.hits.pop_front();
            }
            w.foreign.retain(|t| *t + keep > now);
        }
        if self.blocked_until.is_some_and(|t| t <= now) {
            self.blocked_until = None;
        }
        if self.foreign_blocked.is_some_and(|t| t <= now) {
            self.foreign_blocked = None;
        }
    }

    /// How long until one more request fits in every window.
    fn wait(&mut self, now: Duration, cfg: &LimiterConfig) -> Duration {
        self.prune(now, cfg.time_margin);
        let blocked = self.blocked_until.max(self.foreign_blocked);
        let mut wait = blocked.map(|t| t.saturating_sub(now)).unwrap_or_default();
        if !self.answered && self.under_way > 0 && now < self.sent_alone + FIRST_ANSWER_WAIT {
            wait = wait.max(FIRST_ANSWER_POLL);
        }
        for w in &self.windows {
            let limit = w.rule.max_hits.saturating_sub(cfg.hit_margin).max(1) as usize;
            let used = w.len() + self.under_way;
            if used >= limit {
                let leaves = w.nth(used - limit).unwrap_or(now);
                let release = leaves + w.rule.period + cfg.time_margin;
                wait = wait.max(release.saturating_sub(now));
            }
        }
        wait
    }

    /// Whether the answer being read was to the only request since it was sent: then the counts in
    /// it cover every hit known here. Never with another process's hits about.
    fn answers_for_all(&self) -> bool {
        self.under_way == 0 && self.windows.iter().all(|w| w.foreign.is_empty() && w.hits.iter().rev().take_while(|t| **t >= self.sent_alone).count() == 1)
    }

    /// Hits of others are only known by the server's counts, and dated when first seen, which is
    /// later than they were made. Its later counts tell more: hits it no longer counts have left the
    /// window, and those a shorter window does not count are older than that window. The newest
    /// hits here are never dated before the server's, so it is the oldest that are put right.
    fn reconcile(&mut self, states: &[RuleState], now: Duration, margin: Duration) {
        for w in &mut self.windows {
            let of_rule = || states.iter().filter(|s| s.rule == w.rule.rule);
            let Some(own) = of_rule().find(|s| s.period == w.rule.period) else { continue };
            while w.hits.len() > own.hits as usize {
                w.hits.pop_front();
            }
            for shorter in of_rule().filter(|s| s.period < w.rule.period) {
                let latest = (now + margin).saturating_sub(shorter.period);
                let older = w.hits.len().saturating_sub(shorter.hits as usize);
                for t in w.hits.iter_mut().take(older) {
                    *t = (*t).min(latest);
                }
            }
        }
    }

    fn record(&mut self, now: Duration) {
        for w in &mut self.windows {
            w.hits.push_back(now);
        }
    }

    fn send(&mut self, now: Duration) {
        if self.under_way == 0 {
            self.sent_alone = now;
        }
        self.under_way += 1;
    }
}

#[derive(Default)]
struct Inner {
    endpoint_policy: HashMap<String, String>,
    policies: HashMap<String, Policy>,
    /// Where the state is kept between runs, when it is.
    store: Option<Store>,
}

/// The name of the state file in Sextant's state folder ([`persist_rate_limits`]).
pub const STATE_FILE: &str = "rate-limits.json";

/// Keeps the state of every shared limiter of `www.pathofexile.com` (trade, stash and
/// characters, merchant history) in [`STATE_FILE`] in `state_dir`. Every process that sends
/// requests to the site calls this once at start, before its first request: the overlay and
/// `sextant mcp` then share one budget, and a restart remembers a lockout.
pub fn persist_rate_limits(state_dir: &Path) {
    let path = state_dir.join(STATE_FILE);
    RateLimiter::global().persist(&path, "trade");
    crate::stash::stash_limiter().persist(&path, "stash");
    crate::merchant::merchant_limiter().persist(&path, "merchant");
}

/// The limiter's times are the clock's plus this, so that a hit from before this process began
/// (read back from the state file) still has a place on the time line: no window is longer.
const BIAS: Duration = Duration::from_secs(2 * MAX_HEADER_SECS);

/// How long an entry of a limiter that no process takes in any more stays in the state file.
const FORGET_AFTER: Duration = Duration::from_secs(30 * 86_400);

/// The largest state file read, and the most entries taken in from it: a damaged or hostile
/// file must not take much memory or time.
const MAX_FILE_BYTES: u64 = 1 << 20;
const MAX_WRITERS: usize = 64;

/// The state file: one entry per limiter of each process that has written it.
#[derive(Serialize, Deserialize, Default)]
struct StateFile {
    #[serde(default)]
    writers: Vec<SavedLimiter>,
}

/// What one limiter of one process wrote. Times are milliseconds since the Unix epoch.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
struct SavedLimiter {
    /// The limiter's name (`trade`, `stash`, `merchant`): limiters take in only their namesakes.
    limiter: String,
    /// Tells this process's entry from the others'.
    id: String,
    saved_ms: u64,
    #[serde(default)]
    endpoints: BTreeMap<String, String>,
    #[serde(default)]
    policies: BTreeMap<String, SavedPolicy>,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
struct SavedPolicy {
    /// Whether the windows are the server's, from its headers.
    #[serde(default)]
    learned: bool,
    #[serde(default)]
    windows: Vec<SavedWindow>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    blocked_until_ms: Option<u64>,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
struct SavedWindow {
    rule: String,
    max_hits: u32,
    period_s: u64,
    penalty_s: u64,
    /// The hits counted against the window, this process's own and those the server reported.
    #[serde(default)]
    hits_ms: Vec<u64>,
}

impl SavedWindow {
    fn rule(&self) -> RateRule {
        RateRule { rule: self.rule.clone(), max_hits: self.max_hits.min(MAX_HEADER_HITS), period: header_secs(self.period_s), penalty: header_secs(self.penalty_s) }
    }
}

impl SavedLimiter {
    /// Whether nothing in the entry can hold a request back any more at `wall` (since the epoch).
    fn spent(&self, wall: Duration, margin: Duration) -> bool {
        self.policies.values().all(|p| {
            p.blocked_until_ms.is_none_or(|t| Duration::from_millis(t) <= wall)
                && p.windows.iter().all(|w| w.hits_ms.iter().all(|t| Duration::from_millis(*t) + header_secs(w.period_s) + margin <= wall))
        })
    }
}

fn millis(d: Duration) -> u64 {
    u64::try_from(d.as_millis()).unwrap_or(u64::MAX)
}

/// Where a limiter keeps its state.
struct Store {
    path: PathBuf,
    name: String,
    id: String,
    /// Wall-clock time (since the epoch) at the limiter's time zero.
    base: Duration,
    /// Length and modification time of the file when this limiter last read or wrote it.
    seen: Option<(u64, SystemTime)>,
}

impl Store {
    fn wall(&self, t: Duration) -> u64 {
        millis(self.base + t)
    }

    fn time(&self, wall_ms: u64) -> Duration {
        Duration::from_millis(wall_ms).saturating_sub(self.base)
    }

    fn stamp(&self) -> Option<(u64, SystemTime)> {
        let m = std::fs::metadata(&self.path).ok()?;
        Some((m.len(), m.modified().ok()?))
    }

    fn changed(&self) -> bool {
        self.stamp() != self.seen
    }

    /// Locks the file against the other processes' writes, until the returned handle is dropped.
    /// `None` when locking is impossible: then the limiter carries on unlocked.
    fn lock(&self) -> Option<std::fs::File> {
        let mut name = self.path.file_name()?.to_os_string();
        name.push(".lock");
        if let Some(dir) = self.path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let f = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(self.path.with_file_name(name)).ok()?;
        f.lock().ok()?;
        Some(f)
    }

    /// The file as it is now; empty when it is missing, too large or damaged.
    fn read(&mut self) -> StateFile {
        self.seen = self.stamp();
        let Ok(f) = std::fs::File::open(&self.path) else { return StateFile::default() };
        let mut text = String::new();
        if std::io::Read::read_to_string(&mut std::io::Read::take(f, MAX_FILE_BYTES + 1), &mut text).is_err() || text.len() as u64 > MAX_FILE_BYTES {
            return StateFile::default();
        }
        let mut file: StateFile = serde_json::from_str(&text).unwrap_or_default();
        file.writers.truncate(MAX_WRITERS);
        file
    }

    /// Replaces the file: written beside it and renamed over it, so a reader never sees half.
    fn write(&mut self, file: &StateFile) {
        let Ok(json) = serde_json::to_vec_pretty(file) else { return };
        let Some(name) = self.path.file_name() else { return };
        let mut tmp = name.to_os_string();
        tmp.push(format!(".{}.tmp", std::process::id()));
        let tmp = self.path.with_file_name(tmp);
        if let Some(dir) = self.path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if std::fs::write(&tmp, json).and_then(|()| std::fs::rename(&tmp, &self.path)).is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        self.seen = self.stamp();
    }
}

impl Inner {
    /// Takes in what the other processes (and earlier runs) wrote, replacing what was taken in
    /// before. Their learned windows replace built-in defaults; their lockouts count, but never
    /// for longer than the policy's longest penalty from now.
    fn take_in(&mut self, file: &StateFile, store: &Store, now: Duration, cfg: &LimiterConfig) {
        for p in self.policies.values_mut() {
            p.foreign_blocked = None;
            for w in &mut p.windows {
                w.foreign.clear();
            }
        }
        for other in file.writers.iter().filter(|w| w.limiter == store.name && w.id != store.id) {
            for (endpoint, policy) in &other.endpoints {
                let learned = other.policies.get(policy).is_some_and(|p| p.learned);
                if learned || !self.endpoint_policy.contains_key(endpoint) {
                    self.endpoint_policy.insert(endpoint.clone(), policy.clone());
                }
            }
            for (name, saved) in &other.policies {
                let p = self.policies.entry(name.clone()).or_default();
                let rules: Vec<RateRule> = saved.windows.iter().take(64).map(SavedWindow::rule).collect();
                if !rules.is_empty() && ((saved.learned && !p.learned) || p.windows.is_empty()) {
                    p.set_rules(&rules);
                    p.learned |= saved.learned;
                }
                for sw in &saved.windows {
                    let rule = sw.rule();
                    let Some(w) = p.windows.iter_mut().find(|w| w.rule.rule == rule.rule && w.rule.period == rule.period) else { continue };
                    let keep = w.rule.period + cfg.time_margin;
                    // A hit dated after now (a clock set back) counts as made now.
                    w.foreign.extend(sw.hits_ms.iter().rev().take(MAX_HEADER_HITS as usize).map(|t| store.time(*t).min(now)).filter(|t| *t + keep > now));
                }
                if let Some(t) = saved.blocked_until_ms {
                    let longest = p.windows.iter().map(|w| w.rule.penalty).max().unwrap_or(Duration::from_secs(MAX_HEADER_SECS));
                    let until = store.time(t).min(now + longest + cfg.time_margin);
                    if until > now {
                        p.foreign_blocked = Some(p.foreign_blocked.map_or(until, |b| b.max(until)));
                    }
                }
            }
        }
        for p in self.policies.values_mut() {
            for w in &mut p.windows {
                w.foreign.sort_unstable();
            }
        }
    }

    /// This limiter's own part of the file: the policies it has hits, a lockout or the server's
    /// windows for. A request under way counts as a hit made when it was sent.
    fn own(&mut self, store: &Store, now: Duration, cfg: &LimiterConfig) -> SavedLimiter {
        let mut policies = BTreeMap::new();
        for (name, p) in &mut self.policies {
            p.prune(now, cfg.time_margin);
            let busy = p.blocked_until.is_some() || p.under_way > 0 || p.windows.iter().any(|w| !w.hits.is_empty());
            if !busy && !p.learned {
                continue;
            }
            let windows = p
                .windows
                .iter()
                .map(|w| SavedWindow {
                    rule: w.rule.rule.clone(),
                    max_hits: w.rule.max_hits,
                    period_s: w.rule.period.as_secs(),
                    penalty_s: w.rule.penalty.as_secs(),
                    hits_ms: w.hits.iter().copied().chain(std::iter::repeat_n(p.sent_alone, p.under_way)).map(|t| store.wall(t)).collect(),
                })
                .collect();
            policies.insert(name.clone(), SavedPolicy { learned: p.learned, windows, blocked_until_ms: p.blocked_until.map(|t| store.wall(t)) });
        }
        let endpoints = self.endpoint_policy.iter().filter(|(_, p)| policies.contains_key(*p)).map(|(e, p)| (e.clone(), p.clone())).collect();
        SavedLimiter { limiter: store.name.clone(), id: store.id.clone(), saved_ms: store.wall(now), endpoints, policies }
    }

    /// Writes this limiter's part of the file, if it changed, dropping entries nobody needs.
    fn write_own(&mut self, store: &mut Store, file: &mut StateFile, now: Duration, cfg: &LimiterConfig) {
        let mut own = self.own(store, now, cfg);
        let wall = Duration::from_millis(own.saved_ms);
        let before = file.writers.iter().position(|w| w.limiter == store.name && w.id == store.id);
        let unchanged = match before {
            Some(i) => {
                own.saved_ms = file.writers[i].saved_ms;
                file.writers[i] == own
            }
            None => own.policies.is_empty(),
        };
        // An entry of this limiter's namesakes that holds nothing back was taken in already (its
        // learned windows now are this limiter's too); one of another limiter is kept a while,
        // for the process that will take it in.
        let stale = |w: &SavedLimiter| {
            if w.limiter == store.name {
                w.id != store.id && w.spent(wall, cfg.time_margin.max(Duration::from_secs(1)))
            } else {
                Duration::from_millis(w.saved_ms) + FORGET_AFTER < wall
            }
        };
        if unchanged && !file.writers.iter().any(stale) {
            return;
        }
        own.saved_ms = millis(wall);
        file.writers.retain(|w| !stale(w) && !(w.limiter == store.name && w.id == store.id));
        if !own.policies.is_empty() {
            file.writers.push(own);
        }
        store.write(file);
    }
}

/// Usage of one window, for display.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowSnapshot {
    /// The window definition.
    pub rule: RateRule,
    /// Hits currently counted against it.
    pub used: u32,
}

/// State of one policy, for display.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PolicySnapshot {
    /// Policy name.
    pub policy: String,
    /// Windows and their usage.
    pub windows: Vec<WindowSnapshot>,
    /// Remaining lock-out, if any.
    pub blocked_for: Option<Duration>,
}

/// Thread-safe limiter shared by every client that talks to the same host.
///
/// PoE1 and PoE2 trade endpoints share the same server-side policies, so both
/// [`crate::TradeClient`]s should use the same limiter (the default is [`RateLimiter::global`]).
pub struct RateLimiter {
    cfg: Mutex<LimiterConfig>,
    clock: Arc<dyn Clock>,
    inner: Mutex<Inner>,
}

impl RateLimiter {
    /// Limiter on the system clock.
    pub fn new(cfg: LimiterConfig) -> Self {
        Self::with_clock(cfg, Arc::new(SystemClock::default()))
    }

    /// Limiter on a custom clock (tests).
    pub fn with_clock(cfg: LimiterConfig, clock: Arc<dyn Clock>) -> Self {
        Self { cfg: Mutex::new(cfg), clock, inner: Mutex::new(Inner::default()) }
    }

    /// The limiter's time: the clock's, moved on by [`BIAS`].
    fn now(&self) -> Duration {
        self.clock.now() + BIAS
    }

    /// Keeps this limiter's state in the file at `path`, under `name` (one file can hold several
    /// limiters), and takes in what is there already: the hits and lockouts of an earlier run,
    /// and of other processes that keep the same limiter in the same file. From then on the
    /// file is read again before every request and written after every change, so two
    /// processes share one budget. A file that cannot be read or written is ignored.
    pub fn persist(&self, path: &Path, name: &str) {
        static COUNT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let cfg = self.config();
        let now = self.now();
        let wall = self.clock.wall();
        let store = Store {
            path: path.to_path_buf(),
            name: name.to_string(),
            id: format!("{:x}-{:x}-{n}", std::process::id(), wall.as_nanos()),
            base: wall.saturating_sub(now),
            seen: None,
        };
        let mut inner = lock(&self.inner);
        inner.store = Some(store);
        self.shared(&mut inner, now, &cfg, |_| ());
    }

    /// Runs `f` on the state with what other processes wrote to the state file taken in, then
    /// writes this limiter's own part back if `f` changed it. The file stays locked meanwhile,
    /// so that two processes cannot both take the last free slot.
    fn shared<R>(&self, inner: &mut Inner, now: Duration, cfg: &LimiterConfig, f: impl FnOnce(&mut Inner) -> R) -> R {
        let Some(mut store) = inner.store.take() else { return f(inner) };
        let _lock = store.lock();
        let mut file = store.read();
        inner.take_in(&file, &store, now, cfg);
        let out = f(inner);
        inner.write_own(&mut store, &mut file, now, cfg);
        inner.store = Some(store);
        out
    }

    /// Takes in the state file again if another process has written it since it was last read.
    fn refresh(&self, inner: &mut Inner, now: Duration, cfg: &LimiterConfig) {
        let Some(mut store) = inner.store.take() else { return };
        if store.changed() {
            let file = store.read();
            inner.take_in(&file, &store, now, cfg);
        }
        inner.store = Some(store);
    }

    /// Process-wide limiter for `www.pathofexile.com`, pre-seeded with the trade policies.
    pub fn global() -> Arc<RateLimiter> {
        static GLOBAL: OnceLock<Arc<RateLimiter>> = OnceLock::new();
        GLOBAL
            .get_or_init(|| {
                let l = RateLimiter::new(LimiterConfig::default());
                l.seed_trade_defaults();
                Arc::new(l)
            })
            .clone()
    }

    /// Registers the trade-API policies as observed in December 2026, so the very first
    /// requests are already paced. Real headers replace these as soon as they arrive.
    pub fn seed_trade_defaults(&self) {
        self.set_default_policy(
            "search",
            "trade-search-request-limit",
            &[RateRule::new("Ip", 5, 10, 60), RateRule::new("Ip", 15, 60, 300), RateRule::new("Ip", 30, 300, 1800)],
        );
        self.set_default_policy(
            "fetch",
            "trade-fetch-request-limit",
            &[RateRule::new("Ip", 12, 4, 10), RateRule::new("Ip", 16, 12, 300), RateRule::new("Ip", 50, 300, 300)],
        );
        self.set_default_policy(
            "exchange",
            "trade-exchange-request-limit",
            &[RateRule::new("Ip", 5, 15, 60), RateRule::new("Ip", 10, 90, 300), RateRule::new("Ip", 30, 300, 1800)],
        );
        // Undocumented endpoints: stay very conservative until headers say otherwise.
        self.set_default_policy("whisper", "trade-whisper-request-limit", &[RateRule::new("Ip", 3, 10, 60)]);
        self.set_default_policy("data", "trade-data-request-limit", &[RateRule::new("Ip", 4, 4, 60)]);
        self.set_default_policy("leagues", "league-list-request-limit", &[RateRule::new("Ip", 4, 4, 60)]);
    }

    /// Changes the blocking behaviour and margins.
    pub fn set_config(&self, cfg: LimiterConfig) {
        *lock(&self.cfg) = cfg;
    }

    /// Current configuration.
    pub fn config(&self) -> LimiterConfig {
        *lock(&self.cfg)
    }

    /// Associates `endpoint` with `policy` and gives it initial rules, unless the
    /// policy is already known from real headers.
    pub fn set_default_policy(&self, endpoint: &str, policy: &str, rules: &[RateRule]) {
        let mut inner = lock(&self.inner);
        inner.endpoint_policy.insert(endpoint.to_string(), policy.to_string());
        let p = inner.policies.entry(policy.to_string()).or_default();
        if p.windows.is_empty() {
            p.set_rules(rules);
        }
    }

    /// How long a request to `endpoint` would have to wait right now.
    pub fn wait_time(&self, endpoint: &str) -> Duration {
        let cfg = self.config();
        let now = self.now();
        let mut inner = lock(&self.inner);
        self.refresh(&mut inner, now, &cfg);
        let Some(name) = inner.endpoint_policy.get(endpoint).cloned() else {
            return Duration::ZERO;
        };
        inner.policies.get_mut(&name).map(|p| p.wait(now, &cfg)).unwrap_or_default()
    }

    /// Reserves one request slot for `endpoint`, blocking or failing according to the
    /// configured [`LimitMode`]. Counts the request as arriving at once: requests that can
    /// take a while go through [`RateLimiter::run`].
    pub fn acquire(&self, endpoint: &str) -> Result<(), NetError> {
        self.take(endpoint, |p, now| p.record(now)).map(|_| ())
    }

    /// Waits for (or is refused) a free slot of `endpoint` and takes it with `book`. Returns
    /// the policy the slot belongs to (`None` when nothing is known of the endpoint yet, and
    /// nothing was taken).
    fn take(&self, endpoint: &str, book: impl Fn(&mut Policy, Duration)) -> Result<Option<String>, NetError> {
        let cfg = self.config();
        let mut waited = Duration::ZERO;
        loop {
            let (wait, policy) = {
                let now = self.now();
                let mut inner = lock(&self.inner);
                let step = self.shared(&mut inner, now, &cfg, |inner| {
                    let Some(name) = inner.endpoint_policy.get(endpoint).cloned() else {
                        return Ok(None); // nothing known yet; the response will teach us
                    };
                    let p = inner.policies.entry(name.clone()).or_default();
                    let wait = p.wait(now, &cfg);
                    if wait.is_zero() {
                        book(p, now);
                        return Ok(Some(name));
                    }
                    Err((wait, name))
                });
                match step {
                    Ok(taken) => return Ok(taken),
                    Err(waiting) => waiting,
                }
            };
            let refuse = match cfg.mode {
                LimitMode::Refuse => true,
                LimitMode::Wait { max_wait } => waited + wait > max_wait,
            };
            if refuse {
                return Err(NetError::RateLimited { retry_after: wait, policy: Some(policy), local: true });
            }
            self.clock.sleep(wait);
            waited += wait;
        }
    }

    /// Takes a slot for `endpoint` (as [`RateLimiter::acquire`] does) and runs the request. The
    /// hit is dated when the answer is in, which is never before the server counted it: dated
    /// when the request was sent, it would leave the windows here before it leaves the
    /// server's, and a slow connection would run into the limits.
    ///
    /// The slot is given back when the request never reached the server
    /// ([`NetError::never_sent`]): the server did not count it, and on a flaky connection such
    /// slots would otherwise hold later requests back.
    pub fn run<T>(&self, endpoint: &str, request: impl FnOnce() -> Result<T, NetError>) -> Result<T, NetError> {
        /// Ends the request's time under way, also when its thread panics.
        struct UnderWay<'a> {
            limiter: &'a RateLimiter,
            policy: Option<String>,
            counted: bool,
        }
        impl Drop for UnderWay<'_> {
            fn drop(&mut self) {
                let Some(name) = self.policy.take() else { return };
                let cfg = self.limiter.config();
                let now = self.limiter.now();
                let mut inner = lock(&self.limiter.inner);
                self.limiter.shared(&mut inner, now, &cfg, |inner| {
                    if let Some(p) = inner.policies.get_mut(&name) {
                        p.under_way = p.under_way.saturating_sub(1);
                        if self.counted {
                            p.record(now);
                        }
                    }
                });
            }
        }
        let policy = self.take(endpoint, Policy::send)?;
        let mut slot = UnderWay { limiter: self, policy, counted: true };
        let result = request();
        slot.counted = !result.as_ref().is_err_and(NetError::never_sent);
        result
    }

    /// Feeds the headers of a response back into the limiter. Returns the lock-out
    /// duration when the response was a 429 (or reports an active restriction).
    pub fn update(&self, endpoint: &str, resp: &HttpResponse) -> Option<Duration> {
        let cfg = self.config();
        let h = RateLimitHeaders::parse(resp);
        let now = self.now();
        let mut inner = lock(&self.inner);
        self.shared(&mut inner, now, &cfg, |inner| Self::take_headers(inner, endpoint, resp.status, &h, now, &cfg))
    }

    /// [`RateLimiter::update`] on the state.
    fn take_headers(inner: &mut Inner, endpoint: &str, status: u16, h: &RateLimitHeaders, now: Duration, cfg: &LimiterConfig) -> Option<Duration> {
        let name = match &h.policy {
            Some(p) => {
                // A policy met for the first time without its rules keeps the windows the
                // endpoint had, rather than going unlimited.
                let before = inner.endpoint_policy.insert(endpoint.to_string(), p.clone());
                if h.rules.is_empty()
                    && inner.policies.get(p).is_none_or(|n| n.windows.is_empty())
                    && let Some(rules) = before.and_then(|b| inner.policies.get(&b)).map(|b| b.windows.iter().map(|w| w.rule.clone()).collect::<Vec<_>>())
                {
                    inner.policies.entry(p.clone()).or_default().set_rules(&rules);
                }
                p.clone()
            }
            None => match inner.endpoint_policy.get(endpoint) {
                Some(p) => p.clone(),
                None if status == 429 => {
                    let p = format!("unknown:{endpoint}");
                    inner.endpoint_policy.insert(endpoint.to_string(), p.clone());
                    p
                }
                None => return None,
            },
        };
        let p = inner.policies.entry(name).or_default();
        if !h.rules.is_empty() {
            p.set_rules(&h.rules);
            p.learned = true;
        }
        p.answered = true;
        p.prune(now, cfg.time_margin);
        let mut block = Duration::ZERO;
        let exact = RECONCILE.load(std::sync::atomic::Ordering::Relaxed) && p.answers_for_all();
        for s in &h.states {
            if let Some(w) = p.windows.iter_mut().find(|w| w.rule.rule == s.rule && w.rule.period == s.period) {
                // Hits we did not send (another tool or a browser on the same IP/account); more
                // than the window holds says no more than a full window does. A request of ours
                // still under way may be among those counted, and so are the hits another copy
                // of Sextant wrote to the state file.
                for _ in (w.len() + p.under_way)..(s.hits.min(w.rule.max_hits) as usize) {
                    w.hits.push_back(now);
                }
            }
            block = block.max(s.restricted);
        }
        if exact && status != 429 {
            p.reconcile(&h.states, now, cfg.time_margin);
        }
        if status == 429 {
            let fallback = p.windows.iter().map(|w| w.rule.penalty).filter(|d| !d.is_zero()).min().unwrap_or(Duration::from_secs(60));
            block = block.max(h.retry_after.unwrap_or(if block.is_zero() { fallback } else { block }));
            // A refusal always holds the next request back a little.
            block = block.max(Duration::from_secs(1));
        }
        if block.is_zero() {
            return None;
        }
        let until = now + block + cfg.time_margin;
        p.blocked_until = Some(p.blocked_until.map_or(until, |t| t.max(until)));
        Some(block)
    }

    /// Current state of every known policy, for a status display.
    pub fn snapshot(&self) -> Vec<PolicySnapshot> {
        let cfg = self.config();
        let now = self.now();
        let mut inner = lock(&self.inner);
        self.refresh(&mut inner, now, &cfg);
        let mut out: Vec<PolicySnapshot> = inner
            .policies
            .iter_mut()
            .map(|(name, p)| {
                p.prune(now, cfg.time_margin);
                PolicySnapshot {
                    policy: name.clone(),
                    windows: p
                        .windows
                        .iter()
                        .map(|w| WindowSnapshot { rule: w.rule.clone(), used: (w.len() + p.under_way) as u32 })
                        .collect(),
                    blocked_for: p.blocked_until.max(p.foreign_blocked).map(|t| t.saturating_sub(now)),
                }
            })
            .collect();
        out.sort_by(|a, b| a.policy.cmp(&b.policy));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: fn(u64) -> Duration = Duration::from_secs;

    fn resp(status: u16, headers: &[(&str, &str)]) -> HttpResponse {
        HttpResponse {
            status,
            headers: headers.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
            body: String::new(),
        }
    }

    fn search_resp(state: &str) -> HttpResponse {
        resp(
            200,
            &[
                ("X-Rate-Limit-Policy", "trade-search-request-limit"),
                ("X-Rate-Limit-Rules", "Ip"),
                ("X-Rate-Limit-Ip", "5:10:60,15:60:300,30:300:1800"),
                ("X-Rate-Limit-Ip-State", state),
            ],
        )
    }

    fn limiter(mode: LimitMode) -> (Arc<FakeClock>, RateLimiter) {
        let clock = Arc::new(FakeClock::default());
        let cfg = LimiterConfig { mode, hit_margin: 1, time_margin: Duration::from_millis(500) };
        (clock.clone(), RateLimiter::with_clock(cfg, clock))
    }

    #[test]
    fn later_counts_put_right_hits_of_others() {
        let clock = Arc::new(FakeClock::default());
        let l = RateLimiter::with_clock(LimiterConfig::default(), clock.clone());
        l.seed_trade_defaults();
        let ask = |state: &str| {
            l.run("search", || Ok(())).unwrap();
            l.update("search", &search_resp(state));
        };
        // A browser made 28 searches, all of them more than a minute ago: with ours the window is
        // full, and they leave it 240 s from now at the latest, not 300.
        ask("1:10:0,1:60:0,29:300:0");
        assert_eq!(l.wait_time("search"), S(242));
        clock.advance(S(242));
        // The site counts only this one: nothing of the others is left.
        ask("1:10:0,1:60:0,1:300:0");
        let used = |l: &RateLimiter| l.snapshot().iter().find(|p| p.policy == "trade-search-request-limit").unwrap().windows.iter().map(|w| w.used).collect::<Vec<_>>();
        assert_eq!(used(&l), [1, 1, 1]);
        // An answer to one of two requests under way may not count the other: nothing is dropped.
        l.run("search", || {
            l.run("search", || Ok(())).unwrap();
            l.update("search", &search_resp("1:10:0,1:60:0,1:300:0"));
            Ok(())
        })
        .unwrap();
        l.update("search", &search_resp("1:10:0,1:60:0,1:300:0"));
        assert_eq!(used(&l), [3, 3, 3]);
    }

    #[test]
    fn parses_headers_with_multiple_rules() {
        let r = resp(
            429,
            &[
                ("x-rate-limit-policy", "trade-search-request-limit"),
                ("x-rate-limit-rules", "Account,Ip"),
                ("x-rate-limit-account", "3:5:60"),
                ("x-rate-limit-account-state", "4:5:60"),
                ("x-rate-limit-ip", "8:10:60,15:60:120,garbage"),
                ("x-rate-limit-ip-state", "1:10:0,1:60:0"),
                ("retry-after", "60"),
            ],
        );
        let h = RateLimitHeaders::parse(&r);
        assert_eq!(h.policy.as_deref(), Some("trade-search-request-limit"));
        assert_eq!(h.rules.len(), 3);
        assert_eq!(h.rules[0], RateRule::new("Account", 3, 5, 60));
        assert_eq!(h.rules[2], RateRule::new("Ip", 15, 60, 120));
        assert_eq!(h.states[0].restricted, S(60));
        assert_eq!(h.retry_after, Some(S(60)));
    }

    #[test]
    fn unknown_endpoint_is_allowed_then_learned() {
        let (_c, l) = limiter(LimitMode::Refuse);
        l.acquire("search").unwrap();
        assert_eq!(l.update("search", &search_resp("1:10:0,1:60:0,1:300:0")), None);
        let snap = l.snapshot();
        assert_eq!(snap.len(), 1);
        assert_eq!(snap[0].windows.len(), 3);
        // The server counted the request we sent before knowing the policy.
        assert_eq!(snap[0].windows[0].used, 1);
    }

    #[test]
    fn refuse_mode_keeps_one_hit_in_reserve() {
        let (clock, l) = limiter(LimitMode::Refuse);
        l.seed_trade_defaults();
        // 5:10 window with margin 1 => four requests pass, the fifth is refused.
        for i in 1..=4u32 {
            l.acquire("search").unwrap();
            l.update("search", &search_resp(&format!("{i}:10:0,{i}:60:0,{i}:300:0")));
            clock.advance(S(1));
        }
        let err = l.acquire("search").unwrap_err();
        match err {
            NetError::RateLimited { retry_after, local, policy } => {
                assert!(local);
                assert_eq!(policy.as_deref(), Some("trade-search-request-limit"));
                // First hit at t=0 leaves the window at t=10 (+0.5 s margin); now t=4.
                assert_eq!(retry_after, Duration::from_millis(6500));
            }
            other => panic!("unexpected {other:?}"),
        }
        assert_eq!(l.wait_time("search"), Duration::from_millis(6500));
        clock.advance(Duration::from_millis(6500));
        l.acquire("search").unwrap();
    }

    #[test]
    fn wait_mode_sleeps_exactly_until_window_frees() {
        let (clock, l) = limiter(LimitMode::Wait { max_wait: S(120) });
        l.seed_trade_defaults();
        for _ in 0..4 {
            l.acquire("search").unwrap();
        }
        assert_eq!(clock.now(), S(0));
        l.acquire("search").unwrap();
        assert_eq!(clock.now(), Duration::from_millis(10_500));
        // The sliding window never holds more than 4 hits in any 10 s span.
        for _ in 0..20 {
            l.acquire("search").unwrap();
        }
        let snap = l.snapshot();
        let p = snap.iter().find(|p| p.policy == "trade-search-request-limit").unwrap();
        assert!(p.windows[0].used <= 4);
        // 15:60 window (limit 14): 25 requests need more than a minute.
        assert!(clock.now() > S(60));
    }

    #[test]
    fn wait_mode_gives_up_beyond_max_wait() {
        let (clock, l) = limiter(LimitMode::Wait { max_wait: S(2) });
        l.seed_trade_defaults();
        for _ in 0..4 {
            l.acquire("search").unwrap();
        }
        let err = l.acquire("search").unwrap_err();
        assert_eq!(err.retry_after(), Some(Duration::from_millis(10_500)));
        assert_eq!(clock.now(), S(0), "must not sleep when the wait exceeds max_wait");
    }

    #[test]
    fn server_state_from_other_clients_is_respected() {
        let (clock, l) = limiter(LimitMode::Refuse);
        l.acquire("search").unwrap();
        // A browser on the same IP already used three hits of the 10 s window.
        l.update("search", &search_resp("4:10:0,4:60:0,4:300:0"));
        let err = l.acquire("search").unwrap_err();
        assert_eq!(err.retry_after(), Some(Duration::from_millis(10_500)));
        clock.advance(S(11));
        l.acquire("search").unwrap();
    }

    #[test]
    fn http_429_blocks_until_retry_after() {
        let (clock, l) = limiter(LimitMode::Wait { max_wait: S(5) });
        l.acquire("search").unwrap();
        let mut r = search_resp("6:10:60,6:60:0,6:300:0");
        r.status = 429;
        r.headers.push(("Retry-After".into(), "60".into()));
        assert_eq!(l.update("search", &r), Some(S(60)));
        // Waiting 60 s exceeds max_wait: refuse instead of retrying early.
        let err = l.acquire("search").unwrap_err();
        assert_eq!(err.retry_after(), Some(Duration::from_millis(60_500)));
        assert_eq!(clock.now(), S(0));
        clock.advance(S(50));
        assert!(l.acquire("search").is_err());
        assert_eq!(clock.now(), S(50));
        clock.advance(S(8));
        // 2.5 s left: short enough to wait out, and the request goes only after the lock-out.
        l.acquire("search").unwrap();
        assert_eq!(clock.now(), Duration::from_millis(60_500));
    }

    #[test]
    fn http_429_without_headers_uses_fallback() {
        let (_clock, l) = limiter(LimitMode::Refuse);
        assert_eq!(l.update("mystery", &resp(429, &[])), Some(S(60)));
        assert!(l.acquire("mystery").is_err());
        let (_clock, l) = limiter(LimitMode::Refuse);
        assert_eq!(l.update("mystery", &resp(429, &[("Retry-After", "7")])), Some(S(7)));
        assert_eq!(l.wait_time("mystery"), Duration::from_millis(7500));
    }

    #[test]
    fn restricted_state_blocks_even_on_200() {
        let (_clock, l) = limiter(LimitMode::Refuse);
        l.acquire("search").unwrap();
        assert_eq!(l.update("search", &search_resp("1:10:25,1:60:0,1:300:0")), Some(S(25)));
        assert_eq!(l.acquire("search").unwrap_err().retry_after(), Some(Duration::from_millis(25_500)));
    }

    #[test]
    fn policies_are_independent_and_shared_between_endpoints() {
        let (_clock, l) = limiter(LimitMode::Refuse);
        l.seed_trade_defaults();
        for _ in 0..4 {
            l.acquire("search").unwrap();
        }
        assert!(l.acquire("search").is_err());
        l.acquire("fetch").unwrap();
        l.acquire("exchange").unwrap();
        // A second endpoint name that the server maps onto the same policy shares its windows.
        l.update("search2", &search_resp("4:10:0,4:60:0,4:300:0"));
        assert!(l.acquire("search2").is_err());
    }

    #[test]
    fn account_and_ip_rules_both_apply() {
        let (clock, l) = limiter(LimitMode::Refuse);
        let r = resp(
            200,
            &[
                ("X-Rate-Limit-Policy", "p"),
                ("X-Rate-Limit-Rules", "Account,Ip"),
                ("X-Rate-Limit-Account", "3:5:60"),
                ("X-Rate-Limit-Account-State", "1:5:0"),
                ("X-Rate-Limit-Ip", "20:10:60"),
                ("X-Rate-Limit-Ip-State", "1:10:0"),
            ],
        );
        l.acquire("e").unwrap();
        l.update("e", &r);
        l.acquire("e").unwrap(); // 2 of (3-1)
        assert_eq!(l.acquire("e").unwrap_err().retry_after(), Some(Duration::from_millis(5500)));
        clock.advance(S(6));
        l.acquire("e").unwrap();
    }

    #[test]
    fn rule_change_keeps_history_of_matching_windows() {
        let (_clock, l) = limiter(LimitMode::Refuse);
        l.seed_trade_defaults();
        for _ in 0..3 {
            l.acquire("search").unwrap();
        }
        // Server tightens the short window to 4 per 10 s: three hits already used it up.
        let r = resp(
            200,
            &[
                ("X-Rate-Limit-Policy", "trade-search-request-limit"),
                ("X-Rate-Limit-Rules", "Ip"),
                ("X-Rate-Limit-Ip", "4:10:60"),
                ("X-Rate-Limit-Ip-State", "3:10:0"),
            ],
        );
        l.update("search", &r);
        assert!(l.acquire("search").is_err());
    }
    #[test]
    fn absurd_header_numbers_are_capped_not_overflowed() {
        let (clock, l) = limiter(LimitMode::Refuse);
        let huge = "99999999999:99999999999999999:99999999999999999";
        let r = resp(
            429,
            &[
                ("X-Rate-Limit-Policy", "p"),
                ("X-Rate-Limit-Rules", "Ip"),
                ("X-Rate-Limit-Ip", huge),
                ("X-Rate-Limit-Ip-State", huge),
                ("Retry-After", "18446744073709551615"),
            ],
        );
        let h = RateLimitHeaders::parse(&r);
        assert_eq!(h.rules[0].max_hits, MAX_HEADER_HITS);
        assert_eq!(h.states[0].hits, MAX_HEADER_HITS);
        assert_eq!(h.rules[0].period, S(MAX_HEADER_SECS));
        assert_eq!(l.update("e", &r), Some(S(MAX_HEADER_SECS)));
        // The window holds no more phantom hits than its limit, however many the server claims.
        assert_eq!(l.snapshot()[0].windows[0].used, MAX_HEADER_HITS);
        clock.advance(S(MAX_HEADER_SECS + 1));
        assert!(l.wait_time("e") <= S(MAX_HEADER_SECS));
    }

    #[test]
    fn phantom_hits_stop_at_the_window_limit() {
        let (_clock, l) = limiter(LimitMode::Refuse);
        l.acquire("search").unwrap();
        l.update("search", &search_resp("1000000:10:0,3:60:0,1:300:0"));
        let snap = l.snapshot();
        assert_eq!(snap[0].windows[0].used, 5);
        assert_eq!(snap[0].windows[1].used, 3);
    }

    #[test]
    fn a_refusal_always_holds_the_next_request_back() {
        let (_clock, l) = limiter(LimitMode::Refuse);
        l.acquire("search").unwrap();
        let mut r = search_resp("1:10:0,1:60:0,1:300:0");
        r.status = 429;
        r.headers.push(("Retry-After".into(), "0".into()));
        assert_eq!(l.update("search", &r), Some(S(1)));
        assert!(l.acquire("search").is_err());
        // Without Retry-After or a restriction, the policy's shortest penalty applies.
        let (_clock, l) = limiter(LimitMode::Refuse);
        l.acquire("search").unwrap();
        let mut r = search_resp("1:10:0,1:60:0,1:300:0");
        r.status = 429;
        assert_eq!(l.update("search", &r), Some(S(60)));
    }

    #[test]
    fn a_request_that_never_left_gives_its_slot_back() {
        let (_clock, l) = limiter(LimitMode::Refuse);
        l.seed_trade_defaults();
        let unsent = || NetError::Offline(format!("{}host not found", crate::error::NOT_CONNECTED));
        for _ in 0..10 {
            assert!(l.run("search", || Err::<(), _>(unsent())).unwrap_err().never_sent());
        }
        assert_eq!(l.snapshot().iter().find(|p| p.policy == "trade-search-request-limit").unwrap().windows[0].used, 0);
        // Only its own slot: another request that went out meanwhile keeps its own.
        let (clock, l) = limiter(LimitMode::Refuse);
        l.seed_trade_defaults();
        l.update("search", &search_resp("0:10:0,0:60:0,0:300:0"));
        let other = || {
            clock.advance(S(1));
            l.acquire("search").unwrap();
            Err::<(), _>(unsent())
        };
        assert!(l.run("search", other).is_err());
        let snap = l.snapshot();
        let windows = &snap.iter().find(|p| p.policy == "trade-search-request-limit").unwrap().windows;
        assert!(windows.iter().all(|w| w.used == 1), "{windows:?}");
        // The hit kept is the other request's, a second later: it outlasts the first's window.
        clock.advance(Duration::from_millis(9_700));
        let snap = l.snapshot();
        assert_eq!(snap.iter().find(|p| p.policy == "trade-search-request-limit").unwrap().windows[0].used, 1);
        // A request that reached the server keeps its slot, even when it failed.
        for _ in 0..4 {
            assert!(l.run("search", || Err::<(), _>(NetError::Offline("connection reset".into()))).is_err());
        }
        assert!(matches!(l.acquire("search"), Err(NetError::RateLimited { local: true, .. })));
    }

    #[test]
    fn a_slow_request_counts_from_its_answer() {
        let (clock, l) = limiter(LimitMode::Refuse);
        l.seed_trade_defaults();
        let used = || l.snapshot().iter().find(|p| p.policy == "trade-search-request-limit").unwrap().windows[0].used;
        // Four searches whose answers take 3 s each fill the 10 s window (5 less the margin)...
        let slow = |secs: u64| {
            l.run("search", || {
                clock.advance(S(secs));
                Ok(())
            })
        };
        slow(3).unwrap();
        assert_eq!((clock.now(), used()), (S(3), 1));
        for _ in 0..3 {
            l.acquire("search").unwrap();
        }
        // ...and the first leaves it 10 s (and the margin) after its answer, not after it was sent.
        assert_eq!(l.acquire("search").unwrap_err().retry_after(), Some(Duration::from_millis(10_500)));
        clock.advance(S(10));
        assert!(l.acquire("search").is_err(), "the server may still count the first search");
        clock.advance(Duration::from_millis(500));
        l.acquire("search").unwrap();
    }

    #[test]
    fn a_request_under_way_keeps_its_place_however_long_it_takes() {
        let (clock, l) = limiter(LimitMode::Refuse);
        l.seed_trade_defaults();
        let windows = || l.snapshot().into_iter().find(|p| p.policy == "trade-search-request-limit").unwrap().windows;
        l.run("search", || {
            // Longer than the window: the server may count it at any moment until it answers.
            clock.advance(S(15));
            assert_eq!(windows()[0].used, 1);
            for _ in 0..3 {
                l.acquire("search").unwrap();
            }
            assert_eq!(l.acquire("search").unwrap_err().retry_after(), Some(Duration::from_millis(10_500)));
            // The others leave first; the one under way is taken to arrive now.
            clock.advance(Duration::from_millis(10_500));
            assert_eq!(windows()[0].used, 1);
            // An answer to another request tells of two hits: this one's may be among them.
            l.update("search", &search_resp("1:10:0,4:60:0,4:300:0"));
            assert_eq!(windows().iter().map(|w| w.used).collect::<Vec<_>>(), [1, 4, 4]);
            Ok(())
        })
        .unwrap();
        assert_eq!(windows().iter().map(|w| w.used).collect::<Vec<_>>(), [1, 4, 4]);
        clock.advance(Duration::from_millis(10_400));
        assert_eq!(windows()[0].used, 1);
        clock.advance(Duration::from_millis(100));
        assert_eq!(windows()[0].used, 0);
        // A request whose thread panicked does not stay under way for ever.
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| l.run("search", || -> Result<(), NetError> { panic!("in the transport") })));
        assert!(panicked.is_err());
        assert_eq!(windows()[0].used, 1);
        clock.advance(S(11));
        assert_eq!(windows()[0].used, 0);
    }

    #[test]
    fn the_first_request_goes_out_alone() {
        // Restarted right after four searches, or into a lockout: only the server knows.
        let (clock, l) = limiter(LimitMode::Refuse);
        l.seed_trade_defaults();
        let first = |l: &RateLimiter, answer: &HttpResponse| {
            l.run("search", || {
                assert_eq!(l.acquire("search").unwrap_err().retry_after(), Some(FIRST_ANSWER_POLL));
                l.acquire("fetch").unwrap();
                Ok(())
            })
            .unwrap();
            l.update("search", answer)
        };
        assert_eq!(first(&l, &search_resp("5:10:0,5:60:0,5:300:0")), None);
        assert_eq!(l.acquire("search").unwrap_err().retry_after(), Some(Duration::from_millis(10_500)));
        clock.advance(Duration::from_millis(10_500));
        // From then on requests go out together again.
        l.run("search", || l.acquire("search")).unwrap();
        let (_clock, l) = limiter(LimitMode::Refuse);
        l.seed_trade_defaults();
        assert_eq!(first(&l, &search_resp("1:10:0,1:60:0,31:300:900")), Some(S(900)));
        assert_eq!(l.acquire("search").unwrap_err().retry_after(), Some(Duration::from_millis(900_500)));
        // Waiting callers go as soon as the answer is there, and do not wait for ever.
        let (clock, l) = limiter(LimitMode::Wait { max_wait: S(12) });
        l.seed_trade_defaults();
        l.run("search", || l.acquire("search")).unwrap();
        assert_eq!(clock.now(), FIRST_ANSWER_WAIT);
        // Without an answer the next request is alone again.
        l.run("search", || l.acquire("search")).unwrap();
        assert_eq!(clock.now(), FIRST_ANSWER_WAIT * 2);
    }

    #[test]
    fn a_renamed_policy_without_rules_keeps_the_old_windows() {
        let (_clock, l) = limiter(LimitMode::Refuse);
        l.seed_trade_defaults();
        for _ in 0..4 {
            l.acquire("search").unwrap();
        }
        l.update("search", &resp(200, &[("X-Rate-Limit-Policy", "trade-search-request-limit-2")]));
        let snap = l.snapshot();
        let renamed = snap.iter().find(|p| p.policy == "trade-search-request-limit-2").unwrap();
        assert_eq!(renamed.windows.len(), 3);
        l.acquire("search").unwrap();
        for _ in 0..3 {
            l.acquire("search").unwrap();
        }
        assert!(l.acquire("search").is_err());
    }

    #[test]
    fn the_league_list_is_limited_from_the_start() {
        let (_clock, l) = limiter(LimitMode::Refuse);
        l.seed_trade_defaults();
        for _ in 0..3 {
            l.acquire("leagues").unwrap();
        }
        assert!(l.acquire("leagues").is_err());
    }

    /// Wall-clock time when the first process of a test started.
    const WALL: Duration = Duration::from_secs(1_800_000_000);

    /// The trade limiter of a process started `started` seconds after the first one of the
    /// test, keeping its state in `path`.
    fn process(path: &Path, started: u64) -> (Arc<FakeClock>, RateLimiter) {
        process_named(path, started, "trade")
    }

    fn process_named(path: &Path, started: u64, name: &str) -> (Arc<FakeClock>, RateLimiter) {
        let clock = Arc::new(FakeClock::with_wall(WALL + S(started)));
        let cfg = LimiterConfig { mode: LimitMode::Refuse, hit_margin: 1, time_margin: Duration::from_millis(500) };
        let l = RateLimiter::with_clock(cfg, clock.clone());
        l.seed_trade_defaults();
        l.persist(path, name);
        (clock, l)
    }

    fn state_path() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state").join(STATE_FILE);
        (dir, path)
    }

    fn refused_for(r: Result<(), NetError>) -> Duration {
        match r {
            Err(NetError::RateLimited { retry_after, local: true, .. }) => retry_after,
            other => panic!("expected a local refusal, got {other:?}"),
        }
    }

    fn saved(path: &Path) -> StateFile {
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    #[test]
    fn a_restart_during_a_lockout_waits_for_its_end() {
        let (_dir, path) = state_path();
        let (clock, a) = process(&path, 0);
        a.acquire("search").unwrap();
        clock.advance(S(1));
        let refused = resp(
            429,
            &[
                ("X-Rate-Limit-Policy", "trade-search-request-limit"),
                ("X-Rate-Limit-Rules", "Ip"),
                ("X-Rate-Limit-Ip", "5:10:60,15:60:300,30:300:1800"),
                ("X-Rate-Limit-Ip-State", "6:10:60,6:60:0,6:300:0"),
                ("Retry-After", "60"),
            ],
        );
        assert_eq!(a.update("search", &refused), Some(S(60)));
        drop(a);
        // Started again ten seconds later: the lockout (61.5 s on the first clock) is not over.
        let (clock, b) = process(&path, 11);
        assert_eq!(refused_for(b.acquire("search")), Duration::from_millis(50_500));
        assert_eq!(b.snapshot().iter().find(|p| p.policy == "trade-search-request-limit").unwrap().blocked_for, Some(Duration::from_millis(50_500)));
        clock.advance(Duration::from_millis(50_500));
        b.acquire("search").unwrap();
    }

    #[test]
    fn a_restart_keeps_the_hits_still_in_a_window() {
        let (_dir, path) = state_path();
        let (clock, a) = process(&path, 0);
        for _ in 0..4 {
            a.acquire("search").unwrap();
            clock.advance(S(1));
        }
        drop(a);
        let (clock, b) = process(&path, 4);
        // The first hit (at 0 s) leaves the 5:10 window, kept as 4:10, at 10.5 s; now it is 4 s.
        assert_eq!(refused_for(b.acquire("search")), Duration::from_millis(6_500));
        clock.advance(Duration::from_millis(6_500));
        b.acquire("search").unwrap();
    }

    #[test]
    fn two_processes_share_one_budget() {
        let (_dir, path) = state_path();
        let (_ca, a) = process(&path, 0);
        let (_cb, b) = process(&path, 0);
        a.acquire("search").unwrap();
        a.acquire("search").unwrap();
        b.acquire("search").unwrap();
        b.acquire("search").unwrap();
        assert!(a.acquire("search").is_err());
        assert!(b.acquire("search").is_err());
        // The server counts all four; the other process's are not added again as unknown hits.
        b.update("search", &search_resp("4:10:0,4:60:0,4:300:0"));
        let used = |l: &RateLimiter| l.snapshot().iter().find(|p| p.policy == "trade-search-request-limit").unwrap().windows[0].used;
        assert_eq!((used(&a), used(&b)), (4, 4));
        // A limiter of another name keeps its own count in the same file.
        let (_cc, c) = process_named(&path, 0, "other");
        c.acquire("search").unwrap();
        assert_eq!(used(&c), 1);
    }

    #[test]
    fn learned_windows_outlast_the_process() {
        let (_dir, path) = state_path();
        let (_clock, a) = process(&path, 0);
        let learned = resp(
            200,
            &[
                ("X-Rate-Limit-Policy", "trade-search-request-limit"),
                ("X-Rate-Limit-Rules", "Ip"),
                ("X-Rate-Limit-Ip", "3:10:60"),
                ("X-Rate-Limit-Ip-State", "0:10:0"),
            ],
        );
        a.update("search", &learned);
        drop(a);
        // An hour later, long after every window: the server's windows replace the defaults.
        let (_clock, b) = process(&path, 3600);
        let snap = b.snapshot();
        let p = snap.iter().find(|p| p.policy == "trade-search-request-limit").unwrap();
        assert_eq!(p.windows.iter().map(|w| w.rule.clone()).collect::<Vec<_>>(), vec![RateRule::new("Ip", 3, 10, 60)]);
    }

    #[test]
    fn a_damaged_file_is_ignored_and_replaced() {
        let (_dir, path) = state_path();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "{ not json").unwrap();
        let (_clock, a) = process(&path, 0);
        a.acquire("search").unwrap();
        let file = saved(&path);
        assert_eq!(file.writers.len(), 1);
        assert_eq!(file.writers[0].policies["trade-search-request-limit"].windows[0].hits_ms, vec![millis(WALL)]);
    }

    #[test]
    fn a_lockout_read_back_never_outlasts_the_longest_penalty() {
        let (_dir, path) = state_path();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let day_ahead = millis(WALL + S(86_400));
        let json = format!(
            r#"{{"writers":[{{"limiter":"trade","id":"old","saved_ms":{day_ahead},
                "endpoints":{{"search":"trade-search-request-limit"}},
                "policies":{{"trade-search-request-limit":{{"windows":[{{"rule":"Ip","max_hits":5,"period_s":10,"penalty_s":60,"hits_ms":[{day_ahead}]}}],"blocked_until_ms":{day_ahead}}}}}}}]}}"#
        );
        std::fs::write(&path, json).unwrap();
        let (_clock, a) = process(&path, 0);
        // The search policy's longest penalty is 1800 s; a hit dated in the future counts as now.
        assert_eq!(a.wait_time("search"), Duration::from_millis(1_800_500));
    }

    #[test]
    fn entries_that_hold_nothing_back_are_dropped() {
        let (_dir, path) = state_path();
        let (_clock, a) = process(&path, 0);
        a.acquire("search").unwrap();
        drop(a);
        let (_clock, other) = process_named(&path, 0, "stash");
        other.acquire("search").unwrap();
        drop(other);
        // Past the longest window (300 s) the first run's entry is spent; the other limiter's
        // entry stays for its own namesakes.
        let (_clock, b) = process(&path, 400);
        b.acquire("search").unwrap();
        let file = saved(&path);
        let names: Vec<&str> = file.writers.iter().map(|w| w.limiter.as_str()).collect();
        assert_eq!(names, ["stash", "trade"]);
        assert_eq!(file.writers[1].saved_ms, millis(WALL + S(400)));
    }

    #[test]
    fn nothing_is_written_while_nothing_changes() {
        let (_dir, path) = state_path();
        let (clock, a) = process(&path, 0);
        assert!(!path.exists(), "an empty limiter writes nothing");
        for _ in 0..4 {
            a.acquire("search").unwrap();
        }
        let written = std::fs::read_to_string(&path).unwrap();
        clock.advance(S(1));
        assert!(a.acquire("search").is_err());
        assert_eq!(a.wait_time("search"), Duration::from_millis(9_500));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), written);
    }
}
