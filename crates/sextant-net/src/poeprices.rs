//! poeprices.info machine-learning price estimate for PoE1 rare items.
//!
//! PoE1 only: the service has no PoE2 model.
//!
//! Request and response follow Awakened PoE Trade
//! (`renderer/src/web/price-check/price-prediction/poeprices.ts`):
//! `GET /api?i={base64 item text}&l={league}&s={source}` answering
//! `{ currency: "chaos" | "divine" | "exalt", error, error_msg, warning_msg, min, max,
//! pred_confidence_score, pred_explanation: [[stat, weight], …] }`.
//!
//! The service only understands the plain Ctrl+C text. The advanced copy
//! (Ctrl+Alt+C) decorates it with `{ Prefix Modifier … }` header lines, roll ranges
//! (`38(36-41)%`) and ` — Unscalable Value`; [`plain_item_text`] removes those and
//! [`PoePricesClient::estimate`] always applies it, so either copy can be passed.
//!
//! The service refused connections from the recording machine (December 2026), so
//! the response fixtures are written from that documented shape and are not real
//! recordings.

use crate::error::NetError;
use crate::http::{DEFAULT_USER_AGENT, HttpRequest, Transport, UreqTransport, url_encode};
use crate::trade::{ClientConfig, http_error};
use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::Arc;

/// A price range predicted for an item.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PriceEstimate {
    /// Lower bound.
    pub min: f64,
    /// Upper bound.
    pub max: f64,
    /// Currency of the bounds as a trade id (`chaos`, `divine`, `exalted`; the service's
    /// own `exalt` is translated).
    pub currency: String,
    /// Model confidence in percent (0–100).
    pub confidence: f64,
    /// Mods and their relative contribution to the price, most important first.
    pub explanation: Vec<(String, f64)>,
    /// Non-fatal warning from the service, if any. Show it next to the estimate.
    pub warning: Option<String>,
}

impl PriceEstimate {
    /// Whether the model itself calls the estimate unreliable (the service's own
    /// site greys out predictions below this confidence).
    pub fn is_low_confidence(&self) -> bool {
        self.confidence < 50.0 || self.warning.is_some()
    }

    /// The explanation as `(stat, share in percent)`, largest share first.
    pub fn explanation_percent(&self) -> Vec<(&str, f64)> {
        let total: f64 = self.explanation.iter().map(|e| e.1.abs()).sum();
        let mut out: Vec<(&str, f64)> =
            self.explanation.iter().map(|(s, w)| (s.as_str(), if total > 0.0 { w.abs() / total * 100.0 } else { 0.0 })).collect();
        out.sort_by(|a, b| b.1.total_cmp(&a.1));
        out
    }
}

/// Removes a `digits(range)` decoration: `38(36-41)%` → `38%`, `2(1-4) to 41(40-43)` → `2 to 41`.
fn strip_roll_ranges(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(open) = rest.find('(') {
        let (head, tail) = rest.split_at(open);
        out.push_str(head);
        let after_digit = head.chars().next_back().is_some_and(|c| c.is_ascii_digit());
        match tail.find(')') {
            Some(close) if after_digit => rest = &tail[close + 1..],
            _ => {
                out.push('(');
                rest = &tail[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Turns an advanced item copy (Ctrl+Alt+C) into the plain text poeprices expects:
/// drops the `{ Prefix Modifier … }` header lines, the `(min-max)` roll ranges after
/// numbers and the ` — Unscalable Value` marker. Plain copies pass through unchanged
/// (line endings are normalised to `\n`).
pub fn plain_item_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for line in raw.lines() {
        let trimmed = line.trim_end();
        if trimmed.starts_with('{') && trimmed.ends_with('}') {
            continue;
        }
        let line = strip_roll_ranges(trimmed);
        let line = line.replace(" — Unscalable Value", "").replace(" - Unscalable Value", "");
        out.push_str(&line);
        out.push('\n');
    }
    if !raw.ends_with('\n') && !raw.ends_with('\r') {
        out.pop();
    }
    out
}

/// Parses the JSON body of the poeprices API.
pub fn parse_estimate(json: &str) -> Result<PriceEstimate, NetError> {
    let v: Value = serde_json::from_str(json)?;
    let code = v.get("error").and_then(Value::as_i64).unwrap_or(0);
    if code != 0 {
        let message = v.get("error_msg").and_then(Value::as_str).unwrap_or("poeprices could not price this item").to_string();
        return Err(NetError::Api { code, message });
    }
    let num = |k: &str| v.get(k).and_then(Value::as_f64).ok_or_else(|| NetError::Decode(format!("poeprices: missing `{k}`")));
    let explanation = v
        .get("pred_explanation")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|pair| {
                    let pair = pair.as_array()?;
                    Some((pair.first()?.as_str()?.to_string(), pair.get(1)?.as_f64()?))
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(PriceEstimate {
        min: num("min")?,
        max: num("max")?,
        currency: match v.get("currency").and_then(Value::as_str).unwrap_or("chaos") {
            "exalt" => "exalted".to_string(),
            other => other.to_string(),
        },
        confidence: v.get("pred_confidence_score").and_then(Value::as_f64).unwrap_or(0.0),
        explanation,
        warning: v.get("warning_msg").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string),
    })
}

/// The start of the error [`PoePricesClient::estimate`] gives when the address answers with a
/// web page instead of an estimate.
pub const SERVICE_GONE: &str = "poeprices.info is not answering as a price service";

/// Blocking client for `https://www.poeprices.info/api`.
#[derive(Clone)]
pub struct PoePricesClient {
    transport: Arc<dyn Transport>,
    user_agent: String,
    base_url: String,
    /// Value of the `s=` (source) parameter that tells the service which tool is asking.
    pub source: String,
}

impl PoePricesClient {
    /// Client on the real network (uses `cfg.user_agent`, `cfg.proxy`, `cfg.timeout`).
    pub fn new(cfg: &ClientConfig) -> Result<Self, NetError> {
        let transport = Arc::new(UreqTransport::new(cfg.proxy.as_deref(), cfg.timeout)?);
        Ok(Self::with_transport(transport, &cfg.user_agent))
    }

    /// Client on a custom transport.
    pub fn with_transport(transport: Arc<dyn Transport>, user_agent: &str) -> Self {
        let user_agent = if user_agent.is_empty() { DEFAULT_USER_AGENT } else { user_agent };
        Self { transport, user_agent: user_agent.to_string(), base_url: "https://www.poeprices.info".into(), source: "sextant".into() }
    }

    /// Request URL for an item: `…/api?l={league}&i={base64 item text}&s={source}`.
    /// The text is sent as given; [`PoePricesClient::estimate`] cleans it first.
    pub fn url(&self, league: &str, item_text: &str) -> String {
        let encoded = base64::engine::general_purpose::STANDARD.encode(item_text.as_bytes());
        let mut url = format!("{}/api?l={}&i={}", self.base_url, url_encode(league), url_encode(&encoded));
        if !self.source.is_empty() {
            url.push_str(&format!("&s={}", url_encode(&self.source)));
        }
        url
    }

    /// Asks for an estimate. `item_text` is the in-game copy of a PoE1 rare item,
    /// plain (Ctrl+C) or advanced (Ctrl+Alt+C); it is passed through
    /// [`plain_item_text`] first.
    ///
    /// A refusal by the service is [`NetError::Api`] with the service's own message
    /// (show it; it says whether the item is unsupported or the service is busy).
    pub fn estimate(&self, league: &str, item_text: &str) -> Result<PriceEstimate, NetError> {
        if league.trim().is_empty() || item_text.trim().is_empty() {
            return Err(NetError::InvalidInput("poeprices needs a league and the item text".into()));
        }
        if crate::trade::is_private_league(league) {
            return Err(NetError::InvalidInput("poeprices has no model for private leagues".into()));
        }
        let item_text = &plain_item_text(item_text);
        let req = HttpRequest::get(self.url(league, item_text)).header("User-Agent", self.user_agent.clone());
        let resp = self.transport.execute(&req)?;
        if resp.status == 429 {
            let wait = resp.header("retry-after").and_then(crate::ratelimit::retry_after).unwrap_or(std::time::Duration::from_secs(60));
            return Err(NetError::RateLimited { retry_after: wait, policy: Some("poeprices".into()), local: false });
        }
        if !resp.is_success() {
            return Err(http_error(&resp));
        }
        // A web page where the answer should be: the address no longer runs the service (in
        // December 2026 it showed a domain parking page).
        if resp.body.trim_start().starts_with('<') {
            return Err(NetError::Decode(format!("{SERVICE_GONE} (it answered with a web page)")));
        }
        parse_estimate(&resp.body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::testing::MockTransport;

    // Hand-written from the response shape Awakened PoE Trade reads (the service refused
    // connections when fixtures were recorded, again on 7 December 2026).
    const SAMPLE: &str = include_str!("../../../testdata/net/poeprices_sample.json");

    #[test]
    fn parses_estimate() {
        let e = parse_estimate(SAMPLE).unwrap();
        assert_eq!((e.min, e.max), (12.5, 18.75));
        assert_eq!(e.currency, "chaos");
        assert!((e.confidence - 87.3).abs() < 1e-9);
        assert_eq!(e.explanation[0], ("(pseudo) +# total maximum Life".to_string(), 0.52));
        assert_eq!(e.explanation.len(), 3);
        assert!(e.warning.is_none());
    }

    #[test]
    fn service_error_is_reported() {
        let err = parse_estimate(r#"{"error":2,"error_msg":"Only rare items are supported","min":0,"max":0}"#).unwrap_err();
        assert!(matches!(err, NetError::Api { code: 2, ref message } if message.contains("rare")));
    }

    #[test]
    fn builds_url_and_sends_user_agent() {
        let t = Arc::new(MockTransport::default());
        t.push(200, &[], SAMPLE);
        let c = PoePricesClient::with_transport(t.clone(), "");
        let e = c.estimate("Hardcore Covens", "Rarity: Rare\r\nDread Loop\r\nTwo-Stone Ring").unwrap();
        assert_eq!(e.currency, "chaos");
        let sent = t.sent();
        assert!(sent[0].url.starts_with("https://www.poeprices.info/api?l=Hardcore%20Covens&i=UmFyaXR5OiBSYXJlCkRyZWFkIExvb3AKVHdvLVN0b25lIFJpbmc%3D"));
        assert!(sent[0].url.ends_with("&s=sextant"));
        assert!(sent[0].headers.iter().any(|(k, v)| k == "User-Agent" && v.starts_with("sextant-overlay/")));
    }

    // A real advanced copy (Ctrl+Alt+C) from the item fixtures.
    const ADVANCED: &str = include_str!("../../../testdata/items/poe1/glove_dragon_talons.txt");

    #[test]
    fn advanced_copy_is_reduced_to_the_plain_text() {
        let plain = plain_item_text(ADVANCED);
        assert!(!plain.contains('{') && !plain.contains("Prefix Modifier") && !plain.contains("Unscalable"));
        assert!(plain.contains("\nAdds 2 to 41 Lightning Damage to Attacks\n"));
        assert!(plain.contains("\nSocketed Gems are Supported by Level 18 Additional Accuracy Support\n"));
        assert!(plain.contains("\n15% increased Global Accuracy Rating\n"));
        assert!(plain.contains("\n+38% to Lightning Resistance\n"));
        assert!(plain.contains("\n14% increased Attack and Cast Speed\n"));
        // Everything that is not a decoration survives, in order.
        assert!(plain.starts_with("Item Class: Gloves\nRarity: Rare\nDragon Talons\nVaal Gauntlets\n--------\nArmour: 234\n"));
        assert!(plain.contains("Str: 100 (unmet)") && plain.contains("Sockets: R-W-W") && plain.contains("Item Level: 85"));
        assert!(plain.trim_end().ends_with("Elder Item"));
        assert_eq!(plain.lines().count(), ADVANCED.lines().count() - 4);
        // A plain copy is left alone, and parentheses that are not roll ranges stay.
        let simple = "Rarity: Rare\nDread Loop\nTwo-Stone Ring\n--------\n+12% to Fire and Cold Resistances (implicit)\n+30 to maximum Life";
        assert_eq!(plain_item_text(simple), simple);
        assert_eq!(plain_item_text(&plain), plain);
        assert_eq!(strip_roll_ranges("Adds 2(1-4) to 41(40-43) Damage (crafted)"), "Adds 2 to 41 Damage (crafted)");
        assert_eq!(strip_roll_ranges("0.4(0.2-0.4)% of Damage Leeched"), "0.4% of Damage Leeched");
        assert_eq!(strip_roll_ranges("-9(-10--5)% to Chaos Resistance"), "-9% to Chaos Resistance");
    }

    #[test]
    fn estimate_sends_the_cleaned_text() {
        let t = Arc::new(MockTransport::default());
        t.push(200, &[], include_str!("../../../testdata/net/poeprices_warning_exalt.json"));
        let c = PoePricesClient::with_transport(t.clone(), "");
        let e = c.estimate("Covens", ADVANCED).unwrap();
        let url = t.sent()[0].url.clone();
        let b64 = url.split("&i=").nth(1).unwrap().split('&').next().unwrap().replace("%2B", "+").replace("%2F", "/").replace("%3D", "=");
        let sent_text = String::from_utf8(base64::engine::general_purpose::STANDARD.decode(b64).unwrap()).unwrap();
        assert_eq!(sent_text, plain_item_text(ADVANCED));
        assert!(!sent_text.contains("Tier:"));
        // Warning, explanation and the service's currency name all reach the caller.
        assert_eq!(e.currency, "exalted");
        assert!(e.warning.as_deref().unwrap().starts_with("Low confidence"));
        assert!(e.is_low_confidence());
        let shares = e.explanation_percent();
        assert_eq!(shares.len(), 3);
        assert!((shares.iter().map(|s| s.1).sum::<f64>() - 100.0).abs() < 1e-9);
        assert!(shares[0].0.contains("Lightning Resistance") && (shares[0].1 - 41.0).abs() < 1e-9);
        assert!(!parse_estimate(SAMPLE).unwrap().is_low_confidence());
    }

    #[test]
    fn a_parked_page_is_told_apart_from_an_answer() {
        let t = Arc::new(MockTransport::default());
        let c = PoePricesClient::with_transport(t.clone(), "");
        // What the address answered in December 2026.
        t.push(200, &[], r#"<!DOCTYPE html><html><head><script>window.onload=function(){window.location.href="/lander"}</script></head></html>"#);
        match c.estimate("Covens", ADVANCED) {
            Err(NetError::Decode(m)) => assert!(m.starts_with(SERVICE_GONE), "{m}"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn refusals_carry_the_services_message_and_bad_input_is_not_sent() {
        let t = Arc::new(MockTransport::default());
        let c = PoePricesClient::with_transport(t.clone(), "");
        t.push(200, &[], include_str!("../../../testdata/net/poeprices_error.json"));
        let err = c.estimate("Covens", "Rarity: Unique\nTabula Rasa\nSimple Robe").unwrap_err();
        assert!(matches!(&err, NetError::Api { code: 1, message } if message.contains("Not a rare item")));
        assert!(err.to_string().contains("Not a rare item"));
        t.push(429, &[("Retry-After", "7")], "");
        assert_eq!(c.estimate("Covens", "x").unwrap_err().retry_after(), Some(std::time::Duration::from_secs(7)));
        t.push(503, &[], "busy");
        assert!(matches!(c.estimate("Covens", "x"), Err(NetError::Http { status: 503, .. })));
        assert_eq!(t.sent().len(), 3);
        assert!(matches!(c.estimate("", "x"), Err(NetError::InvalidInput(_))));
        assert!(matches!(c.estimate("Covens", "  "), Err(NetError::InvalidInput(_))));
        assert!(matches!(c.estimate("Mine (PL1234)", "x"), Err(NetError::InvalidInput(_))));
        assert_eq!(t.sent().len(), 3);
        // No source configured: the parameter is left out.
        let mut bare = PoePricesClient::with_transport(t.clone(), "");
        bare.source.clear();
        assert!(!bare.url("Covens", "x").contains("&s="));
    }
}
