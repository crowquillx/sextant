//! Sending word of a trade request out of the game: to the player's own Telegram bot, or to a
//! Discord channel of theirs through a webhook. Off until one of them is set up.

use std::time::Duration;

use sextant_net::{HttpRequest, Transport, UreqTransport};

use super::Engine;
use super::price::spawn;

/// Discord refuses messages longer than 2000 characters.
const MAX_TEXT: usize = 1500;

/// Whether an address is a Discord webhook. It is the only thing a message is ever posted to,
/// so a mistyped (or planted) address cannot send the player's trades somewhere else.
pub fn valid_webhook(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else { return false };
    let Some((host, path)) = rest.split_once('/') else { return false };
    let mut parts = path.trim_end_matches('/').split('/');
    let (api, hooks, id, token) = (parts.next(), parts.next(), parts.next().unwrap_or_default(), parts.next().unwrap_or_default());
    ["discord.com", "discordapp.com", "ptb.discord.com", "canary.discord.com"].contains(&host)
        && (api, hooks) == (Some("api"), Some("webhooks"))
        && parts.next().is_none()
        && !id.is_empty()
        && id.bytes().all(|b| b.is_ascii_digit())
        && token.len() >= 20
        && token.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// The message as Discord takes it. A whisper is written by a stranger, so nothing in it may
/// ping anybody.
fn discord_body(text: &str) -> String {
    let text: String = text.chars().take(MAX_TEXT).collect();
    serde_json::json!({ "username": "Sextant", "content": text, "allowed_mentions": { "parse": [] } }).to_string()
}

fn post(transport: &dyn Transport, url: &str, body: String) -> Result<(), String> {
    let res = transport.execute(&HttpRequest::post_json(url, body)).map_err(|e| e.to_string())?;
    if res.is_success() { Ok(()) } else { Err(format!("HTTP {}", res.status)) }
}

impl Engine {
    /// Passes a line of news on to wherever the player set up.
    pub(super) fn forward(&self, text: String) {
        let t = &self.cfg.trade;
        if t.forward_only_away && !self.g(self.active).tracker.away().afk && self.game_focused() {
            return;
        }
        let telegram = self.telegram_secret().zip(t.telegram_chat_id.clone().filter(|s| !s.is_empty()));
        let discord = self.discord_secret();
        if telegram.is_none() && discord.is_none() {
            return;
        }
        let proxy = self.cfg.general.proxy.clone().filter(|p| !p.trim().is_empty());
        spawn("forward", move || {
            // Not following redirects keeps the secret in the address where it was sent.
            let transport = match UreqTransport::without_redirects(proxy.as_deref(), Duration::from_secs(15)) {
                Ok(transport) => transport,
                Err(e) => return crate::status::warn("forward", "Notifications", format!("A notification could not be sent: {e}"), "Check your proxy settings under Settings → General."),
            };
            // The secret is part of the address; keep it out of the log whatever the error says.
            if let Some((token, chat)) = telegram {
                let body = serde_json::json!({ "chat_id": chat, "text": text }).to_string();
                match post(&transport, &format!("https://api.telegram.org/bot{}/sendMessage", token.expose()), body) {
                    Ok(()) => crate::status::clear("telegram"),
                    Err(e) => crate::status::warn("telegram", "Telegram", format!("A notification could not be sent: {}", e.replace(token.expose(), "<token>")), "Check the bot token and chat ID under Settings → Trade."),
                }
            }
            if let Some(url) = discord {
                match post(&transport, url.expose(), discord_body(&text)) {
                    Ok(()) => crate::status::clear("discord"),
                    Err(e) => crate::status::warn("discord", "Discord", format!("A notification could not be sent: {}", e.replace(url.expose(), "<webhook>")), "Check the webhook URL under Settings → Trade."),
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: &str = "https://discord.com/api/webhooks/123456789012345678/abcDEF_-0123456789abcDEF";

    #[test]
    fn only_a_discord_webhook_is_posted_to() {
        assert!(valid_webhook(GOOD));
        assert!(valid_webhook(&GOOD.replace("discord.com", "discordapp.com")));
        for bad in [
            "",
            "https://discord.com/",
            "http://discord.com/api/webhooks/123456789012345678/abcDEF_-0123456789abcDEF",
            "https://discord.com.evil.example/api/webhooks/123456789012345678/abcDEF_-0123456789abcDEF",
            "https://evil.example/discord.com/api/webhooks/123456789012345678/abcDEF_-0123456789abcDEF",
            "https://user@discord.com/api/webhooks/123456789012345678/abcDEF_-0123456789abcDEF",
            "https://discord.com/api/webhooks/abc/abcDEF_-0123456789abcDEF",
            "https://discord.com/api/webhooks/123456789012345678/short",
            "https://discord.com/api/webhooks/123456789012345678/abcDEF_-0123456789abcDEF/../../x",
            "https://discord.com/api/webhooks/123456789012345678/abcDEF_-0123456789abcDEF?x=y",
        ] {
            assert!(!valid_webhook(bad), "{bad}");
        }
    }

    #[test]
    fn a_whisper_cannot_ping_anyone() {
        let body: serde_json::Value = serde_json::from_str(&discord_body(&format!("@everyone \"quoted\" {}", "x".repeat(4000)))).unwrap();
        assert_eq!(body["allowed_mentions"]["parse"], serde_json::json!([]));
        assert_eq!(body["content"].as_str().unwrap().chars().count(), MAX_TEXT);
    }
}
