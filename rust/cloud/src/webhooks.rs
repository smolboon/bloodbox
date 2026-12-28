//! Asynchronous HMAC-SHA256 webhook delivery engine with retries and delivery logging.
//!
//! Dispatches org-scoped lifecycle events to subscribed webhook endpoints with
//! `X-Smortbox-Signature: t=<ts>,v1=<hmac>`, retries up to 2 times on `5xx` or
//! transport errors, and persists every delivery attempt into `webhook_deliveries`.

use std::time::Duration;

use serde_json::{Value, json};

use crate::crypto::{format_rfc3339, generate_id, now_unix, sign_webhook_payload};
use crate::store::{Store, SubscribedWebhook};

/// Maximum number of retries after an initial failed attempt (2 retries = 3 total attempts).
pub const MAX_WEBHOOK_RETRIES: u32 = 2;
/// Total delivery attempts (`1 + MAX_WEBHOOK_RETRIES`).
pub const MAX_WEBHOOK_ATTEMPTS: u32 = 1 + MAX_WEBHOOK_RETRIES;

const WEBHOOK_TIMEOUT_SECS: u64 = 5;
const RETRY_BASE_DELAY_MS: u64 = 50;

/// Best-effort asynchronous webhook dispatcher backed by a shared `ureq::Agent`.
#[derive(Clone)]
pub struct WebhookDispatcher {
    agent: ureq::Agent,
}

impl Default for WebhookDispatcher {
    fn default() -> Self {
        Self::new()
    }
}

impl WebhookDispatcher {
    /// Creates a new [`WebhookDispatcher`] with non-redirecting, bounded-timeout HTTP settings.
    #[must_use]
    pub fn new() -> Self {
        let config = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .proxy(None)
            .timeout_global(Some(Duration::from_secs(WEBHOOK_TIMEOUT_SECS)))
            .max_redirects(0)
            .build();
        Self {
            agent: config.new_agent(),
        }
    }

    /// Dispatches `event` with `data` to every matching webhook registered for `org_id`.
    ///
    /// Spawns background Tokio tasks (best-effort, never blocks the HTTP handler) that sign
    /// each request with `X-Smortbox-Signature: t=<ts>,v1=<hmac>`, retry up to 2 times on
    /// `5xx` or network errors, and record every attempt in `webhook_deliveries`.
    pub fn dispatch(&self, store: &Store, org_id: &str, event: &str, data: &Value) {
        let Ok(hooks) = store.list_subscribed_webhooks(org_id, event) else {
            return;
        };
        if hooks.is_empty() {
            return;
        }

        let created_ts = now_unix();
        let event_id = generate_id("evt").unwrap_or_else(|_| format!("evt_{created_ts}"));
        let body = json!({
            "id": event_id,
            "event": event,
            "org_id": org_id,
            "timestamp": created_ts,
            "created_at": format_rfc3339(created_ts),
            "data": data,
        })
        .to_string();

        for hook in hooks {
            let agent = self.agent.clone();
            let store_clone = store.clone();
            let event_clone = event.to_owned();
            let body_clone = body.clone();
            tokio::spawn(async move {
                deliver_with_retries(agent, store_clone, hook, event_clone, body_clone).await;
            });
        }
    }
}

async fn deliver_with_retries(
    agent: ureq::Agent,
    store: Store,
    hook: SubscribedWebhook,
    event: String,
    body: String,
) {
    for attempt in 1..=MAX_WEBHOOK_ATTEMPTS {
        let ts = now_unix();
        let signature = sign_webhook_payload(&hook.signing_secret, ts, body.as_bytes());

        let outcome = send_attempt(
            agent.clone(),
            hook.url.clone(),
            event.clone(),
            ts,
            signature,
            body.clone(),
        )
        .await;

        let (status_code, ok, error, should_retry) = match outcome {
            Ok(code) if (200..300).contains(&code) => (Some(code), true, None, false),
            Ok(code) if code >= 500 => (
                Some(code),
                false,
                Some(format!("webhook receiver returned HTTP {code}")),
                true,
            ),
            Ok(code) => (
                Some(code),
                false,
                Some(format!("webhook receiver returned HTTP {code}")),
                false,
            ),
            Err(err_msg) => (None, false, Some(err_msg), true),
        };

        let _ = store.record_webhook_delivery(
            &hook.webhook_id,
            &event,
            status_code,
            attempt,
            ok,
            error.as_deref(),
        );

        if ok || !should_retry || attempt >= MAX_WEBHOOK_ATTEMPTS {
            break;
        }

        let backoff = Duration::from_millis(RETRY_BASE_DELAY_MS.saturating_mul(u64::from(attempt)));
        tokio::time::sleep(backoff).await;
    }
}

async fn send_attempt(
    agent: ureq::Agent,
    url: String,
    event: String,
    timestamp: i64,
    signature: String,
    body: String,
) -> Result<u16, String> {
    tokio::task::spawn_blocking(move || {
        let ts_str = timestamp.to_string();
        let response = agent
            .post(&url)
            .header("Content-Type", "application/json")
            .header("User-Agent", concat!("smortbox-cloud/", env!("CARGO_PKG_VERSION")))
            .header("X-Smortbox-Event", &event)
            .header("X-Smortbox-Timestamp", &ts_str)
            .header("X-Smortbox-Signature", &signature)
            .send(body.as_bytes())
            .map_err(|err| err.to_string())?;
        Ok(response.status().as_u16())
    })
    .await
    .map_err(|err| format!("webhook worker task failed: {err}"))?
}
