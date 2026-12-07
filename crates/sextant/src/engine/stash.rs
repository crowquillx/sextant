//! Sign-in and the stash tracker.
//!
//! The session cookie lives in the secret store (system keyring, or memory when there is none)
//! and in this process as a [`Secret`]. It is never written to a file, logged, or sent anywhere
//! but pathofexile.com; `sextant-net` enforces the last part.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sextant_core::Game;
use sextant_net::secrets::{POESESSID_KEY, Secret, SecretBackend, SecretStore};
use sextant_net::stash::{StashClient, StashFetch, StashProgress, normalize_account_name, value_items};
use sextant_net::{ClientConfig, NetError, PriceIndex};

use super::extra::icon_url;
use super::listing::fmt_age;
use super::price::{Done, spawn};
use super::{Engine, Msg};
use crate::config::{Config, write_private};
use crate::ui::model::*;

const TELEGRAM_KEY: &str = "telegram-bot-token";
const TOP_ITEMS: usize = 40;
const KEPT_SNAPSHOTS: usize = 300;
/// The longest a refresh waits for the site's rate limit before giving up.
const MAX_WAIT: Duration = Duration::from_secs(15 * 60);

/// What the secret store held at startup.
pub struct Opened {
    pub store: Arc<SecretStore>,
    pub session: Option<Secret>,
    pub telegram: Option<Secret>,
}

pub struct SignedIn {
    pub account: String,
    pub session: Secret,
    /// Storing failed (the session then lasts until exit).
    pub store_error: Option<String>,
}

/// Why a stash read failed.
pub struct StashError {
    pub text: String,
    /// The site refused the session.
    pub expired: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
struct TopItem {
    name: String,
    count: u32,
    chaos: f64,
    tab: String,
    icon: Option<String>,
}

/// One reading of the stash. Values only: no session, no account name.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Snapshot {
    taken_at: u64,
    league: String,
    chaos: f64,
    chaos_per_divine: Option<f64>,
    tabs: Vec<(String, f64)>,
    top: Vec<TopItem>,
    unvalued: u32,
    /// Tabs the site's rate limit kept us from reading.
    #[serde(default)]
    missing_tabs: u32,
}

fn history_path() -> PathBuf {
    Config::state_dir().join("stash-history.json")
}

pub fn load_history() -> Vec<Snapshot> {
    std::fs::read_to_string(history_path()).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn worth(chaos: f64, per_divine: Option<f64>) -> Money {
    match per_divine.filter(|r| *r > 0.0) {
        Some(rate) if chaos >= rate => Money { amount: chaos / rate, currency: "divine".into() },
        _ => Money { amount: chaos, currency: "chaos".into() },
    }
}

fn snapshot(league: &str, fetch: &StashFetch, prices: &PriceIndex) -> Snapshot {
    let valuation = value_items(&fetch.items, prices);
    let tab_name = |index: u32| fetch.tabs.iter().find(|t| t.index == index).map(|t| t.name.clone()).unwrap_or_default();
    let mut tabs = valuation.tab_subtotals(&fetch.tabs);
    tabs.retain(|(_, v)| *v >= 0.5);
    tabs.sort_by(|a, b| b.1.total_cmp(&a.1));
    Snapshot {
        taken_at: now(),
        league: league.to_owned(),
        chaos: valuation.total_chaos,
        chaos_per_divine: prices.rates.chaos_per_divine(),
        tabs,
        top: valuation
            .items
            .iter()
            .take(TOP_ITEMS)
            .map(|i| TopItem { name: i.name.clone(), count: i.count, chaos: i.total_chaos, tab: tab_name(i.tab_index), icon: i.icon.clone() })
            .collect(),
        unvalued: valuation.unvalued as u32,
        missing_tabs: fetch.stopped.as_ref().map(|s| s.remaining.len() as u32).unwrap_or(0),
    }
}

/// The stash tab's view of a league's snapshots (oldest first).
fn stash_view(snaps: &[&Snapshot], now: u64) -> StashView {
    let mut v = StashView { supported: true, signed_in: true, ..StashView::default() };
    let Some(last) = snaps.last() else { return v };
    let total = worth(last.chaos, last.chaos_per_divine);
    if total.currency == "divine" {
        v.total_alt = format!("≈ {} chaos", fmt_amount(last.chaos));
    }
    v.total = Some(total);
    v.history = snaps.iter().map(|s| s.chaos as f32).collect();
    if let [.., prev, _] = snaps {
        let d = last.chaos - prev.chaos;
        if d.abs() >= 0.5 {
            let m = worth(d.abs(), last.chaos_per_divine);
            let unit = if m.currency == "divine" { "div" } else { "c" };
            v.delta = format!("{}{} {unit} in {}", if d > 0.0 { "+" } else { "−" }, fmt_amount(m.amount), fmt_age(last.taken_at.saturating_sub(prev.taken_at) as i64));
        }
    }
    v.tabs = last.tabs.iter().take(24).map(|(name, c)| {
        let m = worth(*c, last.chaos_per_divine);
        (name.clone(), format!("{} {}", fmt_amount(m.amount), if m.currency == "divine" { "div" } else { "c" }))
    }).collect();
    v.items = last
        .top
        .iter()
        .map(|i| StashRow { name: i.name.clone(), count: i.count, total: worth(i.chaos, last.chaos_per_divine), tab: i.tab.clone(), icon: i.icon.as_deref().and_then(icon_url).unwrap_or_default() })
        .collect();
    v.updated = format!("{} ago", fmt_age(now.saturating_sub(last.taken_at) as i64));
    v.unvalued = last.unvalued;
    if last.missing_tabs > 0 {
        v.error = format!("{} tabs could not be read before the site's rate limit ran out; the total is incomplete. Refresh again in a few minutes.", last.missing_tabs);
    }
    v
}

fn net_text(e: &NetError) -> String {
    match e {
        NetError::SessionExpired => "pathofexile.com refused the session. Check the account name (including #1234) and that the POESESSID is current.".into(),
        e => e.to_string(),
    }
}

/// Reads every tab, waiting out the site's rate limit when it asks us to.
fn read_stash(client: &StashClient, account: &str, league: &str, say: impl Fn(String)) -> Result<StashFetch, NetError> {
    let mut progress = |p: &StashProgress| {
        say(format!("Reading tab {} of {} · {}", p.done, p.total, p.tab.name));
        true
    };
    let mut fetch = client.fetch_all(account, league, &mut progress)?;
    let mut waited = Duration::ZERO;
    while let Some(stop) = &fetch.stopped {
        let Some(wait) = stop.retry_after.map(|w| w + Duration::from_secs(1)) else { break };
        if waited + wait > MAX_WAIT {
            break;
        }
        waited += wait;
        let left = stop.remaining.len();
        say(format!("The site asks us to slow down: waiting {} s, {left} tabs to go", wait.as_secs()));
        std::thread::sleep(wait);
        client.fetch_more(account, league, &mut fetch, &mut progress);
    }
    Ok(fetch)
}

impl Engine {
    fn net_config(&self) -> ClientConfig {
        ClientConfig { proxy: self.cfg.general.proxy.clone().filter(|p| !p.trim().is_empty()), ..ClientConfig::default() }
    }

    /// Opens the secret store off the engine thread: a locked keyring may show its unlock
    /// prompt and wait.
    pub(super) fn open_secrets(&self) {
        let bus = self.bus.clone();
        spawn("secrets", move || {
            let store = Arc::new(if std::env::var_os("SEXTANT_NO_KEYRING").is_some() { SecretStore::in_memory() } else { SecretStore::open() });
            let session = store.get(POESESSID_KEY).filter(|s| sextant_net::secrets::valid_poesessid(s.expose()));
            let telegram = store.get(TELEGRAM_KEY).filter(|s| !s.is_empty());
            bus.post(Msg::Done(Done::Secrets(Opened { store, session, telegram })));
        });
    }

    pub(super) fn on_secrets(&mut self, opened: Opened) {
        self.session = opened.session;
        self.telegram_token = opened.telegram;
        self.secrets = Some(opened.store);
        self.adopt_telegram_token();
        self.push_account();
        self.refresh_stash_view();
    }

    fn signed_in(&self) -> bool {
        self.session.is_some() && self.cfg.general.account.as_deref().is_some_and(|a| !a.is_empty())
    }

    pub(super) fn push_account(&self) {
        let (persistent, reason) = match self.secrets.as_deref().map(SecretStore::backend) {
            Some(SecretBackend::Keyring) => (true, String::new()),
            Some(SecretBackend::Memory { reason }) => (false, reason.clone()),
            None => (false, String::new()),
        };
        let view = AccountView {
            ready: self.secrets.is_some(),
            signed_in: self.signed_in(),
            name: self.cfg.general.account.clone().unwrap_or_default(),
            persistent,
            reason,
            busy: false,
            error: self.account_error.clone(),
            telegram_stored: self.telegram_token.is_some(),
        };
        self.ui.update_settings(move |s| s.set_account(view));
    }

    /// Checks a new session against the site before keeping it.
    pub(super) fn sign_in(&mut self, account: String, session: Option<Secret>) {
        let Some(store) = self.secrets.clone() else {
            self.account_error = "The secret store is still opening; try again in a moment.".into();
            return self.push_account();
        };
        let Some(session) = session.or_else(|| self.session.clone()) else {
            self.account_error = "Enter your POESESSID.".into();
            return self.push_account();
        };
        let (cfg, league, bus) = (self.net_config(), self.league(Game::Poe1), self.bus.clone());
        spawn("sign-in", move || {
            let check = || -> Result<String, String> {
                let client = StashClient::new(&cfg, session.clone()).map_err(|e| net_text(&e))?;
                let account = normalize_account_name(&account);
                // Reading one tab proves both the session and that it belongs to this account.
                client.tab_page(&account, &league, 0, true).map_err(|e| net_text(&e))?;
                Ok(account)
            };
            let result = check().map(|account| {
                let store_error = store.set(POESESSID_KEY, session.expose()).err();
                SignedIn { account, session, store_error }
            });
            bus.post(Msg::Done(Done::SignedIn(result)));
        });
    }

    pub(super) fn on_signed_in(&mut self, result: Result<SignedIn, String>) {
        match result {
            Ok(s) => {
                self.session = Some(s.session);
                self.account_error = s.store_error.map(|e| format!("Signed in, but the keyring would not store the session ({e}); it lasts until Sextant exits.")).unwrap_or_default();
                self.cfg.general.account = Some(s.account);
                self.save_config();
                self.toast("Signed in", Tone::Good, 3);
            }
            Err(e) => self.account_error = e,
        }
        self.push_account();
        self.refresh_stash_view();
    }

    pub(super) fn sign_out(&mut self) {
        self.session = None;
        self.account_error.clear();
        if let Some(store) = self.secrets.clone() {
            let bus = self.bus.clone();
            spawn("sign-out", move || {
                if let Err(e) = store.delete(POESESSID_KEY) {
                    bus.post(Msg::Done(Done::AccountError(format!("Signed out here, but the keyring kept the session: {e}"))));
                }
            });
        }
        self.push_account();
        self.refresh_stash_view();
    }

    pub(super) fn on_account_error(&mut self, text: String) {
        self.account_error = text;
        self.push_account();
    }

    // ---- Telegram token -----------------------------------------------------------------------

    /// Moves a bot token typed into settings out of the settings file and into the keyring.
    pub(super) fn adopt_telegram_token(&mut self) {
        let Some(store) = self.secrets.clone().filter(|s| s.is_persistent()) else { return };
        let Some(token) = self.cfg.trade.telegram_bot_token.clone().filter(|t| !t.trim().is_empty()) else { return };
        let bus = self.bus.clone();
        spawn("telegram-token", move || {
            let token = Secret::new(token.trim());
            let result = store.set(TELEGRAM_KEY, token.expose()).map(|()| token);
            bus.post(Msg::Done(Done::TelegramStored(result)));
        });
    }

    pub(super) fn on_telegram_stored(&mut self, result: Result<Secret, String>) {
        match result {
            Ok(token) => {
                self.telegram_token = Some(token);
                self.cfg.trade.telegram_bot_token = None;
                self.save_config();
            }
            // The token stays in the (private) settings file and keeps working.
            Err(e) => eprintln!("sextant: the keyring would not store the Telegram token: {e}"),
        }
        self.push_account();
    }

    pub(super) fn forget_telegram(&mut self) {
        self.telegram_token = None;
        if let Some(store) = self.secrets.clone() {
            spawn("telegram-token", move || {
                if let Err(e) = store.delete(TELEGRAM_KEY) {
                    eprintln!("sextant: the keyring would not remove the Telegram token: {e}");
                }
            });
        }
        self.push_account();
    }

    /// The bot token: a freshly typed one from settings, else the stored one.
    pub(super) fn telegram_secret(&self) -> Option<Secret> {
        self.cfg.trade.telegram_bot_token.clone().filter(|t| !t.trim().is_empty()).map(|t| Secret::new(t.trim())).or_else(|| self.telegram_token.clone())
    }

    // ---- stash --------------------------------------------------------------------------------

    pub(super) fn refresh_stash_view(&mut self) {
        let view = if self.active != Game::Poe1 {
            StashView::default()
        } else if !self.signed_in() {
            StashView { supported: true, ..StashView::default() }
        } else {
            let league = self.league(Game::Poe1);
            let snaps: Vec<&Snapshot> = self.stash_history.iter().filter(|s| s.league == league).collect();
            let mut v = stash_view(&snaps, now());
            v.progress = self.stash_progress.clone();
            if !self.stash_error.is_empty() {
                v.error = self.stash_error.clone();
            }
            for r in &v.items {
                if !r.icon.is_empty() {
                    self.icon_wanted.push((r.icon.clone(), r.icon.clone()));
                }
            }
            v
        };
        let wanted = std::mem::take(&mut self.icon_wanted);
        self.want_icons(wanted);
        self.ui.update_panel(move |s| s.stash = view);
    }

    pub(super) fn stash_open(&mut self) {
        self.ensure_data(Game::Poe1);
        self.refresh_prices(Game::Poe1);
        self.refresh_stash_view();
    }

    /// Reads the whole stash once. Only ever started by the user pressing Refresh.
    pub(super) fn stash_refresh(&mut self) {
        if self.active != Game::Poe1 || !self.stash_progress.is_empty() {
            return;
        }
        let (Some(session), Some(account)) = (self.session.clone(), self.cfg.general.account.clone()) else { return self.refresh_stash_view() };
        if self.g(Game::Poe1).prices.is_none() {
            self.refresh_prices(Game::Poe1);
            self.stash_error = "Prices from poe.ninja are still loading; try again in a moment.".into();
            return self.refresh_stash_view();
        }
        self.stash_error.clear();
        self.stash_progress = "Connecting…".into();
        self.refresh_stash_view();
        let (cfg, league, bus) = (self.net_config(), self.league(Game::Poe1), self.bus.clone());
        spawn("stash", move || {
            let say = |text: String| bus.post(Msg::Done(Done::StashProgress(text)));
            let result = StashClient::new(&cfg, session)
                .and_then(|client| read_stash(&client, &account, &league, say))
                .map(Box::new)
                .map_err(|e| StashError { expired: matches!(e, NetError::SessionExpired), text: net_text(&e) });
            bus.post(Msg::Done(Done::Stash { league, result }));
        });
    }

    pub(super) fn on_stash_progress(&mut self, text: String) {
        if !self.stash_progress.is_empty() {
            self.stash_progress = text.clone();
            self.ui.update_panel(move |s| s.stash.progress = text);
        }
    }

    pub(super) fn on_stash(&mut self, league: String, result: Result<Box<StashFetch>, StashError>) {
        self.stash_progress.clear();
        match result {
            Ok(fetch) => match self.g(Game::Poe1).prices.clone().filter(|p| p.league == league) {
                Some(prices) => {
                    self.stash_history.push(snapshot(&league, &fetch, &prices));
                    let extra = self.stash_history.len().saturating_sub(KEPT_SNAPSHOTS);
                    self.stash_history.drain(..extra);
                    let saved = std::fs::create_dir_all(Config::state_dir()).and_then(|()| write_private(&history_path(), &serde_json::to_vec(&self.stash_history).unwrap_or_default()));
                    if let Err(e) = saved {
                        eprintln!("sextant: cannot store the stash history: {e}");
                    }
                }
                None => self.stash_error = "The league changed while the stash was being read; refresh again.".into(),
            },
            Err(e) => {
                if e.expired {
                    // A refused session is of no further use; do not keep it around.
                    self.sign_out();
                    self.account_error = e.text.clone();
                    self.push_account();
                    self.toast("Your Path of Exile session has expired: sign in again in settings", Tone::Warn, 6);
                }
                self.stash_error = e.text;
            }
        }
        self.refresh_stash_view();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap(at: u64, chaos: f64) -> Snapshot {
        Snapshot {
            taken_at: at,
            league: "Standard".into(),
            chaos,
            chaos_per_divine: Some(200.0),
            tabs: vec![("Currency".into(), chaos * 0.75), ("Dump".into(), chaos * 0.25)],
            top: vec![TopItem { name: "Divine Orb".into(), count: 3, chaos: 600.0, tab: "Currency".into(), icon: Some("/image/x.png".into()) }],
            unvalued: 12,
            missing_tabs: 0,
        }
    }

    #[test]
    fn view_reports_total_change_and_rows() {
        let (a, b) = (snap(1_000, 500.0), snap(4_600, 900.0));
        let v = stash_view(&[&a, &b], 4_660);
        assert_eq!(v.total, Some(Money { amount: 4.5, currency: "divine".into() }));
        assert_eq!(v.total_alt, "≈ 900 chaos");
        assert_eq!(v.history, [500.0, 900.0]);
        assert!(v.delta.starts_with("+2 div in "), "{}", v.delta);
        assert_eq!(v.tabs[0], ("Currency".to_owned(), "3.38 div".to_owned()));
        assert_eq!(v.items[0].total, Money { amount: 3.0, currency: "divine".into() });
        assert_eq!(v.items[0].icon, "https://web.poecdn.com/image/x.png");
        assert_eq!(v.unvalued, 12);
        assert!(v.error.is_empty());
    }

    #[test]
    fn small_values_stay_in_chaos_and_gaps_are_reported() {
        let mut a = snap(10, 80.0);
        a.missing_tabs = 4;
        let v = stash_view(&[&a], 20);
        assert_eq!(v.total, Some(Money { amount: 80.0, currency: "chaos".into() }));
        assert!(v.total_alt.is_empty() && v.delta.is_empty());
        assert!(v.error.contains("4 tabs"));
        assert!(stash_view(&[], 0).total.is_none());
    }

    #[test]
    fn snapshots_hold_no_credentials() {
        let json = serde_json::to_string(&snap(1, 2.0)).unwrap();
        for word in ["session", "account", "POESESSID", "cookie"] {
            assert!(!json.to_lowercase().contains(&word.to_lowercase()));
        }
    }
}
