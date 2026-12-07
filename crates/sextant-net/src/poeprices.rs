//! poeprices.info machine-learning price estimate for PoE1 rare items.
//!
//! PoE1 only: the service has no PoE2 model.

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
    /// Currency of the bounds (`chaos`, `divine`, …).
    pub currency: String,
    /// Model confidence in percent (0–100).
    pub confidence: f64,
    /// Mods and their relative contribution to the price, most important first.
    pub explanation: Vec<(String, f64)>,
    /// Non-fatal warning from the service, if any.
    pub warning: Option<String>,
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
        currency: v.get("currency").and_then(Value::as_str).unwrap_or("chaos").to_string(),
        confidence: v.get("pred_confidence_score").and_then(Value::as_f64).unwrap_or(0.0),
        explanation,
        warning: v.get("warning_msg").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string),
    })
}

/// Blocking client for `https://www.poeprices.info/api`.
#[derive(Clone)]
pub struct PoePricesClient {
    transport: Arc<dyn Transport>,
    user_agent: String,
    base_url: String,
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
        Self { transport, user_agent: user_agent.to_string(), base_url: "https://www.poeprices.info".into() }
    }

    /// Request URL for an item: `…/api?l={league}&i={base64 item text}`.
    pub fn url(&self, league: &str, item_text: &str) -> String {
        let encoded = base64::engine::general_purpose::STANDARD.encode(item_text.as_bytes());
        format!("{}/api?l={}&i={}", self.base_url, url_encode(league), url_encode(&encoded))
    }

    /// Asks for an estimate. `item_text` is the in-game Ctrl+C text of a PoE1 rare item.
    pub fn estimate(&self, league: &str, item_text: &str) -> Result<PriceEstimate, NetError> {
        let req = HttpRequest::get(self.url(league, item_text)).header("User-Agent", self.user_agent.clone());
        let resp = self.transport.execute(&req)?;
        if resp.status == 429 {
            let secs = resp.header("retry-after").and_then(|s| s.trim().parse().ok()).unwrap_or(60);
            return Err(NetError::RateLimited { retry_after: std::time::Duration::from_secs(secs), policy: Some("poeprices".into()), local: false });
        }
        if !resp.is_success() {
            return Err(http_error(&resp));
        }
        parse_estimate(&resp.body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::testing::MockTransport;

    // Hand-written from the documented response shape (the service was unreachable when fixtures were recorded).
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
        assert!(sent[0].url.starts_with("https://www.poeprices.info/api?l=Hardcore%20Covens&i=UmFyaXR5OiBSYXJlDQpEcmVhZCBMb29wDQpUd28tU3RvbmUgUmluZw%3D%3D"));
        assert!(sent[0].headers.iter().any(|(k, v)| k == "User-Agent" && v.starts_with("sextant-overlay/")));
    }
}
