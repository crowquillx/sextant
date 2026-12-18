//! The anonymous usage counts: kept while the player has them switched on, sent once a day, and
//! deleted when they are switched off. What they are is in [`sextant_net::usage`].

use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use sextant_net::NetError;
use sextant_net::ninja::NinjaClient;
use sextant_net::usage::{self, Report, Usage};

use super::Engine;
use super::price::{Done, spawn};
use super::Msg;
use crate::config::Config;

/// How often the counts are saved and the day is looked at.
const LOOK: Duration = Duration::from_secs(60);
/// After a report that did not get through.
const RETRY: Duration = Duration::from_secs(60 * 60);

pub struct UsageState {
    saved: Option<Usage>,
    look_at: Instant,
    send_from: Instant,
    sending: bool,
}

impl Default for UsageState {
    fn default() -> Self {
        let now = Instant::now();
        UsageState { saved: None, look_at: now, send_from: now, sending: false }
    }
}

fn path() -> PathBuf {
    Config::state_dir().join("usage.json")
}

/// Where `sextant mcp` leaves the requests it counted: the app adds them to its own counts and
/// sends them with its next report, so a second process never writes `usage.json` under it.
fn pending_dir() -> PathBuf {
    Config::state_dir().join("usage-pending")
}

/// `sextant mcp` is done: what it counted goes where the app picks it up. Nothing is written
/// while the counts are off, or when no request was made.
pub fn hand_over() {
    let Some(counted) = usage::current().filter(|u| !u.is_empty()) else { return };
    let dir = pending_dir();
    let file = dir.join(format!("{}-{}.json", unix_now(), std::process::id()));
    let written = std::fs::create_dir_all(&dir).map_err(|e| e.to_string()).and_then(|()| serde_json::to_vec(&counted).map_err(|e| e.to_string())).and_then(|json| crate::config::write_private(&file, &json).map_err(|e| e.to_string()));
    if let Err(e) = written {
        crate::status::log(&format!("the usage counts of this session could not be kept: {e}"));
    }
}

/// Adds what `sextant mcp` handed over to the counts, and deletes it.
fn take_pending() {
    let Ok(entries) = std::fs::read_dir(pending_dir()) else { return };
    for file in entries.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "json")) {
        if let Ok(other) = std::fs::read(&file).map_err(|_| ()).and_then(|b| serde_json::from_slice::<Usage>(&b).map_err(|_| ())) {
            usage::absorb(&other);
        }
        // One that cannot be read is no count of anything; it is not tried again.
        let _ = std::fs::remove_file(&file);
    }
}

pub fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

impl Engine {
    /// Starts or ends the counts when the setting says so.
    pub(super) fn follow_usage_switch(&mut self) {
        if !self.cfg.general.share_usage {
            usage::stop();
            self.usage.saved = None;
            // The backup goes too: off means that nothing is kept.
            for file in [path(), path().with_extension("json.bak")] {
                let _ = std::fs::remove_file(file);
            }
            let _ = std::fs::remove_dir_all(pending_dir());
        } else if usage::current().is_none() {
            let kept: Usage = crate::store::load(&path(), "Usage counts");
            usage::start(kept.clone());
            let now = Instant::now();
            self.usage = UsageState { saved: Some(kept), look_at: now, send_from: now, sending: self.usage.sending };
        }
    }

    pub(super) fn tick_usage(&mut self, now: Instant) {
        if now < self.usage.look_at {
            return;
        }
        self.usage.look_at = now + LOOK;
        take_pending();
        self.save_usage();
        let today = unix_now();
        let Some(report) = usage::current().and_then(|u| u.due(today)) else { return };
        if self.usage.sending || now < self.usage.send_from {
            return;
        }
        self.usage.sending = true;
        let (cfg, bus) = (self.net_config(), self.bus.clone());
        spawn("usage", move || {
            let result = NinjaClient::new(&cfg).and_then(|c| c.send_report(&report));
            bus.post(Msg::Done(Done::UsageSent { report, at: today, result }));
        });
    }

    pub(super) fn on_usage_sent(&mut self, report: Report, at: u64, result: Result<(), NetError>) {
        self.usage.sending = false;
        match result {
            Ok(()) => {
                usage::sent(&report, at);
                self.save_usage();
                // The settings show the next report.
                self.ui.update_settings(|_| {});
            }
            // Nothing the player has to know about: it goes out later, with what came on top.
            Err(e) => {
                self.usage.send_from = Instant::now() + RETRY;
                crate::status::log(&format!("the usage counts were not sent, next try in an hour: {e}"));
            }
        }
    }

    pub(super) fn save_usage(&mut self) {
        let now = usage::current();
        if let Some(counts) = &now
            && now != self.usage.saved
            && crate::store::save_reporting(&path(), "Usage counts", counts, false)
        {
            self.usage.saved = now;
        }
    }
}
