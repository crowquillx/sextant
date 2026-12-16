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
