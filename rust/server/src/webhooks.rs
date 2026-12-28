//! Signed webhook delivery for sandbox lifecycle events.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use crate::crypto::hmac_sha256_hex;

/// Supported webhook lifecycle event types.
pub const ALLOWED_EVENTS: &[&str] = &[
    "*",
    "sandbox.started",
    "sandbox.paused",
    "sandbox.resumed",
    "sandbox.forked",
    "sandbox.restored",
    "sandbox.resized",
    "sandbox.deleted",
    "sandbox.failed",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Webhook {
    pub id: String,
    pub url: String,
    pub events: Vec<String>,
    pub created_at: String,
    /// Only returned once on creation, never stored plaintext or sent on list.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub secret: Option<String>,
}

#[derive(Debug, Clone)]
pub struct StoredWebhook {
    pub webhook: Webhook,
    pub signing_secret: String,
}

/// Validates a webhook URL and event subscription list.
///
/// # Errors
/// Returns an error message when the URL or event list is invalid.
pub fn validate(url: &str, events: &[String]) -> Result<(), String> {
    if !(url.starts_with("https://")
        || url.starts_with("http://127.0.0.1")
        || url.starts_with("http://localhost"))
    {
        return Err("webhook url must use https:// (or http://localhost for local testing)".into());
    }
    if events.is_empty() {
        return Err("webhook must subscribe to at least one event".into());
    }
    for ev in events {
        if !ALLOWED_EVENTS.contains(&ev.as_str()) {
            return Err(format!("unknown webhook event {ev:?}"));
        }
    }
    Ok(())
}

/// Formats and signs a webhook JSON payload using HMAC-SHA256.
#[must_use]
pub fn sign_payload(secret: &str, event: &str, data: &Value) -> (String, String, String) {
    let timestamp = OffsetDateTime::now_utc()
        .replace_nanosecond(0)
        .unwrap_or_else(|_| OffsetDateTime::now_utc())
        .format(&Rfc3339)
        .unwrap_or_default();
    let body = serde_json::json!({
        "event": event,
        "timestamp": timestamp,
        "data": data,
    })
    .to_string();
    let signature = format!("sha256={}", hmac_sha256_hex(secret, body.as_bytes()));
    (body, timestamp, signature)
}

/// Dispatches signed webhook POSTs in background tasks (best-effort, non-blocking).
pub fn dispatch(hooks: Vec<StoredWebhook>, event: &'static str, data: &Value) {
    for hook in hooks {
        let subscribed = hook.webhook.events.iter().any(|e| e == "*" || e == event);
        if !subscribed {
            continue;
        }
        let (body, timestamp, signature) = sign_payload(&hook.signing_secret, event, data);
        let url = hook.webhook.url;
        tokio::task::spawn_blocking(move || {
            let mut builder = ureq::Agent::config_builder()
                .timeout_global(Some(Duration::from_secs(5)))
                .max_redirects(0);
            if url.starts_with("http://127.0.0.1") || url.starts_with("http://localhost") {
                builder = builder.proxy(None);
            }
            let agent = builder.build().new_agent();
            let _ = agent
                .post(&url)
                .header("Content-Type", "application/json")
                .header("X-Smortbox-Event", event)
                .header("X-Smortbox-Timestamp", &timestamp)
                .header("X-Smortbox-Signature", &signature)
                .send(body.as_bytes());
        });
    }
}
