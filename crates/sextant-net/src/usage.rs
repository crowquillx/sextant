//! Anonymous usage counts, off unless the player turns them on.
//!
//! Once a day Sextant then tells its price service that one more player was here, and how many
//! requests it made to each site since the report before. The service only adds that to its sums
//! (`price-service/src/counts.js`). A [`Report`] holds no id and nothing about the player, the
//! computer, the league or an item, and two reports cannot be told to come from the same player:
//! whether this is the first one of a week or a month is worked out here.
//!
//! While the counts are off nothing is counted, and [`stop`] forgets what was.

use std::collections::BTreeMap;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::merchant::{civil, parse_iso8601};

const DAY: u64 = 86_400;

/// What a report calls the sites, with their hosts. Sites that builds are imported from share
/// one name, so that a report does not say whose builds a player follows. The price service
/// accepts these names only.
const SITES: &[(&str, &[&str])] = &[
    ("www.pathofexile.com", &["www.pathofexile.com", "pathofexile.com"]),
    ("web.poecdn.com", &["web.poecdn.com"]),
    ("www.poeprices.info", &["www.poeprices.info"]),
    ("repoe-fork.github.io", &["repoe-fork.github.io"]),
    ("raw.githubusercontent.com", &["raw.githubusercontent.com"]),
    ("api.github.com", &["api.github.com"]),
    ("assets.poe.ninja", &["assets.poe.ninja"]),
    ("api.telegram.org", &["api.telegram.org"]),
    ("discord.com", &["discord.com"]),
    ("build-sites", &["pobb.in", "pastebin.com", "pastebinp.com", "poe.ninja", "api.pob.codes", "rentry.co", "poedb.tw", "maxroll.gg", "app.solvedexile.com"]),
];
const OTHER: &str = "other";
/// The most the price service accepts for one site.
const MOST: u32 = 50_000;

/// What a request to `url` is counted as; `None` for the price service, which counts by itself.
fn site(url: &str) -> Option<&'static str> {
    let host = |url: &str| url.split_once("://").map_or(url, |(_, rest)| rest).split(['/', '?', '#', ':']).next().unwrap_or_default().to_ascii_lowercase();
    let asked = host(url);
    if asked == host(crate::ninja::PRICE_SERVICE) {
        return None;
    }
    Some(SITES.iter().find(|(_, hosts)| hosts.contains(&asked.as_str())).map_or(OTHER, |(name, _)| name))
}

/// What is counted between two reports, and kept on disk by the caller.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Usage {
    /// Day of the last report (`YYYY-MM-DD`, UTC); empty before the first.
    last: String,
    /// Requests since then, by site.
    requests: BTreeMap<String, u32>,
}

/// One day's report, exactly as it is sent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Report {
    /// The first report of the week (from Monday, UTC).
    week: bool,
    /// The first report of the month.
    month: bool,
    /// Requests by site since the last report. Missing in the very first report.
    #[serde(skip_serializing_if = "Option::is_none")]
    sites: Option<BTreeMap<String, u32>>,
}

impl Report {
    /// The text that goes to the price service.
    pub fn json(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }
}

impl Usage {
    fn count(&mut self, url: &str) {
        if let Some(site) = site(url) {
            let n = self.requests.entry(site.to_owned()).or_default();
            *n = (*n + 1).min(MOST);
        }
    }

    /// Whether no request has been counted since the last report.
    pub fn is_empty(&self) -> bool {
        self.requests.is_empty()
    }

    /// Adds the requests another process counted (`sextant mcp`), which it handed over.
    pub fn add(&mut self, other: &Usage) {
        for (site, n) in &other.requests {
            // Only the names a report may carry: the file could have been changed by hand.
            let site = SITES.iter().map(|(name, _)| *name).chain([OTHER]).find(|name| name == site).unwrap_or(OTHER);
            let sum = self.requests.entry(site.to_owned()).or_default();
            *sum = sum.saturating_add(*n).min(MOST);
        }
    }

    /// The report of the day `now` (Unix seconds) is in; `None` when it has been sent.
    pub fn due(&self, now: u64) -> Option<Report> {
        (self.last != civil(now).0).then(|| self.report(now))
    }

    /// What will be sent next, with the counts so far: today's report, else tomorrow's.
    pub fn next(&self, now: u64) -> Report {
        self.due(now).unwrap_or_else(|| self.report(now + DAY))
    }

    fn report(&self, now: u64) -> Report {
        let week = |secs: u64| (secs / DAY + 3) / 7; // 1 January 1970 was a Thursday.
        let last = parse_iso8601(&format!("{}T00:00:00Z", self.last));
        Report {
            week: last.is_none_or(|last| week(last) != week(now)),
            month: last.is_none_or(|last| civil(last).0[..7] != civil(now).0[..7]),
            sites: last.map(|_| self.requests.clone()),
        }
    }

    /// The report went out at `now`. Requests made since it was put together stay counted.
    fn sent(&mut self, report: &Report, now: u64) {
        self.last = civil(now).0;
        for (site, n) in report.sites.iter().flatten() {
            if let Some(left) = self.requests.get_mut(site) {
                *left -= (*n).min(*left);
            }
        }
        self.requests.retain(|_, n| *n > 0);
    }
}

/// The counts of this process; `None` while they are off.
static COUNTS: Mutex<Option<Usage>> = Mutex::new(None);

fn counts() -> std::sync::MutexGuard<'static, Option<Usage>> {
    COUNTS.lock().unwrap_or_else(|e| e.into_inner())
}

/// Begins to count, going on from what was kept.
pub fn start(kept: Usage) {
    *counts() = Some(kept);
}

/// Stops counting and forgets the counts.
pub fn stop() {
    *counts() = None;
}

/// The counts so far; `None` while they are off.
pub fn current() -> Option<Usage> {
    counts().clone()
}

/// Notes that `report` went out at `now` (Unix seconds).
pub fn sent(report: &Report, now: u64) {
    if let Some(usage) = counts().as_mut() {
        usage.sent(report, now);
    }
}

/// Adds what another process counted to this one's counts, if they are on.
pub fn absorb(other: &Usage) {
    if let Some(usage) = counts().as_mut() {
        usage.add(other);
    }
}

/// Counts a request, if the counts are on.
pub(crate) fn count(url: &str) {
    if let Some(usage) = counts().as_mut() {
        usage.count(url);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Noon of a day of December 2026; the 16th is a Wednesday.
    fn noon(day: u64) -> u64 {
        parse_iso8601(&format!("2026-12-{day:02}T12:00:00Z")).unwrap()
    }

    fn report(week: bool, month: bool, sites: Option<&[(&str, u32)]>) -> Report {
        Report { week, month, sites: sites.map(|s| s.iter().map(|(site, n)| (site.to_string(), *n)).collect()) }
    }

    #[test]
    fn one_report_a_day() {
        let mut usage = Usage::default();
        usage.count("https://www.pathofexile.com/api/trade/search/Standard");
        // The first one knows of no day before it, so it cannot say how many requests a day are.
        let first = usage.due(noon(16)).unwrap();
        assert_eq!(first, report(true, true, None));
        assert_eq!(first.json(), r#"{"week":true,"month":true}"#);
        usage.sent(&first, noon(16));
        assert_eq!(usage.due(noon(16) + 11 * 3600), None);
        usage.count("https://www.pathofexile.com/api/trade/fetch/abc");
        assert_eq!(usage.next(noon(16)), report(false, false, Some(&[("www.pathofexile.com", 2)])));
        let second = usage.due(noon(17)).unwrap();
        assert_eq!(second.json(), r#"{"week":false,"month":false,"sites":{"www.pathofexile.com":2}}"#);
        // Asked while the report was under way: belongs to the next.
        usage.count("wss://www.pathofexile.com/api/trade/live/Standard/abc");
        usage.count("https://pobb.in/AbCd/raw");
        usage.sent(&second, noon(17));
        assert_eq!(usage.due(noon(18)), Some(report(false, false, Some(&[("build-sites", 1), ("www.pathofexile.com", 1)]))));
    }

    #[test]
    fn weeks_begin_on_monday_and_months_on_the_first() {
        let after = |last: &str, now: u64| {
            let r = Usage { last: last.into(), ..Usage::default() }.due(now).unwrap();
            (r.week, r.month)
        };
        assert_eq!(after("2026-12-14", noon(20)), (false, false), "Monday and Sunday");
        assert_eq!(after("2026-12-20", noon(21)), (true, false), "Sunday and Monday");
        assert_eq!(after("2026-11-30", noon(1)), (false, true), "Monday and Tuesday");
        assert_eq!(after("2025-12-16", noon(16)), (true, true), "a year later");
        // The clock was set back, and a file that was changed by hand.
        assert_eq!(after("2026-12-17", noon(16)), (false, false));
        assert_eq!(after("nonsense", noon(16)), (true, true));
    }

    #[test]
    fn sites_are_named_and_the_rest_is_not() {
        assert_eq!(site("https://www.pathofexile.com/character-window/get-items?accountName=Zap"), Some("www.pathofexile.com"));
        assert_eq!(site("HTTPS://WEB.poecdn.com/gen/image/x.png"), Some("web.poecdn.com"));
        assert_eq!(site("https://poe.ninja/poe1/pob/raw/abc"), Some("build-sites"));
        assert_eq!(site("https://maxroll.gg/poe/api/pob/abc"), Some("build-sites"));
        assert_eq!(site("http://127.0.0.1:8787/v1/counts"), Some("other"));
        assert_eq!(site(&format!("{}/v1/poe1/prices?league=Covens", crate::ninja::PRICE_SERVICE)), None);
        // Never more than the service accepts, or the whole report would be refused.
        let mut usage = Usage { requests: BTreeMap::from([("other".into(), MOST)]), ..Usage::default() };
        usage.count("https://example.com");
        assert_eq!(usage.requests["other"], MOST);
    }

    #[test]
    fn counts_handed_over_are_added_under_names_a_report_may_carry() {
        let mut usage = Usage::default();
        usage.count("https://www.pathofexile.com/api/trade/search/Standard");
        let mut other = Usage::default();
        other.count("https://www.pathofexile.com/api/trade/fetch/abc");
        other.count("https://pobb.in/AbCd/raw");
        other.requests.insert("someone.example".into(), 3);
        other.requests.insert("build-sites".into(), MOST);
        usage.add(&other);
        assert_eq!(usage.requests, BTreeMap::from([("www.pathofexile.com".into(), 2), ("build-sites".into(), MOST), ("other".into(), 3)]));
        assert!(!usage.is_empty() && Usage::default().is_empty());
    }

    /// The service has to know the names, or it refuses the report.
    #[test]
    fn the_price_service_knows_every_name() {
        let service = include_str!("../../../price-service/src/counts.js");
        for name in SITES.iter().map(|(name, _)| *name).chain([OTHER]) {
            assert!(service.contains(&format!("'{name}'")), "{name}");
        }
        assert!(service.contains("const MOST = 50_000;"));
    }
}
