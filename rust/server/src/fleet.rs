//! Control-plane fleet registration and periodic capacity/snapshot heartbeats.
//!
//! When `SMORTBOX_CLOUD_URL` is configured, this node automatically registers itself with
//! `smortbox-cloud` and reports live usage & snapshot cache inventory every 10 seconds.

use std::time::Duration;

use serde_json::json;
use tokio::task::JoinHandle;
use tokio::time::{MissedTickBehavior, interval};

use crate::config::FleetConfig;
use crate::orchestrator::Orchestrator;
use crate::sandboxes::Sandboxes;

const HEARTBEAT_EVERY: Duration = Duration::from_secs(10);

/// Sends one registration request to `smortbox-cloud`.
///
/// # Errors
/// Returns an error string if the control plane cannot be reached or rejects the registration.
pub async fn register_once<O: Orchestrator>(
    fleet: &FleetConfig,
    sandboxes: &Sandboxes<O>,
) -> Result<(), String> {
    let info = sandboxes.info().await.map_err(|e| e.to_string())?;
    let snapshots: Vec<String> = sandboxes
        .snapshots()
        .await
        .map_err(|e| e.to_string())?
        .into_iter()
        .map(|s| s.id)
        .collect();
    let payload = json!({
        "id": fleet.node_id,
        "region": fleet.region,
        "url": fleet.advertise_url,
        "total_cpus": info.limits.cpus,
        "used_cpus": info.used.cpus,
        "total_memory_mb": info.limits.memory_mb,
        "used_memory_mb": info.used.memory_mb,
        "total_disk_gb": fleet.disk_gb,
        "used_disk_gb": 0,
        "snapshots": snapshots,
        "api_key": fleet.node_api_key,
    });
    post_json(
        &format!(
            "{}/v1/nodes/register",
            fleet.cloud_url.trim_end_matches('/')
        ),
        &fleet.node_token,
        payload,
    )
    .await
}

/// Sends one capacity & snapshot inventory heartbeat to `smortbox-cloud`.
///
/// # Errors
/// Returns an error string if the heartbeat fails.
pub async fn heartbeat_once<O: Orchestrator>(
    fleet: &FleetConfig,
    sandboxes: &Sandboxes<O>,
) -> Result<(), String> {
    let info = sandboxes.info().await.map_err(|e| e.to_string())?;
    let snapshots: Vec<String> = sandboxes
        .snapshots()
        .await
        .map_err(|e| e.to_string())?
        .into_iter()
        .map(|s| s.id)
        .collect();
    let payload = json!({
        "used_cpus": info.used.cpus,
        "used_memory_mb": info.used.memory_mb,
        "used_disk_gb": 0,
        "snapshots": snapshots,
        "status": "online",
    });
    post_json(
        &format!(
            "{}/v1/nodes/{}/heartbeat",
            fleet.cloud_url.trim_end_matches('/'),
            fleet.node_id
        ),
        &fleet.node_token,
        payload,
    )
    .await
}

/// Spawns the background registration & heartbeat task.
#[must_use]
pub fn spawn<O: Orchestrator>(fleet: FleetConfig, sandboxes: Sandboxes<O>) -> JoinHandle<()> {
    tokio::spawn(async move {
        if let Err(err) = register_once(&fleet, &sandboxes).await {
            eprintln!("smortbox: fleet register failed: {err}");
        }
        let mut ticks = interval(HEARTBEAT_EVERY);
        ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
        ticks.tick().await;
        loop {
            ticks.tick().await;
            if let Err(err) = heartbeat_once(&fleet, &sandboxes).await {
                eprintln!("smortbox: fleet heartbeat failed: {err}");
            }
        }
    })
}

async fn post_json(url: &str, token: &str, body: serde_json::Value) -> Result<(), String> {
    let url = url.to_owned();
    let token = token.to_owned();
    let payload = body.to_string();
    tokio::task::spawn_blocking(move || {
        let mut builder = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(5)))
            .max_redirects(0)
            .http_status_as_error(false);
        if url.starts_with("http://127.0.0.1") || url.starts_with("http://localhost") {
            builder = builder.proxy(None);
        }
        let agent = builder.build().new_agent();
        let mut req = agent.post(&url).header("Content-Type", "application/json");
        if !token.is_empty() {
            req = req
                .header("Authorization", &format!("Bearer {token}"))
                .header("X-Node-Token", &token);
        }
        let resp = req.send(payload.as_bytes()).map_err(|e| e.to_string())?;
        if resp.status().is_success() {
            Ok(())
        } else {
            Err(format!("control plane answered HTTP {}", resp.status()))
        }
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::sync::{Arc, Mutex};

    use axum::routing::post;
    use axum::{Json, Router};
    use serde_json::Value;
    use tokio::net::TcpListener;

    use super::*;
    use crate::fake::FakeOrchestrator;
    use crate::sandboxes::Limits;
    use crate::store::Store;

    #[tokio::test]
    async fn node_registers_and_sends_heartbeat_to_cloud() {
        let seen: Arc<Mutex<Vec<(String, Value)>>> = Arc::default();
        let s1 = Arc::clone(&seen);
        let s2 = Arc::clone(&seen);
        let app = Router::new()
            .route(
                "/v1/nodes/register",
                post(move |Json(v): Json<Value>| {
                    let s1 = Arc::clone(&s1);
                    async move {
                        s1.lock().unwrap().push(("register".into(), v));
                        axum::http::StatusCode::CREATED
                    }
                }),
            )
            .route(
                "/v1/nodes/{id}/heartbeat",
                post(move |Json(v): Json<Value>| {
                    let s2 = Arc::clone(&s2);
                    async move {
                        s2.lock().unwrap().push(("heartbeat".into(), v));
                        axum::http::StatusCode::OK
                    }
                }),
            );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await });

        let sandboxes = Sandboxes::new(
            Store::in_memory().unwrap(),
            FakeOrchestrator::default(),
            Limits {
                max_sandboxes: 5,
                cpus: 16,
                memory_mb: 8192,
                min_free_memory_mb: 0,
                max_saved: 5,
            },
        );
        let cfg = FleetConfig {
            cloud_url: format!("http://{addr}"),
            node_token: "node-secret-token".into(),
            node_id: "node-eu-1".into(),
            region: "eu-central".into(),
            advertise_url: "http://127.0.0.1:8080".into(),
            disk_gb: 500,
            node_api_key: "test-api-key".into(),
        };
        register_once(&cfg, &sandboxes).await.unwrap();
        heartbeat_once(&cfg, &sandboxes).await.unwrap();
        server.abort();

        let recorded = seen.lock().unwrap();
        assert_eq!(recorded.len(), 2);
        assert_eq!(recorded[0].0, "register");
        assert_eq!(recorded[0].1["id"], "node-eu-1");
        assert_eq!(recorded[0].1["region"], "eu-central");
        assert_eq!(recorded[1].0, "heartbeat");
        assert_eq!(recorded[1].1["status"], "online");
    }
}
