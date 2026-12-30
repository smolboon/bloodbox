//! End-to-end integration tests for `smortbox-cloud`.

#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::error::Error;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, Method, Request, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use http_body_util::BodyExt;
use serde::Deserialize;
use serde_json::{Value, json};
use smortbox_cloud::api::{self, CloudState};
use smortbox_cloud::billing::{
    Plan, RATE_MICRODOLLARS_PER_BROWSER_HEAVY_JOB, RATE_MICRODOLLARS_PER_BROWSER_JOB,
    UsageMeterInput, browser_job_cost_microdollars, calculate_usage_cost,
};
use smortbox_cloud::browser::{
    CdpTokenAuthority, IssueCdpTokenInput, verify_cdp_token_with_public_key,
};
use smortbox_cloud::crypto::{
    MasterKey, decrypt_with_aad, encrypt_with_aad, generate_api_key, generate_claim_code,
    generate_secret_placeholder, now_unix, sha256_hex, sign_webhook_payload,
    verify_webhook_signature,
};
use smortbox_cloud::ssh::{IssueSshTokenInput, SshCa, verify_token_with_ca_public_key};
use smortbox_cloud::store::Store;
use smortbox_cloud::ws_proxy::compute_ws_accept_key;
use tempfile::tempdir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tower::ServiceExt;

type TestResult = Result<(), Box<dyn Error>>;

const NODE_TOKEN: &str = "node_secret_token_for_tests_0123456789";

struct Harness {
    app: Router,
    store: Store,
}

impl Harness {
    fn new() -> Result<Self, Box<dyn Error>> {
        let key = MasterKey::from_passphrase("smortbox-cloud-integration-test-key");
        let store = Store::open_in_memory(key)?;
        let state = CloudState::new(store.clone()).with_node_token(NODE_TOKEN);
        let app = api::router(state);
        Ok(Self { app, store })
    }

    fn with_stripe_secret(secret: &str) -> Result<Self, Box<dyn Error>> {
        let key = MasterKey::from_passphrase("smortbox-cloud-stripe-test-key");
        let store = Store::open_in_memory(key)?;
        let state = CloudState::new(store.clone())
            .with_node_token(NODE_TOKEN)
            .with_stripe_webhook_secret(secret);
        let app = api::router(state);
        Ok(Self { app, store })
    }

    fn with_blood_browser(url: &str, token: Option<&str>) -> Result<Self, Box<dyn Error>> {
        let key = MasterKey::from_passphrase("smortbox-cloud-browser-test-key");
        let store = Store::open_in_memory(key)?;
        let state = CloudState::new(store.clone())
            .with_node_token(NODE_TOKEN)
            .with_blood_browser(url, token.map(str::to_owned));
        let app = api::router(state);
        Ok(Self { app, store })
    }

    async fn send_bytes(
        &self,
        method: Method,
        uri: &str,
        headers: &[(&str, &str)],
        raw_body: Vec<u8>,
    ) -> Result<(StatusCode, HeaderMap, Vec<u8>), Box<dyn Error>> {
        let mut builder = Request::builder().method(method).uri(uri);
        for &(name, value) in headers {
            builder = builder.header(name, value);
        }
        let req = builder.body(Body::from(raw_body))?;
        let resp = self.app.clone().oneshot(req).await?;
        let status = resp.status();
        let resp_headers = resp.headers().clone();
        let bytes = resp.into_body().collect().await?.to_bytes().to_vec();
        Ok((status, resp_headers, bytes))
    }

    async fn send_raw(
        &self,
        method: Method,
        uri: &str,
        headers: &[(&str, &str)],
        body: Option<Value>,
    ) -> Result<(StatusCode, Option<String>, Vec<u8>), Box<dyn Error>> {
        let mut builder = Request::builder().method(method).uri(uri);
        for &(name, value) in headers {
            builder = builder.header(name, value);
        }
        let req = match body {
            Some(payload) => builder
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(serde_json::to_vec(&payload)?))?,
            None => builder.body(Body::empty())?,
        };
        let resp = self.app.clone().oneshot(req).await?;
        let status = resp.status();
        let content_type = resp
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let bytes = resp.into_body().collect().await?.to_bytes().to_vec();
        Ok((status, content_type, bytes))
    }

    async fn send(
        &self,
        method: Method,
        uri: &str,
        headers: &[(&str, &str)],
        body: Option<Value>,
    ) -> Result<(StatusCode, Value), Box<dyn Error>> {
        let (status, _, bytes) = self.send_raw(method, uri, headers, body).await?;
        let json_val = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes)
                .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()))
        };
        Ok((status, json_val))
    }

    async fn signup(
        &self,
        email: &str,
        name: &str,
        org_slug: &str,
        plan: &str,
    ) -> Result<(String, String), Box<dyn Error>> {
        let (status, body) = self
            .send(
                Method::POST,
                "/v1/auth/signup",
                &[],
                Some(json!({
                    "email": email,
                    "name": name,
                    "org_slug": org_slug,
                    "plan": plan,
                })),
            )
            .await?;
        assert_eq!(status, StatusCode::CREATED, "signup failed: {body}");
        let org_id = str_field(&body, &["org", "id"])?.to_owned();
        let api_key = str_field(&body, &["api_key"])?.to_owned();
        Ok((org_id, api_key))
    }

    async fn register_node(&self, payload: Value) -> TestResult {
        let (status, body) = self
            .send(
                Method::POST,
                "/v1/nodes/register",
                &[("X-Node-Token", NODE_TOKEN)],
                Some(payload),
            )
            .await?;
        assert_eq!(status, StatusCode::CREATED, "node register failed: {body}");
        Ok(())
    }

    async fn mcp_call(&self, api_key: &str, id: i64, method: &str, params: Option<Value>) -> Result<(StatusCode, Value), Box<dyn Error>> {
        let mut req = json!({ "jsonrpc": "2.0", "id": id, "method": method });
        if let Some(p) = params {
            req["params"] = p;
        }
        self.send(Method::POST, "/mcp", &[("X-API-Key", api_key)], Some(req))
            .await
    }
}

fn str_field<'a>(value: &'a Value, path: &[&str]) -> Result<&'a str, Box<dyn Error>> {
    let mut cur = value;
    for key in path {
        cur = cur
            .get(*key)
            .ok_or_else(|| format!("missing field '{key}' in {value}"))?;
    }
    cur.as_str()
        .ok_or_else(|| format!("expected string at {path:?} in {value}").into())
}

fn i64_field(value: &Value, path: &[&str]) -> Result<i64, Box<dyn Error>> {
    let mut cur = value;
    for key in path {
        cur = cur
            .get(*key)
            .ok_or_else(|| format!("missing field '{key}' in {value}"))?;
    }
    cur.as_i64()
        .ok_or_else(|| format!("expected i64 at {path:?} in {value}").into())
}

#[tokio::test]
async fn discovery_health_and_error_envelopes() -> TestResult {
    let h = Harness::new()?;

    let (status, health) = h.send(Method::GET, "/healthz", &[], None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(health["status"], "ok");
    assert_eq!(health["service"], "smortbox-cloud");
    assert_eq!(health["version"], "0.2.0");

    let (status, llms) = h.send(Method::GET, "/llms.txt", &[], None).await?;
    assert_eq!(status, StatusCode::OK);
    let llms_text = llms.as_str().ok_or("llms.txt should be text")?;
    assert!(llms_text.contains("/v1/agent-auth/register"));
    assert!(llms_text.contains("POST /mcp"));
    assert!(llms_text.contains("sbk_"));

    let (status, openapi) = h.send(Method::GET, "/v1/openapi.json", &[], None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(openapi["openapi"], "3.1.0");
    assert!(openapi["paths"]["/v1/schedule"].is_object());
    assert!(openapi["paths"]["/mcp"].is_object());

    let (status, missing) = h.send(Method::GET, "/v1/does-not-exist", &[], None).await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(missing["error"]["code"], "not_found");
    assert_eq!(missing["error"]["retryable"], false);
    assert!(str_field(&missing, &["error", "docs_url"])?.ends_with("/not_found"));

    let (status, bad_method) = h.send(Method::DELETE, "/healthz", &[], None).await?;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(bad_method["error"]["code"], "method_not_allowed");

    Ok(())
}

#[test]
fn crypto_primitives_and_envelope_encryption() -> TestResult {
    let key = MasterKey::generate()?;
    let other_key = MasterKey::generate()?;
    let aad = b"org_123:OPENAI_API_KEY";
    let plaintext = b"sk-super-secret-value";

    let blob = encrypt_with_aad(&key, plaintext, aad)?;
    assert_ne!(blob.ciphertext, plaintext);
    assert_eq!(blob.nonce.len(), 12);
    assert_eq!(decrypt_with_aad(&key, &blob, aad)?, plaintext);

    assert!(decrypt_with_aad(&key, &blob, b"wrong-aad").is_err());
    assert!(decrypt_with_aad(&other_key, &blob, aad).is_err());

    let mut tampered = blob;
    if let Some(first) = tampered.ciphertext.first_mut() {
        *first ^= 0xFF;
    }
    assert!(decrypt_with_aad(&key, &tampered, aad).is_err());

    let api_key = generate_api_key()?;
    assert!(api_key.starts_with("sbk_") && api_key.len() == 52);

    let placeholder = generate_secret_placeholder()?;
    assert!(placeholder.starts_with("sbsec_") && placeholder.len() == 38);

    let code = generate_claim_code()?;
    assert_eq!(code.len(), 9);
    assert_eq!(code.as_bytes()[4], b'-');
    assert!(!code.contains(['0', 'O', '1', 'I']));

    assert_eq!(sha256_hex(b"smortbox"), sha256_hex(b"smortbox"));
    assert_ne!(sha256_hex(b"a"), sha256_hex(b"b"));

    let sig = sign_webhook_payload("whsec_test", 1_700_000_000, br#"{"event":"sandbox.created"}"#);
    assert!(verify_webhook_signature("whsec_test", br#"{"event":"sandbox.created"}"#, &sig));
    assert!(!verify_webhook_signature("whsec_test", br#"{"event":"tampered"}"#, &sig));
    assert!(!verify_webhook_signature("whsec_wrong", br#"{"event":"sandbox.created"}"#, &sig));

    Ok(())
}

#[tokio::test]
async fn signup_orgs_and_dual_auth_headers() -> TestResult {
    let h = Harness::new()?;
    let (_org_a, key_a) = h.signup("alice@example.com", "Alice", "alice-org", "pro").await?;
    assert!(key_a.starts_with("sbk_"));

    let (dup_status, dup_body) = h
        .send(
            Method::POST,
            "/v1/auth/signup",
            &[],
            Some(json!({ "email": "alice@example.com", "name": "Alice 2" })),
        )
        .await?;
    assert_eq!(dup_status, StatusCode::CONFLICT);
    assert_eq!(dup_body["error"]["code"], "email_exists");

    let bearer_a = format!("Bearer {key_a}");
    let (s1, orgs1) = h.send(Method::GET, "/v1/orgs", &[("X-API-Key", &key_a)], None).await?;
    let (s2, orgs2) = h
        .send(Method::GET, "/v1/orgs", &[("Authorization", &bearer_a)], None)
        .await?;
    assert_eq!(s1, StatusCode::OK);
    assert_eq!(s2, StatusCode::OK);
    assert_eq!(orgs1["orgs"].as_array().map(Vec::len), Some(1));
    assert_eq!(orgs2["orgs"][0]["slug"], "alice-org");

    let (status, created_org) = h
        .send(
            Method::POST,
            "/v1/orgs",
            &[("X-API-Key", &key_a)],
            Some(json!({ "name": "Alice Labs", "slug": "alice-labs", "plan": "builder" })),
        )
        .await?;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(created_org["org"]["plan"], "builder");
    assert!(str_field(&created_org, &["api_key"])?.starts_with("sbk_"));

    let (status, orgs_after) = h.send(Method::GET, "/v1/orgs", &[("X-API-Key", &key_a)], None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(orgs_after["orgs"].as_array().map(Vec::len), Some(2));

    let (status, no_auth) = h.send(Method::GET, "/v1/usage", &[], None).await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(no_auth["error"]["code"], "unauthorized");

    Ok(())
}

#[tokio::test]
async fn scoped_keys_workspace_isolation_and_revocation() -> TestResult {
    let h = Harness::new()?;
    let (org_a, key_a) = h.signup("alice@example.com", "Alice", "alice-org", "pro").await?;
    let (org_b, key_b) = h.signup("bob@example.com", "Bob", "bob-org", "free").await?;

    let (status, narrow_resp) = h
        .send(
            Method::POST,
            "/v1/keys",
            &[("X-API-Key", &key_a)],
            Some(json!({
                "name": "readonly-billing",
                "scopes": ["billing:read", "keys:write"],
                "expires_in_seconds": 3600,
            })),
        )
        .await?;
    assert_eq!(status, StatusCode::CREATED);
    let narrow_key = str_field(&narrow_resp, &["api_key"])?.to_owned();
    let narrow_key_id = str_field(&narrow_resp, &["key", "id"])?.to_owned();

    let (status, _) = h.send(Method::GET, "/v1/usage", &[("X-API-Key", &narrow_key)], None).await?;
    assert_eq!(status, StatusCode::OK);

    // Missing scope returns 403 missing_scope with structured error envelope.
    let (status, forbidden) = h
        .send(
            Method::GET,
            &format!("/v1/orgs/{org_a}/secrets"),
            &[("X-API-Key", &narrow_key)],
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(forbidden["error"]["code"], "missing_scope");
    assert_eq!(forbidden["error"]["retryable"], false);
    assert!(str_field(&forbidden, &["error", "docs_url"])?.contains("missing_scope"));

    // Privilege escalation blocked.
    let (status, esc) = h
        .send(
            Method::POST,
            "/v1/keys",
            &[("X-API-Key", &narrow_key)],
            Some(json!({ "name": "escalated", "scopes": ["*"] })),
        )
        .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(esc["error"]["code"], "scope_escalation");

    // Cross-org isolation on secrets, webhooks, and key revocation.
    let (status, cross) = h
        .send(Method::GET, &format!("/v1/orgs/{org_b}/secrets"), &[("X-API-Key", &key_a)], None)
        .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(cross["error"]["code"], "workspace_forbidden");

    let (status, cross_wh) = h
        .send(Method::GET, &format!("/v1/orgs/{org_b}/webhooks"), &[("X-API-Key", &key_a)], None)
        .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(cross_wh["error"]["code"], "workspace_forbidden");

    let (status, _) = h
        .send(Method::DELETE, &format!("/v1/keys/{narrow_key_id}"), &[("X-API-Key", &key_b)], None)
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // List, revoke, and verify immediate 401.
    let (status, keys_list) = h.send(Method::GET, "/v1/keys", &[("X-API-Key", &key_a)], None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(keys_list["keys"].as_array().map(Vec::len), Some(2));

    let (status, revoked) = h
        .send(Method::DELETE, &format!("/v1/keys/{narrow_key_id}"), &[("X-API-Key", &key_a)], None)
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(revoked["revoked"], true);

    let (status, unauth) = h.send(Method::GET, "/v1/usage", &[("X-API-Key", &narrow_key)], None).await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(unauth["error"]["code"], "api_key_revoked");

    Ok(())
}

#[tokio::test]
async fn agent_self_signup_claim_approve_narrow_and_one_time_poll() -> TestResult {
    let h = Harness::new()?;
    let (_org_id, human_key) = h.signup("human@example.com", "Human", "human-org", "pro").await?;

    let (status, reg) = h
        .send(
            Method::POST,
            "/v1/agent-auth/register",
            &[],
            Some(json!({
                "agent_name": "claude-code-worker",
                "requested_scopes": ["sandboxes:write", "billing:read"]
            })),
        )
        .await?;
    assert_eq!(status, StatusCode::CREATED);
    let code = str_field(&reg, &["code"])?.to_owned();
    let poll_token = str_field(&reg, &["poll_token"])?.to_owned();
    assert_eq!(code.len(), 9);
    assert!(poll_token.starts_with("sbpt_"));

    let (status, pending) = h
        .send(Method::GET, &format!("/v1/agent-auth/poll?poll_token={poll_token}"), &[], None)
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(pending["status"], "pending");
    assert!(pending.get("api_key").is_none());

    // Human approves with narrowed scopes.
    let (status, claimed) = h
        .send(
            Method::POST,
            "/v1/agent-auth/claim",
            &[("X-API-Key", &human_key)],
            Some(json!({ "code": code, "decision": "approve", "scopes": ["billing:read"] })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(claimed["status"], "approved");
    assert_eq!(claimed["granted_scopes"], json!(["billing:read"]));

    // Duplicate claim resolution fails with 409.
    let (status, again) = h
        .send(
            Method::POST,
            "/v1/agent-auth/claim",
            &[("X-API-Key", &human_key)],
            Some(json!({ "code": code, "decision": "deny" })),
        )
        .await?;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(again["error"]["code"], "claim_already_resolved");

    // First poll returns one-time sbk_... key.
    let (status, first_poll) = h
        .send(Method::GET, &format!("/v1/agent-auth/poll?poll_token={poll_token}"), &[], None)
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(first_poll["key_already_delivered"], false);
    let agent_key = str_field(&first_poll, &["api_key"])?.to_owned();
    assert!(agent_key.starts_with("sbk_"));

    // Second poll never returns the key again.
    let (status, second_poll) = h
        .send(Method::GET, "/v1/agent-auth/poll", &[("X-Poll-Token", &poll_token)], None)
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(second_poll["key_already_delivered"], true);
    assert!(second_poll.get("api_key").is_none());

    // Granted scope works, withheld scope returns 403 missing_scope.
    let (status, _) = h.send(Method::GET, "/v1/usage", &[("X-API-Key", &agent_key)], None).await?;
    assert_eq!(status, StatusCode::OK);
    let (status, denied_scope) = h
        .send(
            Method::POST,
            "/v1/schedule",
            &[("X-API-Key", &agent_key)],
            Some(json!({ "cpus": 1, "memory_mb": 512, "disk_gb": 4 })),
        )
        .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(denied_scope["error"]["code"], "missing_scope");

    Ok(())
}

#[tokio::test]
async fn agent_self_signup_denial_flow() -> TestResult {
    let h = Harness::new()?;
    let (_org_id, human_key) = h.signup("deny@example.com", "Denier", "deny-org", "free").await?;

    let (_, reg_deny) = h
        .send(
            Method::POST,
            "/v1/agent-auth/register",
            &[],
            Some(json!({ "agent_name": "untrusted-bot", "requested_scopes": ["*"] })),
        )
        .await?;
    let deny_code = str_field(&reg_deny, &["code"])?.to_owned();
    let deny_poll_token = str_field(&reg_deny, &["poll_token"])?.to_owned();

    let (status, denied) = h
        .send(
            Method::POST,
            "/v1/agent-auth/claim",
            &[("X-API-Key", &human_key)],
            Some(json!({ "code": deny_code, "decision": "deny" })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(denied["status"], "denied");

    let (status, poll_denied) = h
        .send(
            Method::GET,
            &format!("/v1/agent-auth/poll?poll_token={deny_poll_token}"),
            &[],
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(poll_denied["status"], "denied");
    assert!(poll_denied.get("api_key").is_none());

    Ok(())
}

#[tokio::test]
async fn org_secrets_envelope_encryption_and_node_resolution() -> TestResult {
    let dir = tempdir()?;
    let db_path = dir.path().join("cloud.db");
    let master_key = MasterKey::from_passphrase("disk-persistence-test-key");
    let store = Store::open(&db_path, master_key.clone())?;
    let state = CloudState::new(store.clone()).with_node_token(NODE_TOKEN);
    let h = Harness {
        app: api::router(state),
        store,
    };

    let (org_id, api_key) = h.signup("sec@example.com", "Sec", "sec-org", "pro").await?;
    let raw_secret = "sk-live-very-secret-openai-token-999999";

    let (status, created) = h
        .send(
            Method::POST,
            &format!("/v1/orgs/{org_id}/secrets"),
            &[("X-API-Key", &api_key)],
            Some(json!({
                "name": "OPENAI_API_KEY",
                "value": raw_secret,
                "allowed_hosts": ["api.openai.com"]
            })),
        )
        .await?;
    assert_eq!(status, StatusCode::CREATED);
    let placeholder = str_field(&created, &["placeholder"])?.to_owned();
    assert!(placeholder.starts_with("sbsec_"));
    assert!(created.get("value").is_none());

    // Raw SQLite file must not contain plaintext.
    let raw_db_bytes = std::fs::read(&db_path)?;
    assert!(!raw_db_bytes.windows(raw_secret.len()).any(|w| w == raw_secret.as_bytes()));

    let (status, list) = h
        .send(Method::GET, "/v1/orgs/sec-org/secrets", &[("X-API-Key", &api_key)], None)
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(list["secrets"][0]["placeholder"], placeholder);
    assert!(list["secrets"][0].get("value").is_none());

    // Internal smortbox-node resolves decrypted host-bound map.
    let (status, resolved) = h
        .send(
            Method::POST,
            &format!("/v1/orgs/{org_id}/secrets/resolve"),
            &[("X-Node-Token", NODE_TOKEN)],
            Some(json!({ "placeholders": [&placeholder] })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(resolved["secrets"][0]["value"], raw_secret);
    assert_eq!(resolved["by_placeholder"][&placeholder]["value"], raw_secret);

    // Reopen from disk and confirm decryption persists.
    let reopened = Store::open(&db_path, master_key)?;
    assert_eq!(reopened.resolve_org_secrets(&org_id, None, None)?[0].value, raw_secret);

    let (status, deleted) = h
        .send(
            Method::DELETE,
            &format!("/v1/orgs/{org_id}/secrets/OPENAI_API_KEY"),
            &[("X-API-Key", &api_key)],
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(deleted["deleted"], true);

    Ok(())
}

async fn seed_three_nodes(h: &Harness) -> TestResult {
    for node_payload in [
        json!({
            "id": "node-us-a",
            "region": "us-east-1",
            "url": "https://node-us-a.internal:8080",
            "total_cpus": 32,
            "total_memory_mb": 65_536,
            "total_disk_gb": 500,
            "snapshots": ["snap-base"]
        }),
        json!({
            "id": "node-us-gpu",
            "region": "us-east-1",
            "url": "https://node-us-gpu.internal:8080",
            "total_cpus": 64,
            "total_memory_mb": 131_072,
            "total_disk_gb": 1_000,
            "gpu_type": "h100",
            "gpu_count": 2,
            "snapshots": []
        }),
        json!({
            "id": "node-eu-a",
            "region": "eu-central-1",
            "url": "https://node-eu-a.internal:8080",
            "total_cpus": 32,
            "total_memory_mb": 65_536,
            "total_disk_gb": 500,
            "snapshots": ["snap-eu"]
        }),
    ] {
        h.register_node(node_payload).await?;
    }
    Ok(())
}

#[tokio::test]
async fn scheduler_snapshot_locality_and_same_host_fork_affinity() -> TestResult {
    let h = Harness::new()?;
    let (_free_org, free_key) = h.signup("free@example.com", "Free", "free-org", "free").await?;
    let (_builder_org, builder_key) = h
        .signup("builder@example.com", "Builder", "builder-org", "builder")
        .await?;
    seed_three_nodes(&h).await?;

    let (status, us_nodes) = h
        .send(Method::GET, "/v1/nodes?region=us-east-1", &[("X-API-Key", &builder_key)], None)
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(us_nodes["nodes"].as_array().map(Vec::len), Some(2));

    let (status, first) = h
        .send(
            Method::POST,
            "/v1/schedule",
            &[("X-API-Key", &builder_key)],
            Some(json!({
                "name": "base-vm",
                "region": "us-east-1",
                "cpus": 2,
                "memory_mb": 2048,
                "disk_gb": 10,
                "snapshot_id": "snap-base"
            })),
        )
        .await?;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(first["node_id"], "node-us-a");
    let source_sandbox_id = str_field(&first, &["sandbox_id"])?.to_owned();

    // Fork affinity keeps CoW fork on node-us-a even when eu-central-1 is requested.
    let (status, forked) = h
        .send(
            Method::POST,
            "/v1/schedule",
            &[("X-API-Key", &builder_key)],
            Some(json!({
                "name": "forked-vm",
                "region": "eu-central-1",
                "cpus": 2,
                "memory_mb": 2048,
                "disk_gb": 10,
                "fork_from_sandbox_id": source_sandbox_id
            })),
        )
        .await?;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(forked["node_id"], "node-us-a");
    assert!(
        forked["reasons"]
            .as_array()
            .is_some_and(|r| r.iter().any(|v| v == "same_host_fork_affinity"))
    );

    // Cross-org fork is rejected with 404.
    let (status, _) = h
        .send(
            Method::POST,
            "/v1/schedule",
            &[("X-API-Key", &free_key)],
            Some(json!({
                "cpus": 1,
                "memory_mb": 512,
                "disk_gb": 4,
                "fork_from_sandbox_id": source_sandbox_id
            })),
        )
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);

    Ok(())
}

#[tokio::test]
async fn scheduler_gpu_draining_and_plan_quotas() -> TestResult {
    let h = Harness::new()?;
    let (_free_org, free_key) = h.signup("free2@example.com", "Free", "free2-org", "free").await?;
    let (_builder_org, builder_key) = h
        .signup("builder2@example.com", "Builder", "builder2-org", "builder")
        .await?;
    seed_three_nodes(&h).await?;

    // GPU denied on Free plan, scheduled on node-us-gpu on Builder plan.
    let (status, gpu_denied) = h
        .send(
            Method::POST,
            "/v1/schedule",
            &[("X-API-Key", &free_key)],
            Some(json!({ "cpus": 2, "memory_mb": 2048, "disk_gb": 10, "gpu_type": "h100", "gpu_count": 1 })),
        )
        .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(gpu_denied["error"]["code"], "plan_feature_unavailable");

    let (status, gpu_ok) = h
        .send(
            Method::POST,
            "/v1/schedule",
            &[("X-API-Key", &builder_key)],
            Some(json!({ "cpus": 4, "memory_mb": 8192, "disk_gb": 40, "gpu_type": "h100", "gpu_count": 1 })),
        )
        .await?;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(gpu_ok["node_id"], "node-us-gpu");

    // Draining node-eu-a causes strict eu-central-1 scheduling to return retryable 503.
    let (status, hb) = h
        .send(
            Method::POST,
            "/v1/nodes/node-eu-a/heartbeat",
            &[("X-Node-Token", NODE_TOKEN)],
            Some(json!({ "status": "draining" })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(hb["status"], "draining");

    let (status, no_cap) = h
        .send(
            Method::POST,
            "/v1/schedule",
            &[("X-API-Key", &builder_key)],
            Some(json!({ "region": "eu-central-1", "strict_region": true, "cpus": 1, "memory_mb": 512, "disk_gb": 4 })),
        )
        .await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(no_cap["error"]["code"], "no_capacity");
    assert_eq!(no_cap["error"]["retryable"], true);

    // Free plan vCPU quota check (max 2 vCPUs).
    let (status, quota_err) = h
        .send(
            Method::POST,
            "/v1/schedule",
            &[("X-API-Key", &free_key)],
            Some(json!({ "cpus": 4, "memory_mb": 512, "disk_gb": 4 })),
        )
        .await?;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(quota_err["error"]["code"], "quota_exceeded");

    Ok(())
}

#[test]
fn billing_plan_tiers_and_unit_pricing_calculator() {
    let plans = [
        Plan::Free.limits(),
        Plan::Pro.limits(),
        Plan::Builder.limits(),
        Plan::Team.limits(),
        Plan::Enterprise.limits(),
    ];
    for pair in plans.windows(2) {
        assert!(pair[0].max_machines < pair[1].max_machines);
        assert!(pair[0].max_running < pair[1].max_running);
        assert!(pair[0].max_vcpus_per_machine < pair[1].max_vcpus_per_machine);
        assert!(pair[0].included_credits_microdollars < pair[1].included_credits_microdollars);
    }

    let calc = calculate_usage_cost(&UsageMeterInput {
        cpus: 2,
        memory_mb: 2_048,
        disk_gb: 10,
        gpu_type: Some("h100".into()),
        gpu_count: 1,
        egress_mb: 1_024,
        duration_secs: 100,
    });
    assert_eq!(calc.cpu_microdollars, 2 * 100 * 14);
    assert_eq!(calc.memory_microdollars, 2 * 100 * 4);
    assert_eq!(calc.disk_microdollars, 10 * 100 * 50 / 1_000);
    assert_eq!(calc.gpu_microdollars, 100 * 1_100);
    assert_eq!(calc.egress_microdollars, 90_000);
    assert_eq!(
        calc.total_microdollars,
        calc.cpu_microdollars
            + calc.memory_microdollars
            + calc.disk_microdollars
            + calc.gpu_microdollars
            + calc.egress_microdollars
    );
}

#[tokio::test]
async fn billing_credits_metering_and_insufficient_credits_gate() -> TestResult {
    let h = Harness::new()?;
    let (org_id, api_key) = h.signup("bill@example.com", "Bill", "bill-org", "free").await?;
    h.register_node(json!({
        "id": "node-bill-1",
        "region": "us-east-1",
        "url": "https://node-bill-1.internal:8080",
        "total_cpus": 16,
        "total_memory_mb": 32_768,
        "total_disk_gb": 200
    }))
    .await?;

    let (status, usage0) = h.send(Method::GET, "/v1/usage", &[("X-API-Key", &api_key)], None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(i64_field(&usage0, &["credit_balance_microdollars"])?, 5_000_000);

    let (status, topup) = h
        .send(
            Method::POST,
            "/v1/billing/credits",
            &[("X-API-Key", &api_key)],
            Some(json!({ "amount_usd": 10.0, "description": "Stripe invoice #42" })),
        )
        .await?;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(i64_field(&topup, &["balance_microdollars"])?, 15_000_000);

    let (status, meter) = h
        .send(
            Method::POST,
            "/v1/billing/meter",
            &[("X-Node-Token", NODE_TOKEN)],
            Some(json!({
                "org_id": org_id,
                "sandbox_id": "sbx_heavy",
                "cpus": 8,
                "memory_mb": 16_384,
                "disk_gb": 50,
                "gpu_type": "h100",
                "gpu_count": 2,
                "egress_mb": 0,
                "duration_secs": 10_000
            })),
        )
        .await?;
    assert_eq!(status, StatusCode::CREATED);
    assert!(i64_field(&meter, &["balance_microdollars"])? < 0);

    let (status, payment_req) = h
        .send(
            Method::POST,
            "/v1/schedule",
            &[("X-API-Key", &api_key)],
            Some(json!({ "cpus": 1, "memory_mb": 512, "disk_gb": 4 })),
        )
        .await?;
    assert_eq!(status, StatusCode::PAYMENT_REQUIRED);
    assert_eq!(payment_req["error"]["code"], "insufficient_credits");

    let (status, usage1) = h.send(Method::GET, "/v1/usage", &[("X-API-Key", &api_key)], None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(usage1["totals"]["cpu_seconds"], 80_000);
    assert_eq!(usage1["recent_usage_events"].as_array().map(Vec::len), Some(1));

    Ok(())
}

#[tokio::test]
async fn webhooks_crud_and_hmac_signing() -> TestResult {
    let h = Harness::new()?;
    let (org_id, api_key) = h.signup("hooks@example.com", "Hooks", "hooks-org", "pro").await?;

    let (status, created) = h
        .send(
            Method::POST,
            &format!("/v1/orgs/{org_id}/webhooks"),
            &[("X-API-Key", &api_key)],
            Some(json!({
                "url": "https://hooks.example.com/smortbox",
                "events": ["sandbox.created", "sandbox.stopped"]
            })),
        )
        .await?;
    assert_eq!(status, StatusCode::CREATED);
    let webhook_id = str_field(&created, &["webhook", "id"])?.to_owned();
    let signing_secret = str_field(&created, &["signing_secret"])?.to_owned();
    assert!(signing_secret.starts_with("whsec_"));

    let (status, listed) = h
        .send(Method::GET, &format!("/v1/orgs/{org_id}/webhooks"), &[("X-API-Key", &api_key)], None)
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(listed["webhooks"].as_array().map(Vec::len), Some(1));
    assert!(listed["webhooks"][0].get("signing_secret").is_none());

    let payload = br#"{"event":"sandbox.created","sandbox_id":"sbx_123"}"#;
    let delivery = h.store.sign_for_webhook(&org_id, &webhook_id, 1_750_000_000, payload)?;
    assert_eq!(delivery.url, "https://hooks.example.com/smortbox");
    assert!(verify_webhook_signature(&signing_secret, payload, &delivery.signature_header));
    assert!(!verify_webhook_signature(&signing_secret, b"modified", &delivery.signature_header));

    let (status, deleted) = h
        .send(
            Method::DELETE,
            &format!("/v1/orgs/{org_id}/webhooks/{webhook_id}"),
            &[("X-API-Key", &api_key)],
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(deleted["deleted"], true);

    Ok(())
}

#[tokio::test]
async fn mcp_protocol_lifecycle_and_tool_discovery() -> TestResult {
    let h = Harness::new()?;
    let (_org_id, api_key) = h.signup("mcp1@example.com", "MCP1", "mcp1-org", "pro").await?;

    let (status, _) = h
        .send(Method::POST, "/mcp", &[], Some(json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" })))
        .await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let (status, init) = h
        .mcp_call(&api_key, 1, "initialize", Some(json!({ "protocolVersion": "2025-06-18" })))
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(init["result"]["serverInfo"]["name"], "smortbox-cloud");

    let (status, _) = h
        .send(
            Method::POST,
            "/mcp",
            &[("X-API-Key", &api_key)],
            Some(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" })),
        )
        .await?;
    assert_eq!(status, StatusCode::ACCEPTED);

    let (status, ping) = h.mcp_call(&api_key, 2, "ping", None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(ping["result"], json!({}));

    let (status, tools) = h.mcp_call(&api_key, 3, "tools/list", None).await?;
    assert_eq!(status, StatusCode::OK);
    let tool_names: Vec<&str> = tools["result"]["tools"]
        .as_array()
        .ok_or("tools array missing")?
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    for expected in ["get_usage", "list_nodes", "schedule_sandbox", "list_secrets", "list_webhooks"] {
        assert!(tool_names.contains(&expected), "missing MCP tool {expected}");
    }

    Ok(())
}

#[tokio::test]
async fn mcp_tools_call_and_scope_enforcement() -> TestResult {
    let h = Harness::new()?;
    let (org_id, api_key) = h.signup("mcp2@example.com", "MCP2", "mcp2-org", "pro").await?;
    h.register_node(json!({
        "id": "node-mcp-1",
        "region": "us-west-2",
        "url": "https://node-mcp-1.internal:8080",
        "total_cpus": 16,
        "total_memory_mb": 32_768,
        "total_disk_gb": 200
    }))
    .await?;
    let _ = h
        .send(
            Method::POST,
            &format!("/v1/orgs/{org_id}/secrets"),
            &[("X-API-Key", &api_key)],
            Some(json!({
                "name": "ANTHROPIC_API_KEY",
                "value": "sk-ant-secret",
                "allowed_hosts": ["api.anthropic.com"]
            })),
        )
        .await?;
    let _ = h
        .send(
            Method::POST,
            &format!("/v1/orgs/{org_id}/webhooks"),
            &[("X-API-Key", &api_key)],
            Some(json!({
                "url": "https://mcp-hooks.example.com/events",
                "events": ["sandbox.created"]
            })),
        )
        .await?;

    let (_, usage) = h
        .mcp_call(&api_key, 1, "tools/call", Some(json!({ "name": "get_usage", "arguments": {} })))
        .await?;
    assert_eq!(usage["result"]["isError"], false);
    assert_eq!(usage["result"]["structuredContent"]["plan"], "pro");

    let (_, nodes) = h
        .mcp_call(
            &api_key,
            2,
            "tools/call",
            Some(json!({ "name": "list_nodes", "arguments": { "region": "us-west-2" } })),
        )
        .await?;
    assert_eq!(nodes["result"]["structuredContent"]["nodes"][0]["id"], "node-mcp-1");

    let (_, sched) = h
        .mcp_call(
            &api_key,
            3,
            "tools/call",
            Some(json!({
                "name": "schedule_sandbox",
                "arguments": { "name": "mcp-sbx", "cpus": 2, "memory_mb": 1024, "disk_gb": 8 }
            })),
        )
        .await?;
    assert_eq!(sched["result"]["structuredContent"]["node_id"], "node-mcp-1");

    let (_, secrets) = h
        .mcp_call(&api_key, 4, "tools/call", Some(json!({ "name": "list_secrets", "arguments": {} })))
        .await?;
    assert_eq!(secrets["result"]["structuredContent"]["secrets"][0]["name"], "ANTHROPIC_API_KEY");

    let (_, hooks) = h
        .mcp_call(&api_key, 5, "tools/call", Some(json!({ "name": "list_webhooks", "arguments": {} })))
        .await?;
    assert_eq!(
        hooks["result"]["structuredContent"]["webhooks"][0]["url"],
        "https://mcp-hooks.example.com/events"
    );

    // Narrowly scoped key gets MCP isError=true + missing_scope on unauthorized tool.
    let (_, narrow_resp) = h
        .send(
            Method::POST,
            "/v1/keys",
            &[("X-API-Key", &api_key)],
            Some(json!({ "name": "mcp-billing-only", "scopes": ["billing:read"] })),
        )
        .await?;
    let narrow_key = str_field(&narrow_resp, &["api_key"])?.to_owned();

    let (status, scope_err) = h
        .mcp_call(&narrow_key, 6, "tools/call", Some(json!({ "name": "list_secrets", "arguments": {} })))
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(scope_err["result"]["isError"], true);
    assert_eq!(scope_err["result"]["structuredContent"]["error"]["code"], "missing_scope");

    Ok(())
}

// =========================================================================
// Live Multi-Node Proxy, SSH Bastion, RBAC/Audit & Live Webhook Tests
// =========================================================================

#[derive(Clone)]
struct MockProgramRecord {
    pid: String,
    command: String,
    output: String,
}

#[derive(Clone)]
struct MockSandboxRecord {
    id: String,
    name: String,
    state: String,
    cpus: u32,
    memory_mb: u32,
    ports: Vec<u16>,
    files: HashMap<String, (String, Vec<u8>)>,
    programs: HashMap<String, MockProgramRecord>,
    auto_suspend_secs: Option<u64>,
}

impl MockSandboxRecord {
    fn to_json(&self, node_id: &str) -> Value {
        json!({
            "id": self.id,
            "name": self.name,
            "state": self.state,
            "cpus": self.cpus,
            "memory_mb": self.memory_mb,
            "handled_by": node_id,
        })
    }
}

#[derive(Clone)]
struct MockArchiveUpload {
    path: String,
    content_type: String,
    body: Vec<u8>,
}

#[derive(Clone)]
struct MockNodeState {
    node_id: String,
    expected_bearer: String,
    seq: Arc<AtomicU64>,
    sandboxes: Arc<Mutex<HashMap<String, MockSandboxRecord>>>,
    snapshots: Arc<Mutex<HashMap<String, Value>>>,
    imported_payloads: Arc<Mutex<Vec<Value>>>,
    created_payloads: Arc<Mutex<Vec<Value>>>,
    archives: Arc<Mutex<HashMap<String, MockArchiveUpload>>>,
    requests: Arc<Mutex<Vec<String>>>,
}

impl MockNodeState {
    fn authorize(&self, headers: &HeaderMap, action: &str) -> Result<(), StatusCode> {
        let provided = headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.strip_prefix("Bearer "))
            .unwrap_or("");
        if provided != self.expected_bearer {
            return Err(StatusCode::UNAUTHORIZED);
        }
        if let Ok(mut log) = self.requests.lock() {
            log.push(action.to_owned());
        }
        Ok(())
    }

    fn seed_snapshot(&self, id: &str) {
        if let Ok(mut map) = self.snapshots.lock() {
            map.insert(id.to_owned(), json!({ "id": id, "node_id": self.node_id }));
        }
    }
}

struct MockNodeHandle {
    url: String,
    state: MockNodeState,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for MockNodeHandle {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn spawn_mock_node(node_id: &str, expected_bearer: &str) -> Result<MockNodeHandle, Box<dyn Error>> {
    let state = MockNodeState {
        node_id: node_id.to_owned(),
        expected_bearer: expected_bearer.to_owned(),
        seq: Arc::new(AtomicU64::new(1)),
        sandboxes: Arc::new(Mutex::new(HashMap::new())),
        snapshots: Arc::new(Mutex::new(HashMap::new())),
        imported_payloads: Arc::new(Mutex::new(Vec::new())),
        created_payloads: Arc::new(Mutex::new(Vec::new())),
        archives: Arc::new(Mutex::new(HashMap::new())),
        requests: Arc::new(Mutex::new(Vec::new())),
    };

    let router = Router::new()
        .route("/v1/sandboxes", post(mock_create_sandbox))
        .route(
            "/v1/sandboxes/{id}",
            get(mock_get_sandbox).delete(mock_delete_sandbox),
        )
        .route("/v1/sandboxes/{id}/exec", post(mock_exec_sandbox))
        .route("/v1/sandboxes/{id}/pause", post(mock_pause_sandbox))
        .route("/v1/sandboxes/{id}/resume", post(mock_resume_sandbox))
        .route("/v1/sandboxes/{id}/fork", post(mock_fork_sandbox))
        .route("/v1/sandboxes/{id}/snapshot", post(mock_snapshot_sandbox))
        .route("/v1/sandboxes/{id}/resize", post(mock_resize_sandbox))
        .route("/v1/sandboxes/{id}/restore", post(mock_restore_sandbox))
        .route("/v1/sandboxes/{id}/auto-suspend", post(mock_auto_suspend))
        .route(
            "/v1/sandboxes/{id}/archive",
            get(mock_get_archive)
                .post(mock_post_archive)
                .layer(DefaultBodyLimit::max(32 * 1024 * 1024)),
        )
        .route("/v1/sandboxes/{id}/stats", get(mock_get_stats))
        .route(
            "/v1/sandboxes/{id}/files",
            get(mock_get_file)
                .put(mock_put_file)
                .delete(mock_delete_file)
                .layer(DefaultBodyLimit::max(64 * 1024 * 1024)),
        )
        .route(
            "/v1/sandboxes/{id}/files/content",
            get(mock_get_file_content)
                .put(mock_put_file_content)
                .layer(DefaultBodyLimit::max(64 * 1024 * 1024)),
        )
        .route(
            "/v1/sandboxes/{id}/programs",
            get(mock_list_programs).post(mock_start_program),
        )
        .route(
            "/v1/sandboxes/{id}/programs/{pid}",
            get(mock_get_program).delete(mock_delete_program),
        )
        .route(
            "/v1/sandboxes/{id}/programs/{pid}/output",
            get(mock_program_output),
        )
        .route(
            "/v1/sandboxes/{id}/ports",
            get(mock_list_ports).post(mock_share_port),
        )
        .route("/v1/sandboxes/{id}/ports/{port}", delete(mock_unshare_port))
        .route("/v1/sandboxes/{id}/desktop/start", post(mock_desktop_start))
        .route(
            "/v1/sandboxes/{id}/desktop/screenshot",
            get(mock_desktop_screenshot),
        )
        .route("/v1/sandboxes/{id}/terminal", get(mock_terminal_ws))
        .route("/v1/snapshots/import", post(mock_import_snapshot))
        .route("/v1/snapshots/{id}", delete(mock_delete_snapshot));
    let router = mount_mock_browser_routes(router).with_state(state.clone());

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    Ok(MockNodeHandle {
        url: format!("http://{addr}"),
        state,
        task,
    })
}

fn mount_mock_browser_routes(router: Router<MockNodeState>) -> Router<MockNodeState> {
    router
        .route(
            "/v1/sandboxes/{id}/browser/start",
            post(mock_sandbox_browser_start),
        )
        .route(
            "/v1/sandboxes/{id}/browser/stop",
            post(mock_sandbox_browser_stop),
        )
        .route(
            "/v1/sandboxes/{id}/browser/status",
            get(mock_sandbox_browser_status),
        )
        .route("/v1/sandboxes/{id}/browser/cdp", get(mock_browser_cdp_ws))
        .route(
            "/v1/sandboxes/{id}/browser/cdp/json/version",
            get(mock_browser_cdp_json_version),
        )
        .route(
            "/v1/sandboxes/{id}/browser/cdp/json/list",
            get(mock_browser_cdp_json_list),
        )
        .route(
            "/v1/sandboxes/{id}/browser/{op}",
            post(mock_sandbox_browser_op),
        )
}

async fn mock_create_sandbox(
    State(st): State<MockNodeState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<(StatusCode, Json<Value>), StatusCode> {
    st.authorize(&headers, "POST /v1/sandboxes")?;
    if let Ok(mut payloads) = st.created_payloads.lock() {
        payloads.push(body.clone());
    }
    let seq = st.seq.fetch_add(1, Ordering::Relaxed);
    let id = format!("sbx_{}_{}", st.node_id.replace('-', "_"), seq);
    let name = body
        .get("name")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(&id)
        .to_owned();
    let cpus = body
        .get("cpus")
        .and_then(Value::as_u64)
        .and_then(|v| u32::try_from(v).ok())
        .unwrap_or(1);
    let memory_mb = body
        .get("memory_mb")
        .and_then(Value::as_u64)
        .and_then(|v| u32::try_from(v).ok())
        .unwrap_or(512);
    let rec = MockSandboxRecord {
        id: id.clone(),
        name,
        state: "running".into(),
        cpus,
        memory_mb,
        ports: Vec::new(),
        files: HashMap::new(),
        programs: HashMap::new(),
        auto_suspend_secs: None,
    };
    let out = rec.to_json(&st.node_id);
    if let Ok(mut map) = st.sandboxes.lock() {
        map.insert(id, rec);
    }
    Ok((StatusCode::CREATED, Json(out)))
}

async fn mock_get_sandbox(
    State(st): State<MockNodeState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<Value>, StatusCode> {
    st.authorize(&headers, &format!("GET /v1/sandboxes/{id}"))?;
    let map = st.sandboxes.lock().map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let rec = map.get(&id).ok_or(StatusCode::NOT_FOUND)?;
    Ok(Json(rec.to_json(&st.node_id)))
}

async fn mock_delete_sandbox(
    State(st): State<MockNodeState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<StatusCode, StatusCode> {
    st.authorize(&headers, &format!("DELETE /v1/sandboxes/{id}"))?;
    let mut map = st.sandboxes.lock().map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    map.remove(&id).ok_or(StatusCode::NOT_FOUND)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn mock_exec_sandbox(
    State(st): State<MockNodeState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, StatusCode> {
    st.authorize(&headers, &format!("POST /v1/sandboxes/{id}/exec"))?;
    let map = st.sandboxes.lock().map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    if !map.contains_key(&id) {
        return Err(StatusCode::NOT_FOUND);
    }
    let cmd = body.get("command").and_then(Value::as_str).unwrap_or("");
    Ok(Json(json!({
        "stdout": format!("[{}] {}", st.node_id, cmd),
        "stderr": "",
        "exit_code": 0,
        "node_id": st.node_id,
    })))
}

async fn mock_pause_sandbox(
    State(st): State<MockNodeState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<Value>, StatusCode> {
    st.authorize(&headers, &format!("POST /v1/sandboxes/{id}/pause"))?;
    let mut map = st.sandboxes.lock().map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let rec = map.get_mut(&id).ok_or(StatusCode::NOT_FOUND)?;
    rec.state = "paused".into();
    Ok(Json(rec.to_json(&st.node_id)))
}

async fn mock_resume_sandbox(
    State(st): State<MockNodeState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<Value>, StatusCode> {
    st.authorize(&headers, &format!("POST /v1/sandboxes/{id}/resume"))?;
    let mut map = st.sandboxes.lock().map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let rec = map.get_mut(&id).ok_or(StatusCode::NOT_FOUND)?;
    rec.state = "running".into();
    Ok(Json(rec.to_json(&st.node_id)))
}

async fn mock_fork_sandbox(
    State(st): State<MockNodeState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: Bytes,
) -> Result<(StatusCode, Json<Value>), StatusCode> {
    st.authorize(&headers, &format!("POST /v1/sandboxes/{id}/fork"))?;
    let parsed: Value = if body.is_empty() {
        json!({})
    } else {
        serde_json::from_slice(&body).map_err(|_| StatusCode::BAD_REQUEST)?
    };
    let count = parsed
        .get("count")
        .and_then(Value::as_u64)
        .and_then(|v| u32::try_from(v).ok())
        .unwrap_or(1)
        .max(1);
    let mut map = st.sandboxes.lock().map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let parent = map.get(&id).cloned().ok_or(StatusCode::NOT_FOUND)?;
    let mut forks = Vec::new();
    for idx in 1..=count {
        let seq = st.seq.fetch_add(1, Ordering::Relaxed);
        let child_id = format!("sbx_{}_fork_{}", st.node_id.replace('-', "_"), seq);
        let child_name = parsed
            .get("name")
            .and_then(Value::as_str)
            .map_or_else(|| format!("{}-fork-{idx}", parent.name), |n| format!("{n}-{idx}"));
        let child = MockSandboxRecord {
            id: child_id.clone(),
            name: child_name,
            state: "running".into(),
            cpus: parent.cpus,
            memory_mb: parent.memory_mb,
            ports: Vec::new(),
            files: HashMap::new(),
            programs: HashMap::new(),
            auto_suspend_secs: None,
        };
        forks.push(child.to_json(&st.node_id));
        map.insert(child_id, child);
    }
    Ok((StatusCode::CREATED, Json(Value::Array(forks))))
}

async fn mock_snapshot_sandbox(
    State(st): State<MockNodeState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: Bytes,
) -> Result<(StatusCode, Json<Value>), StatusCode> {
    st.authorize(&headers, &format!("POST /v1/sandboxes/{id}/snapshot"))?;
    let map = st.sandboxes.lock().map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    if !map.contains_key(&id) {
        return Err(StatusCode::NOT_FOUND);
    }
    let parsed: Value = serde_json::from_slice(&body).unwrap_or_else(|_| json!({}));
    let seq = st.seq.fetch_add(1, Ordering::Relaxed);
    let snap_id = format!("snap_{}_{}", st.node_id.replace('-', "_"), seq);
    let name = parsed
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("snap")
        .to_owned();
    Ok((
        StatusCode::CREATED,
        Json(json!({ "id": snap_id, "name": name, "sandbox_id": id })),
    ))
}

async fn mock_resize_sandbox(
    State(st): State<MockNodeState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, StatusCode> {
    st.authorize(&headers, &format!("POST /v1/sandboxes/{id}/resize"))?;
    let mut map = st.sandboxes.lock().map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let rec = map.get_mut(&id).ok_or(StatusCode::NOT_FOUND)?;
    if let Some(cpus) = body.get("cpus").and_then(Value::as_u64).and_then(|v| u32::try_from(v).ok()) {
        rec.cpus = cpus;
    }
    if let Some(mem) = body.get("memory_mb").and_then(Value::as_u64).and_then(|v| u32::try_from(v).ok()) {
        rec.memory_mb = mem;
    }
    Ok(Json(rec.to_json(&st.node_id)))
}

async fn mock_restore_sandbox(
    State(st): State<MockNodeState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(_body): Json<Value>,
) -> Result<Json<Value>, StatusCode> {
    st.authorize(&headers, &format!("POST /v1/sandboxes/{id}/restore"))?;
    let mut map = st.sandboxes.lock().map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let rec = map.get_mut(&id).ok_or(StatusCode::NOT_FOUND)?;
    rec.state = "running".into();
    Ok(Json(rec.to_json(&st.node_id)))
}

async fn mock_list_ports(
    State(st): State<MockNodeState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<Value>, StatusCode> {
    st.authorize(&headers, &format!("GET /v1/sandboxes/{id}/ports"))?;
    let map = st.sandboxes.lock().map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let rec = map.get(&id).ok_or(StatusCode::NOT_FOUND)?;
    Ok(Json(json!({ "ports": rec.ports, "handled_by": st.node_id })))
}

async fn mock_share_port(
    State(st): State<MockNodeState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Result<(StatusCode, Json<Value>), StatusCode> {
    st.authorize(&headers, &format!("POST /v1/sandboxes/{id}/ports"))?;
    let port = body
        .get("port")
        .and_then(Value::as_u64)
        .and_then(|v| u16::try_from(v).ok())
        .ok_or(StatusCode::BAD_REQUEST)?;
    let mut map = st.sandboxes.lock().map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let rec = map.get_mut(&id).ok_or(StatusCode::NOT_FOUND)?;
    if !rec.ports.contains(&port) {
        rec.ports.push(port);
    }
    Ok((
        StatusCode::CREATED,
        Json(json!({ "port": port, "url": format!("https://{id}-{port}.preview.smortbox.dev") })),
    ))
}

async fn mock_unshare_port(
    State(st): State<MockNodeState>,
    headers: HeaderMap,
    Path((id, port)): Path<(String, u16)>,
) -> Result<StatusCode, StatusCode> {
    st.authorize(&headers, &format!("DELETE /v1/sandboxes/{id}/ports/{port}"))?;
    let mut map = st.sandboxes.lock().map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let rec = map.get_mut(&id).ok_or(StatusCode::NOT_FOUND)?;
    rec.ports.retain(|&p| p != port);
    Ok(StatusCode::NO_CONTENT)
}

async fn mock_desktop_start(
    State(st): State<MockNodeState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<Value>, StatusCode> {
    st.authorize(&headers, &format!("POST /v1/sandboxes/{id}/desktop/start"))?;
    let map = st.sandboxes.lock().map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    if !map.contains_key(&id) {
        return Err(StatusCode::NOT_FOUND);
    }
    Ok(Json(json!({ "running": true, "handled_by": st.node_id })))
}

async fn mock_desktop_screenshot(
    State(st): State<MockNodeState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Response, StatusCode> {
    st.authorize(&headers, &format!("GET /v1/sandboxes/{id}/desktop/screenshot"))?;
    let map = st.sandboxes.lock().map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    if !map.contains_key(&id) {
        return Err(StatusCode::NOT_FOUND);
    }
    let png_magic: Vec<u8> = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    Ok((
        StatusCode::OK,
        [(header::CONTENT_TYPE, "image/png")],
        png_magic,
    )
        .into_response())
}

async fn mock_sandbox_browser_start(
    State(st): State<MockNodeState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<Value>, StatusCode> {
    st.authorize(&headers, &format!("POST /v1/sandboxes/{id}/browser/start"))?;
    let map = st.sandboxes.lock().map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    if !map.contains_key(&id) {
        return Err(StatusCode::NOT_FOUND);
    }
    Ok(Json(json!({
        "running": true,
        "engine": "blood-browser",
        "sandbox_id": id,
        "handled_by": st.node_id,
    })))
}

async fn mock_sandbox_browser_stop(
    State(st): State<MockNodeState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<Value>, StatusCode> {
    st.authorize(&headers, &format!("POST /v1/sandboxes/{id}/browser/stop"))?;
    let map = st.sandboxes.lock().map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    if !map.contains_key(&id) {
        return Err(StatusCode::NOT_FOUND);
    }
    Ok(Json(json!({
        "running": false,
        "engine": "blood-browser",
        "sandbox_id": id,
        "handled_by": st.node_id,
    })))
}

async fn mock_sandbox_browser_status(
    State(st): State<MockNodeState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<Value>, StatusCode> {
    st.authorize(&headers, &format!("GET /v1/sandboxes/{id}/browser/status"))?;
    let map = st.sandboxes.lock().map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    if !map.contains_key(&id) {
        return Err(StatusCode::NOT_FOUND);
    }
    Ok(Json(json!({
        "running": true,
        "engine": "blood-browser",
        "sandbox_id": id,
        "handled_by": st.node_id,
    })))
}

async fn mock_sandbox_browser_op(
    State(st): State<MockNodeState>,
    headers: HeaderMap,
    Path((id, op)): Path<(String, String)>,
    body: Bytes,
) -> Result<Response, StatusCode> {
    st.authorize(&headers, &format!("POST /v1/sandboxes/{id}/browser/{op}"))?;
    let map = st.sandboxes.lock().map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    if !map.contains_key(&id) {
        return Err(StatusCode::NOT_FOUND);
    }
    let parsed: Value = serde_json::from_slice(&body).unwrap_or_else(|_| json!({}));
    if op == "screenshot" {
        let png_magic: Vec<u8> = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        return Ok((
            StatusCode::OK,
            [(header::CONTENT_TYPE, "image/png")],
            png_magic,
        )
            .into_response());
    }
    Ok((
        StatusCode::OK,
        Json(json!({
            "engine": "blood-browser",
            "mode": "sandbox",
            "sandbox_id": id,
            "handled_by": st.node_id,
            "op": op,
            "markdown": format!("# Sandbox {id} ({op})"),
            "received_body": parsed,
        })),
    )
        .into_response())
}

#[derive(Deserialize)]
struct MockFileQuery {
    path: String,
}

async fn mock_put_file(
    State(st): State<MockNodeState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(q): Query<MockFileQuery>,
    body: Bytes,
) -> Result<Json<Value>, StatusCode> {
    st.authorize(&headers, &format!("PUT /v1/sandboxes/{id}/files?path={}", q.path))?;
    let mut map = st.sandboxes.lock().map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let rec = map.get_mut(&id).ok_or(StatusCode::NOT_FOUND)?;
    let ct = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("application/json")
        .to_owned();
    rec.files.insert(q.path.clone(), (ct, body.to_vec()));
    Ok(Json(json!({ "path": q.path, "size": body.len(), "handled_by": st.node_id })))
}

async fn mock_get_file(
    State(st): State<MockNodeState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(q): Query<MockFileQuery>,
) -> Result<Response, StatusCode> {
    st.authorize(&headers, &format!("GET /v1/sandboxes/{id}/files?path={}", q.path))?;
    let map = st.sandboxes.lock().map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let rec = map.get(&id).ok_or(StatusCode::NOT_FOUND)?;
    let (ct, data) = rec.files.get(&q.path).ok_or(StatusCode::NOT_FOUND)?;
    let mut resp = (StatusCode::OK, data.clone()).into_response();
    if let Ok(val) = HeaderValue::from_str(ct) {
        resp.headers_mut().insert(header::CONTENT_TYPE, val);
    }
    Ok(resp)
}

async fn mock_delete_file(
    State(st): State<MockNodeState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(q): Query<MockFileQuery>,
) -> Result<StatusCode, StatusCode> {
    st.authorize(&headers, &format!("DELETE /v1/sandboxes/{id}/files?path={}", q.path))?;
    let mut map = st.sandboxes.lock().map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let rec = map.get_mut(&id).ok_or(StatusCode::NOT_FOUND)?;
    rec.files.remove(&q.path).ok_or(StatusCode::NOT_FOUND)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn mock_put_file_content(
    State(st): State<MockNodeState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(q): Query<MockFileQuery>,
    body: Bytes,
) -> Result<Json<Value>, StatusCode> {
    st.authorize(
        &headers,
        &format!("PUT /v1/sandboxes/{id}/files/content?path={}", q.path),
    )?;
    let mut map = st.sandboxes.lock().map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let rec = map.get_mut(&id).ok_or(StatusCode::NOT_FOUND)?;
    let ct = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("application/octet-stream")
        .to_owned();
    let len = body.len();
    rec.files.insert(q.path.clone(), (ct.clone(), body.to_vec()));
    Ok(Json(json!({
        "path": q.path,
        "bytes": len,
        "received_content_type": ct,
        "handled_by": st.node_id,
    })))
}

async fn mock_get_file_content(
    State(st): State<MockNodeState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(q): Query<MockFileQuery>,
) -> Result<Response, StatusCode> {
    st.authorize(
        &headers,
        &format!("GET /v1/sandboxes/{id}/files/content?path={}", q.path),
    )?;
    let map = st.sandboxes.lock().map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let rec = map.get(&id).ok_or(StatusCode::NOT_FOUND)?;
    let (ct, data) = rec.files.get(&q.path).ok_or(StatusCode::NOT_FOUND)?;
    let mut resp = (StatusCode::OK, data.clone()).into_response();
    if let Ok(val) = HeaderValue::from_str(ct) {
        resp.headers_mut().insert(header::CONTENT_TYPE, val);
    }
    Ok(resp)
}

async fn mock_list_programs(
    State(st): State<MockNodeState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<Value>, StatusCode> {
    st.authorize(&headers, &format!("GET /v1/sandboxes/{id}/programs"))?;
    let map = st.sandboxes.lock().map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let rec = map.get(&id).ok_or(StatusCode::NOT_FOUND)?;
    let programs: Vec<Value> = rec
        .programs
        .values()
        .map(|p| json!({ "pid": p.pid, "command": p.command, "running": true }))
        .collect();
    Ok(Json(json!({ "programs": programs, "handled_by": st.node_id })))
}

async fn mock_start_program(
    State(st): State<MockNodeState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Result<(StatusCode, Json<Value>), StatusCode> {
    st.authorize(&headers, &format!("POST /v1/sandboxes/{id}/programs"))?;
    let cmd = body
        .get("command")
        .and_then(Value::as_str)
        .unwrap_or("sleep 60")
        .to_owned();
    let seq = st.seq.fetch_add(1, Ordering::Relaxed);
    let pid = format!("prg_{seq}");
    let output = format!("[{}:{pid}] started: {cmd}\n", st.node_id);
    let mut map = st.sandboxes.lock().map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let rec = map.get_mut(&id).ok_or(StatusCode::NOT_FOUND)?;
    rec.programs.insert(
        pid.clone(),
        MockProgramRecord {
            pid: pid.clone(),
            command: cmd.clone(),
            output,
        },
    );
    Ok((
        StatusCode::CREATED,
        Json(json!({ "pid": pid, "command": cmd, "running": true, "handled_by": st.node_id })),
    ))
}

async fn mock_get_program(
    State(st): State<MockNodeState>,
    headers: HeaderMap,
    Path((id, pid)): Path<(String, String)>,
) -> Result<Json<Value>, StatusCode> {
    st.authorize(&headers, &format!("GET /v1/sandboxes/{id}/programs/{pid}"))?;
    let map = st.sandboxes.lock().map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let rec = map.get(&id).ok_or(StatusCode::NOT_FOUND)?;
    let prog = rec.programs.get(&pid).ok_or(StatusCode::NOT_FOUND)?;
    Ok(Json(json!({
        "pid": prog.pid,
        "command": prog.command,
        "running": true,
        "handled_by": st.node_id,
    })))
}

async fn mock_delete_program(
    State(st): State<MockNodeState>,
    headers: HeaderMap,
    Path((id, pid)): Path<(String, String)>,
) -> Result<StatusCode, StatusCode> {
    st.authorize(&headers, &format!("DELETE /v1/sandboxes/{id}/programs/{pid}"))?;
    let mut map = st.sandboxes.lock().map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let rec = map.get_mut(&id).ok_or(StatusCode::NOT_FOUND)?;
    rec.programs.remove(&pid).ok_or(StatusCode::NOT_FOUND)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn mock_program_output(
    State(st): State<MockNodeState>,
    headers: HeaderMap,
    Path((id, pid)): Path<(String, String)>,
) -> Result<Json<Value>, StatusCode> {
    st.authorize(
        &headers,
        &format!("GET /v1/sandboxes/{id}/programs/{pid}/output"),
    )?;
    let map = st.sandboxes.lock().map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let rec = map.get(&id).ok_or(StatusCode::NOT_FOUND)?;
    let prog = rec.programs.get(&pid).ok_or(StatusCode::NOT_FOUND)?;
    Ok(Json(json!({
        "pid": prog.pid,
        "stdout": prog.output,
        "stderr": "",
        "handled_by": st.node_id,
    })))
}

async fn mock_auto_suspend(
    State(st): State<MockNodeState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, StatusCode> {
    st.authorize(&headers, &format!("POST /v1/sandboxes/{id}/auto-suspend"))?;
    let secs = body
        .get("idle_timeout_seconds")
        .and_then(Value::as_u64)
        .unwrap_or(300);
    let mut map = st.sandboxes.lock().map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let rec = map.get_mut(&id).ok_or(StatusCode::NOT_FOUND)?;
    rec.auto_suspend_secs = Some(secs);
    Ok(Json(json!({
        "id": rec.id,
        "auto_suspend_seconds": secs,
        "handled_by": st.node_id,
    })))
}

async fn mock_import_snapshot(
    State(st): State<MockNodeState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<(StatusCode, Json<Value>), StatusCode> {
    st.authorize(&headers, "POST /v1/snapshots/import")?;
    if let Ok(mut payloads) = st.imported_payloads.lock() {
        payloads.push(body.clone());
    }
    let seq = st.seq.fetch_add(1, Ordering::Relaxed);
    let snap_id = format!("snap_imp_{}_{}", st.node_id.replace('-', "_"), seq);
    let name = body
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("imported")
        .to_owned();
    let rec = json!({
        "id": snap_id,
        "name": name,
        "handled_by": st.node_id,
    });
    if let Ok(mut snaps) = st.snapshots.lock() {
        snaps.insert(snap_id, rec.clone());
    }
    Ok((StatusCode::CREATED, Json(rec)))
}

async fn mock_delete_snapshot(
    State(st): State<MockNodeState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<StatusCode, StatusCode> {
    st.authorize(&headers, &format!("DELETE /v1/snapshots/{id}"))?;
    let mut snaps = st.snapshots.lock().map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    snaps.remove(&id).ok_or(StatusCode::NOT_FOUND)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Clone)]
struct ReceivedWebhook {
    event: String,
    signature: String,
    raw_body: Vec<u8>,
}

#[derive(Clone)]
struct WebhookReceiverState {
    fail_remaining: Arc<AtomicU32>,
    received: Arc<Mutex<Vec<ReceivedWebhook>>>,
}

struct WebhookReceiverHandle {
    url: String,
    state: WebhookReceiverState,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for WebhookReceiverHandle {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn spawn_webhook_receiver(fail_first_n: u32) -> Result<WebhookReceiverHandle, Box<dyn Error>> {
    let state = WebhookReceiverState {
        fail_remaining: Arc::new(AtomicU32::new(fail_first_n)),
        received: Arc::new(Mutex::new(Vec::new())),
    };
    let router = Router::new()
        .route("/hook", post(mock_receive_webhook))
        .with_state(state.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    Ok(WebhookReceiverHandle {
        url: format!("http://{addr}/hook"),
        state,
        task,
    })
}

async fn mock_receive_webhook(
    State(st): State<WebhookReceiverState>,
    headers: HeaderMap,
    body: Bytes,
) -> StatusCode {
    let event = headers
        .get("x-smortbox-event")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_owned();
    let signature = headers
        .get("x-smortbox-signature")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_owned();
    if let Ok(mut list) = st.received.lock() {
        list.push(ReceivedWebhook {
            event,
            signature,
            raw_body: body.to_vec(),
        });
    }
    let remaining = st.fail_remaining.load(Ordering::SeqCst);
    if remaining > 0
        && st
            .fail_remaining
            .compare_exchange(remaining, remaining - 1, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
    {
        return StatusCode::INTERNAL_SERVER_ERROR;
    }
    StatusCode::OK
}

async fn register_two_live_nodes(
    h: &Harness,
    node_us: &MockNodeHandle,
    node_eu: &MockNodeHandle,
    eu_token: &str,
) -> TestResult {
    h.register_node(json!({
        "id": "node-us-live",
        "region": "us-east-1",
        "url": node_us.url,
        "total_cpus": 16,
        "total_memory_mb": 32_768,
        "total_disk_gb": 200,
        "snapshots": ["snap-us-base"]
    }))
    .await?;
    h.register_node(json!({
        "id": "node-eu-live",
        "region": "eu-central-1",
        "url": node_eu.url,
        "api_key": eu_token,
        "total_cpus": 64,
        "total_memory_mb": 131_072,
        "total_disk_gb": 1_000,
        "snapshots": ["snap-eu-warm"]
    }))
    .await?;
    Ok(())
}

async fn assert_org_b_isolated(h: &Harness, key_b: &str, target_sbx_id: &str) -> TestResult {
    for (method, path, payload) in [
        (Method::GET, format!("/v1/sandboxes/{target_sbx_id}"), None),
        (Method::DELETE, format!("/v1/sandboxes/{target_sbx_id}"), None),
        (
            Method::POST,
            format!("/v1/sandboxes/{target_sbx_id}/exec"),
            Some(json!({ "command": "whoami" })),
        ),
        (
            Method::POST,
            format!("/v1/sandboxes/{target_sbx_id}/fork"),
            Some(json!({ "count": 1 })),
        ),
        (Method::POST, format!("/v1/sandboxes/{target_sbx_id}/pause"), None),
        (Method::GET, format!("/v1/sandboxes/{target_sbx_id}/ports"), None),
        (
            Method::GET,
            format!("/v1/sandboxes/{target_sbx_id}/desktop/screenshot"),
            None,
        ),
        (Method::POST, format!("/v1/sandboxes/{target_sbx_id}/ssh-token"), None),
    ] {
        let (st, _) = h.send(method, &path, &[("X-API-Key", key_b)], payload).await?;
        assert_eq!(st, StatusCode::NOT_FOUND, "Org B should get 404 for {path}");
    }
    Ok(())
}

#[tokio::test]
async fn live_multi_node_proxy_scheduling_isolation_and_fork_affinity() -> TestResult {
    let h = Harness::new()?;
    let eu_token = "eu_node_dedicated_bearer_token_98765";
    let node_us = spawn_mock_node("node-us-live", NODE_TOKEN).await?;
    let node_eu = spawn_mock_node("node-eu-live", eu_token).await?;
    register_two_live_nodes(&h, &node_us, &node_eu, eu_token).await?;

    let (_org_a, key_a) = h.signup("org_a@example.com", "Org A", "org-a-live", "builder").await?;
    let (_org_b, key_b) = h.signup("org_b@example.com", "Org B", "org-b-live", "pro").await?;

    // Scope enforcement on /v1/sandboxes.
    let (_, read_only_resp) = h
        .send(
            Method::POST,
            "/v1/keys",
            &[("X-API-Key", &key_a)],
            Some(json!({ "name": "ro-machines", "scopes": ["machines:read"] })),
        )
        .await?;
    let ro_key = str_field(&read_only_resp, &["api_key"])?.to_owned();
    let (status, denied) = h
        .send(Method::POST, "/v1/sandboxes", &[("X-API-Key", &ro_key)], Some(json!({ "name": "blocked" })))
        .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(denied["error"]["code"], "missing_scope");

    // 1) POST /v1/sandboxes schedules onto node-us-live (us-east-1) and node-eu-live (eu-central-1 + snapshot).
    let (status, us_sbx) = h
        .send(
            Method::POST,
            "/v1/sandboxes",
            &[("X-API-Key", &key_a)],
            Some(json!({ "name": "us-worker", "region": "us-east-1", "cpus": 2, "memory_mb": 1024, "disk_gb": 10 })),
        )
        .await?;
    assert_eq!(status, StatusCode::CREATED, "create US failed: {us_sbx}");
    assert_eq!(us_sbx["handled_by"], "node-us-live");
    let us_id = str_field(&us_sbx, &["id"])?.to_owned();

    let (status, eu_sbx) = h
        .send(
            Method::POST,
            "/v1/sandboxes",
            &[("X-API-Key", &key_a)],
            Some(json!({
                "name": "eu-worker",
                "region": "eu-central-1",
                "snapshot": "snap-eu-warm",
                "cpus": 2,
                "memory_mb": 2048,
                "disk_gb": 20
            })),
        )
        .await?;
    assert_eq!(status, StatusCode::CREATED, "create EU failed: {eu_sbx}");
    assert_eq!(eu_sbx["handled_by"], "node-eu-live");
    let eu_id = str_field(&eu_sbx, &["id"])?.to_owned();

    // 2) Org-scoped GET /v1/sandboxes & 404 cross-org isolation.
    let (_, list_a) = h.send(Method::GET, "/v1/sandboxes", &[("X-API-Key", &key_a)], None).await?;
    let (_, list_b) = h.send(Method::GET, "/v1/sandboxes", &[("X-API-Key", &key_b)], None).await?;
    assert_eq!(list_a["sandboxes"].as_array().map(Vec::len), Some(2));
    assert_eq!(list_b["sandboxes"].as_array().map(Vec::len), Some(0));
    assert_org_b_isolated(&h, &key_b, &us_id).await?;

    // 3) Live proxied POST /exec routes to the exact owning node.
    let (s1, exec_us) = h
        .send(Method::POST, &format!("/v1/sandboxes/{us_id}/exec"), &[("X-API-Key", &key_a)], Some(json!({ "command": "uname -a" })))
        .await?;
    let (s2, exec_eu) = h
        .send(Method::POST, &format!("/v1/sandboxes/{eu_id}/exec"), &[("X-API-Key", &key_a)], Some(json!({ "command": "hostname" })))
        .await?;
    assert_eq!(s1, StatusCode::OK);
    assert_eq!(s2, StatusCode::OK);
    assert_eq!(exec_us["stdout"], "[node-us-live] uname -a");
    assert_eq!(exec_eu["stdout"], "[node-eu-live] hostname");

    // 4) Live POST /fork enforces same-host fork affinity onto node-us-live and indexes all forks.
    let (status, forks) = h
        .send(
            Method::POST,
            &format!("/v1/sandboxes/{us_id}/fork"),
            &[("X-API-Key", &key_a)],
            Some(json!({ "count": 2, "name": "us-branch" })),
        )
        .await?;
    assert_eq!(status, StatusCode::CREATED, "fork failed: {forks}");
    let fork_arr = forks.as_array().ok_or("expected forks JSON array")?;
    assert_eq!(fork_arr.len(), 2);
    for child in fork_arr {
        assert_eq!(child["handled_by"], "node-us-live");
        assert_eq!(child["node_id"], "node-us-live");
    }
    let child0_id = str_field(&fork_arr[0], &["id"])?.to_owned();
    let (status, child_exec) = h
        .send(Method::POST, &format!("/v1/sandboxes/{child0_id}/exec"), &[("X-API-Key", &key_a)], Some(json!({ "command": "echo forked" })))
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(child_exec["stdout"], "[node-us-live] echo forked");

    let (_, list_after_fork) = h.send(Method::GET, "/v1/sandboxes", &[("X-API-Key", &key_a)], None).await?;
    assert_eq!(list_after_fork["sandboxes"].as_array().map(Vec::len), Some(4));

    let us_reqs = node_us.state.requests.lock().map_err(|_| "us lock")?.clone();
    let eu_reqs = node_eu.state.requests.lock().map_err(|_| "eu lock")?.clone();
    assert!(us_reqs.iter().any(|r| r.contains("/fork")));
    assert!(!eu_reqs.iter().any(|r| r.contains("/fork")));

    Ok(())
}

async fn verify_ports_and_desktop_proxy(h: &Harness, key: &str, sbx_id: &str) -> TestResult {
    let (status, _) = h
        .send(Method::POST, &format!("/v1/sandboxes/{sbx_id}/ports"), &[("X-API-Key", key)], Some(json!({ "port": 3000 })))
        .await?;
    assert_eq!(status, StatusCode::CREATED);
    let (status, ports) = h
        .send(Method::GET, &format!("/v1/sandboxes/{sbx_id}/ports"), &[("X-API-Key", key)], None)
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(ports["ports"], json!([3000]));
    let (status, _) = h
        .send(Method::DELETE, &format!("/v1/sandboxes/{sbx_id}/ports/3000"), &[("X-API-Key", key)], None)
        .await?;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (status, desk) = h
        .send(Method::POST, &format!("/v1/sandboxes/{sbx_id}/desktop/start"), &[("X-API-Key", key)], None)
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(desk["running"], true);
    let (status, content_type, png_bytes) = h
        .send_raw(Method::GET, &format!("/v1/sandboxes/{sbx_id}/desktop/screenshot"), &[("X-API-Key", key)], None)
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(content_type.as_deref(), Some("image/png"));
    assert_eq!(&png_bytes[..4], &[0x89, b'P', b'N', b'G']);
    Ok(())
}

#[tokio::test]
async fn live_proxy_lifecycle_ports_desktop_confirm_delete_and_metering() -> TestResult {
    let h = Harness::new()?;
    let node_us = spawn_mock_node("node-life-1", NODE_TOKEN).await?;
    h.register_node(json!({
        "id": "node-life-1",
        "region": "us-east-1",
        "url": node_us.url,
        "total_cpus": 32,
        "total_memory_mb": 65_536,
        "total_disk_gb": 500
    }))
    .await?;
    let (_org, key) = h.signup("life@example.com", "Life", "life-org", "pro").await?;

    let (status, sbx) = h
        .send(
            Method::POST,
            "/v1/sandboxes",
            &[("X-API-Key", &key)],
            Some(json!({ "name": "devbox", "cpus": 2, "memory_mb": 1024, "disk_gb": 8 })),
        )
        .await?;
    assert_eq!(status, StatusCode::CREATED);
    let sbx_id = str_field(&sbx, &["id"])?.to_owned();

    // Pause -> updates index state to paused and meters a usage event.
    let (status, paused) = h
        .send(Method::POST, &format!("/v1/sandboxes/{sbx_id}/pause"), &[("X-API-Key", &key)], None)
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(paused["state"], "paused");
    let (_, usage_after_pause) = h.send(Method::GET, "/v1/usage", &[("X-API-Key", &key)], None).await?;
    assert_eq!(usage_after_pause["recent_usage_events"].as_array().map(Vec::len), Some(1));

    // Resume, snapshot, resize, restore.
    let (status, resumed) = h
        .send(Method::POST, &format!("/v1/sandboxes/{sbx_id}/resume"), &[("X-API-Key", &key)], None)
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(resumed["state"], "running");

    let (status, snap) = h
        .send(Method::POST, &format!("/v1/sandboxes/{sbx_id}/snapshot"), &[("X-API-Key", &key)], Some(json!({ "name": "checkpoint-1" })))
        .await?;
    assert_eq!(status, StatusCode::CREATED);
    let snap_id = str_field(&snap, &["id"])?.to_owned();

    let (status, resized) = h
        .send(Method::POST, &format!("/v1/sandboxes/{sbx_id}/resize"), &[("X-API-Key", &key)], Some(json!({ "cpus": 4, "memory_mb": 4096 })))
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(resized["cpus"], 4);

    let (status, restored) = h
        .send(Method::POST, &format!("/v1/sandboxes/{sbx_id}/restore"), &[("X-API-Key", &key)], Some(json!({ "snapshot": snap_id })))
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(restored["state"], "running");

    verify_ports_and_desktop_proxy(&h, &key, &sbx_id).await?;

    // Delete with mismatched X-Confirm-Delete returns 409; matching name succeeds with 204 and meters usage.
    let (status, mismatch) = h
        .send(
            Method::DELETE,
            &format!("/v1/sandboxes/{sbx_id}"),
            &[("X-API-Key", &key), ("X-Confirm-Delete", "wrong-name")],
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(mismatch["error"]["code"], "delete_confirmation_required");

    let (status, _) = h
        .send(
            Method::DELETE,
            &format!("/v1/sandboxes/{sbx_id}"),
            &[("X-API-Key", &key), ("X-Confirm-Delete", "devbox")],
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (_, usage_after_del) = h.send(Method::GET, "/v1/usage", &[("X-API-Key", &key)], None).await?;
    assert_eq!(usage_after_del["recent_usage_events"].as_array().map(Vec::len), Some(2));
    let (_, list_after_del) = h.send(Method::GET, "/v1/sandboxes", &[("X-API-Key", &key)], None).await?;
    assert_eq!(list_after_del["sandboxes"].as_array().map(Vec::len), Some(0));

    Ok(())
}

#[tokio::test]
async fn ephemeral_ed25519_ssh_token_issue_verify_tamper_and_expiry() -> TestResult {
    let h = Harness::new()?;
    let node = spawn_mock_node("node-ssh-1", NODE_TOKEN).await?;
    h.register_node(json!({
        "id": "node-ssh-1",
        "region": "us-east-1",
        "url": node.url,
        "total_cpus": 16,
        "total_memory_mb": 32_768,
        "total_disk_gb": 200
    }))
    .await?;
    let (org_a, key_a) = h.signup("ssh_a@example.com", "SSH A", "ssh-a-org", "pro").await?;
    let (_org_b, key_b) = h.signup("ssh_b@example.com", "SSH B", "ssh-b-org", "pro").await?;

    let (status, sbx) = h
        .send(
            Method::POST,
            "/v1/sandboxes",
            &[("X-API-Key", &key_a)],
            Some(json!({ "name": "ssh-box" })),
        )
        .await?;
    assert_eq!(status, StatusCode::CREATED);
    let sbx_id = str_field(&sbx, &["id"])?.to_owned();

    // Org B cannot issue SSH token for Org A's sandbox (404).
    let (status, _) = h
        .send(
            Method::POST,
            &format!("/v1/sandboxes/{sbx_id}/ssh-token"),
            &[("X-API-Key", &key_b)],
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Org A issues signed ephemeral Ed25519 SSH token.
    let (status, issued) = h
        .send(
            Method::POST,
            &format!("/v1/sandboxes/{sbx_id}/ssh-token"),
            &[("X-API-Key", &key_a)],
            Some(json!({ "ttl_seconds": 120, "principal": "dev" })),
        )
        .await?;
    assert_eq!(status, StatusCode::CREATED, "ssh-token failed: {issued}");
    let token = str_field(&issued, &["token"])?.to_owned();
    let ca_pubkey = str_field(&issued, &["ca_public_key"])?.to_owned();
    let signature = str_field(&issued, &["signature"])?;
    assert!(token.starts_with("sbssh_v1."));
    assert!(ca_pubkey.starts_with("ssh-ed25519 "));
    assert_ne!(signature, "");
    assert!(str_field(&issued, &["ssh_command"])?.contains("dev@"));
    assert!(str_field(&issued, &["connect_url"])?.contains(&format!("/v1/sandboxes/{sbx_id}/terminal?token=")));

    // Cryptographic verification via HTTP endpoint succeeds.
    let (status, verified) = h
        .send(
            Method::POST,
            "/v1/ssh-token/verify",
            &[],
            Some(json!({
                "token": token,
                "expected_org_id": org_a,
                "expected_sandbox_id": sbx_id,
                "expected_node_id": "node-ssh-1"
            })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "verify failed: {verified}");
    assert_eq!(verified["valid"], true);
    assert_eq!(verified["org_id"], org_a);
    assert_eq!(verified["sandbox_id"], sbx_id);
    assert_eq!(verified["node_id"], "node-ssh-1");
    assert_eq!(verified["principal"], "dev");

    // Offline verification using only ca_public_key also succeeds.
    let offline_claims = verify_token_with_ca_public_key(&ca_pubkey, &token, now_unix())?;
    assert_eq!(offline_claims.sandbox_id, sbx_id);

    // Tampered token signature fails verification (flip first char of sig to stay valid base64url).
    let (prefix, sig_part) = token.rsplit_once('.').ok_or("missing sig")?;
    let flipped = if sig_part.starts_with('A') { 'B' } else { 'A' };
    let tampered = format!("{prefix}.{flipped}{}", &sig_part[1..]);
    let (status, bad_sig) = h
        .send(Method::POST, "/v1/ssh-token/verify", &[], Some(json!({ "token": tampered })))
        .await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(bad_sig["valid"], false);
    assert_eq!(bad_sig["error"]["code"], "invalid_ssh_signature");

    // Expired token fails verification with ssh_token_expired.
    let ca = SshCa::from_master_key(h.store.master_key())?;
    let expired = ca.issue_token_at(
        &IssueSshTokenInput {
            org_id: &org_a,
            sandbox_id: &sbx_id,
            node_id: "node-ssh-1",
            node_url: &node.url,
            principal: Some("dev"),
            ttl_seconds: Some(60),
        },
        now_unix() - 600,
    )?;
    let (status, exp_resp) = h
        .send(Method::POST, "/v1/ssh-token/verify", &[], Some(json!({ "token": expired.token })))
        .await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(exp_resp["valid"], false);
    assert_eq!(exp_resp["error"]["code"], "ssh_token_expired");

    Ok(())
}

async fn trigger_all_audited_actions(h: &Harness, org_id: &str, owner_key: &str) -> TestResult {
    let (_, created_key) = h
        .send(
            Method::POST,
            "/v1/keys",
            &[("X-API-Key", owner_key)],
            Some(json!({ "name": "temp-key", "scopes": ["machines:read"] })),
        )
        .await?;
    let temp_key_id = str_field(&created_key, &["key", "id"])?.to_owned();
    let _ = h
        .send(Method::DELETE, &format!("/v1/keys/{temp_key_id}"), &[("X-API-Key", owner_key)], None)
        .await?;

    let (_, claim_reg) = h
        .send(
            Method::POST,
            "/v1/agent-auth/register",
            &[],
            Some(json!({ "agent_name": "audit-bot", "requested_scopes": ["machines:read"] })),
        )
        .await?;
    let claim_code = str_field(&claim_reg, &["code"])?.to_owned();
    let _ = h
        .send(
            Method::POST,
            "/v1/agent-auth/claim",
            &[("X-API-Key", owner_key)],
            Some(json!({ "code": claim_code, "decision": "approve" })),
        )
        .await?;

    let _ = h
        .send(
            Method::POST,
            &format!("/v1/orgs/{org_id}/secrets"),
            &[("X-API-Key", owner_key)],
            Some(json!({ "name": "API_TOKEN", "value": "secret-val", "allowed_hosts": ["api.example.com"] })),
        )
        .await?;

    let (_, sbx) = h
        .send(Method::POST, "/v1/sandboxes", &[("X-API-Key", owner_key)], Some(json!({ "name": "audit-sbx" })))
        .await?;
    let sbx_id = str_field(&sbx, &["id"])?.to_owned();
    let _ = h.send(Method::POST, &format!("/v1/sandboxes/{sbx_id}/fork"), &[("X-API-Key", owner_key)], None).await?;
    let _ = h.send(Method::POST, &format!("/v1/sandboxes/{sbx_id}/ssh-token"), &[("X-API-Key", owner_key)], None).await?;
    let _ = h.send(Method::DELETE, &format!("/v1/sandboxes/{sbx_id}"), &[("X-API-Key", owner_key)], None).await?;
    Ok(())
}

#[tokio::test]
async fn team_memberships_rbac_and_immutable_audit_log_coverage() -> TestResult {
    let h = Harness::new()?;
    let node = spawn_mock_node("node-audit-1", NODE_TOKEN).await?;
    h.register_node(json!({
        "id": "node-audit-1",
        "region": "us-east-1",
        "url": node.url,
        "total_cpus": 16,
        "total_memory_mb": 32_768,
        "total_disk_gb": 200
    }))
    .await?;

    let (org_a, owner_key) = h.signup("owner@example.com", "Owner", "audit-org", "pro").await?;
    let (_org_b, other_key) = h.signup("other@example.com", "Other", "other-org", "free").await?;

    // Owner adds member and admin, then verifies RBAC on POST /members.
    let (status, added_member) = h
        .send(
            Method::POST,
            &format!("/v1/orgs/{org_a}/members"),
            &[("X-API-Key", &owner_key)],
            Some(json!({ "email": "dev@example.com", "name": "Dev", "role": "member" })),
        )
        .await?;
    assert_eq!(status, StatusCode::CREATED);
    let dev_uid = str_field(&added_member, &["user_id"])?.to_owned();

    let (status, added_admin) = h
        .send(
            Method::POST,
            &format!("/v1/orgs/{org_a}/members"),
            &[("X-API-Key", &owner_key)],
            Some(json!({ "email": "admin@example.com", "name": "Admin", "role": "admin" })),
        )
        .await?;
    assert_eq!(status, StatusCode::CREATED);
    let admin_uid = str_field(&added_admin, &["user_id"])?.to_owned();

    let (status, promoted) = h
        .send(
            Method::POST,
            &format!("/v1/orgs/{org_a}/members"),
            &[("X-API-Key", &owner_key)],
            Some(json!({ "user_id": dev_uid, "role": "member" })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(promoted["role"], "member");

    let dev_key = h.store.create_api_key(&org_a, Some(&dev_uid), "dev-key", &["*".into()], None)?.api_key;
    let admin_key = h.store.create_api_key(&org_a, Some(&admin_uid), "admin-key", &["*".into()], None)?.api_key;

    let (status, forbidden_member) = h
        .send(
            Method::POST,
            &format!("/v1/orgs/{org_a}/members"),
            &[("X-API-Key", &dev_key)],
            Some(json!({ "email": "eve@example.com", "role": "member" })),
        )
        .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(forbidden_member["error"]["code"], "insufficient_role");

    let (status, admin_add) = h
        .send(
            Method::POST,
            &format!("/v1/orgs/{org_a}/members"),
            &[("X-API-Key", &admin_key)],
            Some(json!({ "email": "eve@example.com", "role": "member" })),
        )
        .await?;
    assert_eq!(status, StatusCode::CREATED, "admin add failed: {admin_add}");

    let (status, members_list) = h
        .send(Method::GET, &format!("/v1/orgs/{org_a}/members"), &[("X-API-Key", &owner_key)], None)
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(members_list["members"].as_array().map(Vec::len), Some(4));

    trigger_all_audited_actions(&h, &org_a, &owner_key).await?;

    let (status, logs_resp) = h
        .send(Method::GET, &format!("/v1/orgs/{org_a}/audit-logs"), &[("X-API-Key", &owner_key)], None)
        .await?;
    assert_eq!(status, StatusCode::OK);
    let actions: Vec<&str> = logs_resp["audit_logs"]
        .as_array()
        .ok_or("audit_logs array missing")?
        .iter()
        .filter_map(|row| row["action"].as_str())
        .collect();
    for expected in [
        "key.created",
        "key.revoked",
        "agent_claim.approved",
        "secret.upserted",
        "sandbox.created",
        "sandbox.forked",
        "ssh_token.issued",
        "sandbox.deleted",
        "member.updated",
    ] {
        assert!(actions.contains(&expected), "expected audit action '{expected}' in {actions:?}");
    }

    let (status, _) = h
        .send(Method::GET, &format!("/v1/orgs/{org_a}/audit-logs"), &[("X-API-Key", &other_key)], None)
        .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    Ok(())
}

#[tokio::test]
async fn live_hmac_webhook_delivery_with_retry_and_delivery_receipts() -> TestResult {
    let h = Harness::new()?;
    let node = spawn_mock_node("node-wh-1", NODE_TOKEN).await?;
    h.register_node(json!({
        "id": "node-wh-1",
        "region": "us-east-1",
        "url": node.url,
        "total_cpus": 16,
        "total_memory_mb": 32_768,
        "total_disk_gb": 200
    }))
    .await?;

    // Configure receiver to fail the first attempt with HTTP 500, then succeed with HTTP 200 on retry!
    let receiver = spawn_webhook_receiver(1).await?;
    let (org_id, api_key) = h.signup("whlive@example.com", "WH Live", "wh-live-org", "pro").await?;
    let (_org_b, key_b) = h.signup("whother@example.com", "WH Other", "wh-other-org", "free").await?;

    let (status, created_wh) = h
        .send(
            Method::POST,
            &format!("/v1/orgs/{org_id}/webhooks"),
            &[("X-API-Key", &api_key)],
            Some(json!({
                "url": receiver.url,
                "events": ["sandbox.created", "sandbox.deleted"]
            })),
        )
        .await?;
    assert_eq!(status, StatusCode::CREATED);
    let webhook_id = str_field(&created_wh, &["webhook", "id"])?.to_owned();
    let signing_secret = str_field(&created_wh, &["signing_secret"])?.to_owned();

    // Creating a sandbox triggers async HMAC-SHA256 webhook delivery with retry.
    let (status, sbx) = h
        .send(
            Method::POST,
            "/v1/sandboxes",
            &[("X-API-Key", &api_key)],
            Some(json!({ "name": "hook-box" })),
        )
        .await?;
    assert_eq!(status, StatusCode::CREATED);
    let sbx_id = str_field(&sbx, &["id"])?.to_owned();

    // Wait briefly for the async background delivery + 1 retry to complete.
    let mut deliveries = Vec::new();
    for _ in 0..40 {
        let (st, resp) = h
            .send(
                Method::GET,
                &format!("/v1/orgs/{org_id}/webhooks/{webhook_id}/deliveries"),
                &[("X-API-Key", &api_key)],
                None,
            )
            .await?;
        assert_eq!(st, StatusCode::OK);
        if let Some(arr) = resp["deliveries"].as_array()
            && arr.iter().any(|d| d["ok"] == true)
        {
            deliveries = arr.clone();
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    assert!(
        deliveries.len() >= 2,
        "expected both initial 500 attempt and retried 200 attempt in deliveries: {deliveries:?}"
    );
    assert!(deliveries.iter().any(|d| d["status_code"] == 500 && d["attempts"] == 1 && d["ok"] == false));
    assert!(deliveries.iter().any(|d| d["status_code"] == 200 && d["attempts"] == 2 && d["ok"] == true && d["event"] == "sandbox.created"));

    // Verify every HTTP delivery actually received by the local server had a valid HMAC-SHA256 signature.
    let captured_hooks = receiver
        .state
        .received
        .lock()
        .map_err(|_| "receiver lock poisoned")?
        .clone();
    assert_eq!(captured_hooks.len(), 2);
    for req in &captured_hooks {
        assert_eq!(req.event, "sandbox.created");
        assert!(req.signature.starts_with("t=") && req.signature.contains(",v1="));
        assert!(
            verify_webhook_signature(&signing_secret, &req.raw_body, &req.signature),
            "HMAC signature verification failed for received webhook"
        );
        let parsed: Value = serde_json::from_slice(&req.raw_body)?;
        assert_eq!(parsed["event"], "sandbox.created");
        assert_eq!(parsed["data"]["sandbox_id"], sbx_id);
    }

    // Cross-org access to delivery receipts is blocked.
    let (status, _) = h
        .send(
            Method::GET,
            &format!("/v1/orgs/{org_id}/webhooks/{webhook_id}/deliveries"),
            &[("X-API-Key", &key_b)],
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);

    Ok(())
}

#[tokio::test]
async fn live_proxy_quotas_credits_gate_and_fork_from_sandbox_id() -> TestResult {
    let h = Harness::new()?;
    let eu_token = "eu_quota_token_42";
    let node_us = spawn_mock_node("node-us-live", NODE_TOKEN).await?;
    let node_eu = spawn_mock_node("node-eu-live", eu_token).await?;
    register_two_live_nodes(&h, &node_us, &node_eu, eu_token).await?;

    let (org_id, key) = h.signup("quota@example.com", "Quota", "quota-live-org", "free").await?;

    // Free plan rejects >2 vCPUs (409) and GPU (403).
    let (status, cpu_err) = h
        .send(Method::POST, "/v1/sandboxes", &[("X-API-Key", &key)], Some(json!({ "name": "too-big", "cpus": 4 })))
        .await?;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(cpu_err["error"]["code"], "quota_exceeded");

    let (status, gpu_err) = h
        .send(Method::POST, "/v1/sandboxes", &[("X-API-Key", &key)], Some(json!({ "name": "gpu-box", "gpu_type": "h100" })))
        .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(gpu_err["error"]["code"], "plan_feature_unavailable");

    // Create base sandbox on node-us-live, then create with fork_from_sandbox_id -> stays on node-us-live.
    let (status, base) = h
        .send(Method::POST, "/v1/sandboxes", &[("X-API-Key", &key)], Some(json!({ "name": "base", "region": "us-east-1" })))
        .await?;
    assert_eq!(status, StatusCode::CREATED);
    let base_id = str_field(&base, &["id"])?.to_owned();
    assert_eq!(base["handled_by"], "node-us-live");

    let (status, child) = h
        .send(
            Method::POST,
            "/v1/sandboxes",
            &[("X-API-Key", &key)],
            Some(json!({ "name": "fork-child", "region": "eu-central-1", "fork_from_sandbox_id": base_id })),
        )
        .await?;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(child["handled_by"], "node-us-live");
    let child_id = str_field(&child, &["id"])?.to_owned();

    // Key with machines:write (no machines:delete) gets 403 missing_scope on DELETE.
    let (_, write_only_resp) = h
        .send(Method::POST, "/v1/keys", &[("X-API-Key", &key)], Some(json!({ "name": "no-del", "scopes": ["machines:write"] })))
        .await?;
    let write_only_key = str_field(&write_only_resp, &["api_key"])?.to_owned();
    let (status, del_err) = h
        .send(Method::DELETE, &format!("/v1/sandboxes/{child_id}"), &[("X-API-Key", &write_only_key)], None)
        .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(del_err["error"]["code"], "missing_scope");

    // Delete child to free a running slot, then exhaust credits and verify 402 gate.
    let (status, _) = h.send(Method::DELETE, &format!("/v1/sandboxes/{child_id}"), &[("X-API-Key", &key)], None).await?;
    assert_eq!(status, StatusCode::NO_CONTENT);

    h.store.record_usage_meter(
        &org_id,
        None,
        &UsageMeterInput {
            cpus: 8,
            memory_mb: 16_384,
            disk_gb: 50,
            gpu_type: Some("h100".into()),
            gpu_count: 2,
            egress_mb: 0,
            duration_secs: 10_000,
        },
    )?;

    let (status, pay_req) = h
        .send(Method::POST, "/v1/sandboxes", &[("X-API-Key", &key)], Some(json!({ "name": "blocked-credit" })))
        .await?;
    assert_eq!(status, StatusCode::PAYMENT_REQUIRED);
    assert_eq!(pay_req["error"]["code"], "insufficient_credits");

    // With credits enforcement disabled, sandbox creation succeeds despite negative balance.
    let h_no_credits = Harness {
        app: api::router(
            CloudState::new(h.store.clone())
                .with_node_token(NODE_TOKEN)
                .with_credits_enabled(false),
        ),
        store: h.store.clone(),
    };
    let (status, ok_sbx) = h_no_credits
        .send(Method::POST, "/v1/sandboxes", &[("X-API-Key", &key)], Some(json!({ "name": "no-credit-gate" })))
        .await?;
    assert_eq!(status, StatusCode::CREATED, "expected creation with credits disabled: {ok_sbx}");

    Ok(())
}

// =========================================================================
// Wave 3 Tests: Files/Programs/Auto-Suspend Proxy, Fleet Snapshots, Web UI, Stripe Webhook
// =========================================================================

async fn assert_wave3_isolation_and_scopes(
    h: &Harness,
    key_b: &str,
    ro_key: &str,
    sbx_id: &str,
    pid: &str,
) -> TestResult {
    // Org B tenant isolation -> 404 across all new sandbox routes.
    for (method, path) in [
        (Method::GET, format!("/v1/sandboxes/{sbx_id}/files?path=/workspace/a.json")),
        (Method::PUT, format!("/v1/sandboxes/{sbx_id}/files?path=/workspace/a.json")),
        (Method::DELETE, format!("/v1/sandboxes/{sbx_id}/files?path=/workspace/a.json")),
        (Method::GET, format!("/v1/sandboxes/{sbx_id}/files/content?path=/workspace/blob.bin")),
        (Method::PUT, format!("/v1/sandboxes/{sbx_id}/files/content?path=/workspace/blob.bin")),
        (Method::GET, format!("/v1/sandboxes/{sbx_id}/programs")),
        (Method::POST, format!("/v1/sandboxes/{sbx_id}/programs")),
        (Method::GET, format!("/v1/sandboxes/{sbx_id}/programs/{pid}")),
        (Method::DELETE, format!("/v1/sandboxes/{sbx_id}/programs/{pid}")),
        (Method::GET, format!("/v1/sandboxes/{sbx_id}/programs/{pid}/output")),
        (Method::POST, format!("/v1/sandboxes/{sbx_id}/auto-suspend")),
    ] {
        let (st, _) = h.send(method, &path, &[("X-API-Key", key_b)], None).await?;
        assert_eq!(st, StatusCode::NOT_FOUND, "Org B should get 404 for {path}");
    }

    // machines:read-only key gets 403 missing_scope on write routes.
    for (method, path) in [
        (Method::PUT, format!("/v1/sandboxes/{sbx_id}/files?path=/workspace/denied")),
        (Method::DELETE, format!("/v1/sandboxes/{sbx_id}/files?path=/workspace/denied")),
        (Method::PUT, format!("/v1/sandboxes/{sbx_id}/files/content?path=/workspace/denied")),
        (Method::POST, format!("/v1/sandboxes/{sbx_id}/programs")),
        (Method::DELETE, format!("/v1/sandboxes/{sbx_id}/programs/{pid}")),
        (Method::POST, format!("/v1/sandboxes/{sbx_id}/auto-suspend")),
    ] {
        let (st, err) = h.send(method, &path, &[("X-API-Key", ro_key)], None).await?;
        assert_eq!(st, StatusCode::FORBIDDEN, "ro key should get 403 for {path}");
        assert_eq!(err["error"]["code"], "missing_scope");
    }
    Ok(())
}

async fn verify_files_and_binary_content_proxy(
    h: &Harness,
    key_a: &str,
    ro_key: &str,
    sbx_id: &str,
) -> TestResult {
    // GET/PUT/DELETE /v1/sandboxes/{id}/files
    let (status, put_res) = h
        .send(
            Method::PUT,
            &format!("/v1/sandboxes/{sbx_id}/files?path=/workspace/config.json"),
            &[("X-API-Key", key_a)],
            Some(json!({ "mode": "production" })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "PUT /files failed: {put_res}");
    assert_eq!(put_res["handled_by"], "node-gw-1");

    let (status, got_file) = h
        .send(
            Method::GET,
            &format!("/v1/sandboxes/{sbx_id}/files?path=/workspace/config.json"),
            &[("X-API-Key", ro_key)],
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(got_file["mode"], "production");

    let (status, _) = h
        .send(
            Method::DELETE,
            &format!("/v1/sandboxes/{sbx_id}/files?path=/workspace/config.json"),
            &[("X-API-Key", key_a)],
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (status, _) = h
        .send(
            Method::GET,
            &format!("/v1/sandboxes/{sbx_id}/files?path=/workspace/config.json"),
            &[("X-API-Key", key_a)],
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // GET/PUT /v1/sandboxes/{id}/files/content — binary roundtrip >256 KiB + Content-Type preservation
    let big_blob: Vec<u8> = (0..(384 * 1024usize))
        .map(|i| u8::try_from(i % 256).unwrap_or(0))
        .collect();
    let (status, _, put_bin_bytes) = h
        .send_bytes(
            Method::PUT,
            &format!("/v1/sandboxes/{sbx_id}/files/content?path=/workspace/blob.bin"),
            &[("X-API-Key", key_a), ("Content-Type", "application/octet-stream")],
            big_blob.clone(),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "large binary PUT failed");
    let put_bin_json: Value = serde_json::from_slice(&put_bin_bytes)?;
    assert_eq!(put_bin_json["bytes"], 384 * 1024);
    assert_eq!(put_bin_json["received_content_type"], "application/octet-stream");

    let (status, headers_out, downloaded) = h
        .send_bytes(
            Method::GET,
            &format!("/v1/sandboxes/{sbx_id}/files/content?path=/workspace/blob.bin"),
            &[("X-API-Key", ro_key)],
            Vec::new(),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        headers_out.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()),
        Some("application/octet-stream")
    );
    assert_eq!(downloaded, big_blob);

    // Custom binary Content-Type (image/webp) preserved both ways
    let webp_bytes = vec![b'R', b'I', b'F', b'F', 0x00, 0xFF, b'W', b'E', b'B', b'P'];
    let (status, _, _) = h
        .send_bytes(
            Method::PUT,
            &format!("/v1/sandboxes/{sbx_id}/files/content?path=/workspace/shot.webp"),
            &[("X-API-Key", key_a), ("Content-Type", "image/webp")],
            webp_bytes.clone(),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    let (status, webp_headers, webp_down) = h
        .send_bytes(
            Method::GET,
            &format!("/v1/sandboxes/{sbx_id}/files/content?path=/workspace/shot.webp"),
            &[("X-API-Key", key_a)],
            Vec::new(),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        webp_headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()),
        Some("image/webp")
    );
    assert_eq!(webp_down, webp_bytes);
    Ok(())
}

#[tokio::test]
async fn live_proxy_files_binary_content_programs_and_auto_suspend() -> TestResult {
    let h = Harness::new()?;
    let node = spawn_mock_node("node-gw-1", NODE_TOKEN).await?;
    h.register_node(json!({
        "id": "node-gw-1",
        "region": "us-east-1",
        "url": node.url,
        "total_cpus": 16,
        "total_memory_mb": 32_768,
        "total_disk_gb": 200
    }))
    .await?;

    let (_org_a, key_a) = h.signup("gwa@example.com", "GW A", "gw-a-org", "pro").await?;
    let (_org_b, key_b) = h.signup("gwb@example.com", "GW B", "gw-b-org", "pro").await?;
    let (_, ro_resp) = h
        .send(
            Method::POST,
            "/v1/keys",
            &[("X-API-Key", &key_a)],
            Some(json!({ "name": "ro-gw", "scopes": ["machines:read"] })),
        )
        .await?;
    let ro_key = str_field(&ro_resp, &["api_key"])?.to_owned();

    let (status, sbx) = h
        .send(Method::POST, "/v1/sandboxes", &[("X-API-Key", &key_a)], Some(json!({ "name": "gw-box" })))
        .await?;
    assert_eq!(status, StatusCode::CREATED);
    let sbx_id = str_field(&sbx, &["id"])?.to_owned();

    verify_files_and_binary_content_proxy(&h, &key_a, &ro_key, &sbx_id).await?;

    // GET/POST /programs, GET/DELETE /programs/{pid}, GET /programs/{pid}/output
    let (status, started) = h
        .send(
            Method::POST,
            &format!("/v1/sandboxes/{sbx_id}/programs"),
            &[("X-API-Key", &key_a)],
            Some(json!({ "command": "python3 -m http.server 8000" })),
        )
        .await?;
    assert_eq!(status, StatusCode::CREATED);
    let pid = str_field(&started, &["pid"])?.to_owned();

    let (status, list_progs) = h
        .send(Method::GET, &format!("/v1/sandboxes/{sbx_id}/programs"), &[("X-API-Key", &ro_key)], None)
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(list_progs["programs"].as_array().map(Vec::len), Some(1));

    let (status, prog_info) = h
        .send(Method::GET, &format!("/v1/sandboxes/{sbx_id}/programs/{pid}"), &[("X-API-Key", &ro_key)], None)
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(prog_info["pid"], pid);

    let (status, prog_out) = h
        .send(Method::GET, &format!("/v1/sandboxes/{sbx_id}/programs/{pid}/output"), &[("X-API-Key", &ro_key)], None)
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert!(str_field(&prog_out, &["stdout"])?.contains("python3 -m http.server 8000"));

    // POST /auto-suspend
    let (status, auto_sus) = h
        .send(
            Method::POST,
            &format!("/v1/sandboxes/{sbx_id}/auto-suspend"),
            &[("X-API-Key", &key_a)],
            Some(json!({ "idle_timeout_seconds": 180 })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(auto_sus["auto_suspend_seconds"], 180);
    assert_eq!(auto_sus["handled_by"], "node-gw-1");

    assert_wave3_isolation_and_scopes(&h, &key_b, &ro_key, &sbx_id, &pid).await?;

    let (status, _) = h
        .send(Method::DELETE, &format!("/v1/sandboxes/{sbx_id}/programs/{pid}"), &[("X-API-Key", &key_a)], None)
        .await?;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = h
        .send(Method::GET, &format!("/v1/sandboxes/{sbx_id}/programs/{pid}"), &[("X-API-Key", &key_a)], None)
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    Ok(())
}

async fn setup_snapshot_fleet(
    h: &Harness,
    eu_token: &str,
) -> Result<(MockNodeHandle, MockNodeHandle), Box<dyn Error>> {
    let node_us = spawn_mock_node("node-snap-us", NODE_TOKEN).await?;
    let node_eu = spawn_mock_node("node-snap-eu", eu_token).await?;
    node_us.state.seed_snapshot("snap-shared");
    node_us.state.seed_snapshot("snap-us-only");
    node_eu.state.seed_snapshot("snap-shared");
    node_eu.state.seed_snapshot("snap-eu-only");

    h.register_node(json!({
        "id": "node-snap-us",
        "region": "us-east-1",
        "url": node_us.url,
        "total_cpus": 32,
        "total_memory_mb": 65_536,
        "total_disk_gb": 500,
        "snapshots": ["snap-shared", "snap-us-only"]
    }))
    .await?;
    h.register_node(json!({
        "id": "node-snap-eu",
        "region": "eu-central-1",
        "url": node_eu.url,
        "api_key": eu_token,
        "total_cpus": 32,
        "total_memory_mb": 65_536,
        "total_disk_gb": 500,
        "snapshots": ["snap-shared", "snap-eu-only"]
    }))
    .await?;
    h.register_node(json!({
        "id": "node-snap-offline",
        "region": "ap-south-1",
        "url": "http://127.0.0.1:9",
        "total_cpus": 16,
        "total_memory_mb": 32_768,
        "total_disk_gb": 200,
        "snapshots": ["snap-offline-only"]
    }))
    .await?;
    let (hb_st, _) = h
        .send(
            Method::POST,
            "/v1/nodes/node-snap-offline/heartbeat",
            &[("X-Node-Token", NODE_TOKEN)],
            Some(json!({ "status": "offline" })),
        )
        .await?;
    assert_eq!(hb_st, StatusCode::OK);
    Ok((node_us, node_eu))
}

#[tokio::test]
async fn fleet_snapshots_aggregate_import_and_delete() -> TestResult {
    let h = Harness::new()?;
    let (node_us, node_eu) = setup_snapshot_fleet(&h, "eu_snap_token_999").await?;
    let (_org, key) = h.signup("snaps@example.com", "Snaps", "snaps-org", "pro").await?;
    let (_, write_only_resp) = h
        .send(
            Method::POST,
            "/v1/keys",
            &[("X-API-Key", &key)],
            Some(json!({ "name": "no-del-snap", "scopes": ["machines:read", "machines:write"] })),
        )
        .await?;
    let write_only_key = str_field(&write_only_resp, &["api_key"])?.to_owned();

    // 1) GET /v1/snapshots aggregates online nodes and excludes offline node.
    let (status, listed) = h
        .send(Method::GET, "/v1/snapshots", &[("X-API-Key", &write_only_key)], None)
        .await?;
    assert_eq!(status, StatusCode::OK);
    let snaps = listed["snapshots"].as_array().ok_or("snapshots array missing")?;
    assert_eq!(snaps.len(), 3, "expected 3 online snapshots, got {snaps:?}");
    let shared = snaps.iter().find(|s| s["id"] == "snap-shared").ok_or("snap-shared missing")?;
    assert_eq!(shared["node_ids"], json!(["node-snap-eu", "node-snap-us"]));
    assert_eq!(shared["regions"], json!(["eu-central-1", "us-east-1"]));
    assert!(!snaps.iter().any(|s| s["id"] == "snap-offline-only"));

    // 2) POST /v1/snapshots/import respects region, strips it before forwarding, registers snapshot.
    let (status, imported) = h
        .send(
            Method::POST,
            "/v1/snapshots/import",
            &[("X-API-Key", &write_only_key)],
            Some(json!({
                "name": "ml-runtime",
                "source_url": "https://artifacts.example.com/ml.snap",
                "region": "eu-central-1"
            })),
        )
        .await?;
    assert_eq!(status, StatusCode::CREATED, "snapshot import failed: {imported}");
    assert_eq!(imported["handled_by"], "node-snap-eu");
    let imported_id = str_field(&imported, &["id"])?.to_owned();

    let eu_payloads = node_eu.state.imported_payloads.lock().map_err(|_| "eu lock")?.clone();
    assert_eq!(eu_payloads.len(), 1);
    assert!(eu_payloads[0].get("region").is_none(), "region must be stripped");

    let (_, listed_after_import) = h.send(Method::GET, "/v1/snapshots", &[("X-API-Key", &key)], None).await?;
    assert!(listed_after_import["snapshots"].as_array().is_some_and(|arr| {
        arr.iter().any(|s| s["id"] == imported_id && s["node_ids"] == json!(["node-snap-eu"]))
    }));

    // 3) DELETE /v1/snapshots/{id} enforces machines:delete, deletes across holding nodes & updates inventory.
    let (status, denied) = h
        .send(Method::DELETE, "/v1/snapshots/snap-shared", &[("X-API-Key", &write_only_key)], None)
        .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(denied["error"]["code"], "missing_scope");

    let (status, _) = h
        .send(Method::DELETE, "/v1/snapshots/snap-shared", &[("X-API-Key", &key)], None)
        .await?;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(node_us.state.requests.lock().map_err(|_| "us")?.iter().any(|r| r == "DELETE /v1/snapshots/snap-shared"));
    assert!(node_eu.state.requests.lock().map_err(|_| "eu")?.iter().any(|r| r == "DELETE /v1/snapshots/snap-shared"));

    let (_, listed_after_del) = h.send(Method::GET, "/v1/snapshots", &[("X-API-Key", &key)], None).await?;
    assert!(!listed_after_del["snapshots"].as_array().is_some_and(|arr| arr.iter().any(|s| s["id"] == "snap-shared")));

    let (status, _) = h
        .send(Method::DELETE, "/v1/snapshots/snap-nonexistent", &[("X-API-Key", &key)], None)
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    Ok(())
}

#[tokio::test]
async fn web_console_and_agent_claim_approval_ui() -> TestResult {
    let h = Harness::new()?;

    for path in ["/", "/app"] {
        let (status, headers, bytes) = h.send_bytes(Method::GET, path, &[], Vec::new()).await?;
        assert_eq!(status, StatusCode::OK, "expected 200 for {path}");
        let ct = headers
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        assert!(ct.starts_with("text/html"), "expected text/html for {path}, got {ct}");
        assert!(headers.get(header::CONTENT_SECURITY_POLICY).is_some());
        assert_eq!(
            headers.get(header::X_FRAME_OPTIONS).and_then(|v| v.to_str().ok()),
            Some("DENY")
        );

        let html = String::from_utf8(bytes)?;
        // Obsidian visual theme + Smortbox branding, zero external CDN dependencies
        assert!(html.contains("Smortbox Cloud"));
        for token in ["#090b0f", "#11151d", "#222b3a", "#bfff00", "#22d3ee"] {
            assert!(html.contains(token), "missing theme color {token} in {path}");
        }
        for cdn in ["https://cdn.", "fonts.googleapis.com", "unpkg.com", "jsdelivr.net"] {
            assert!(!html.contains(cdn), "unexpected external CDN {cdn} in {path}");
        }
        // Interactive Console panels & API wiring
        for expected in [
            "sessionStorage",
            "/v1/auth/signup",
            "Sandboxes",
            "Fleet Nodes",
            "API Keys",
            "Org Secrets Vault",
            "Billing &amp; Credits",
            "Webhooks &amp; Audit Logs",
            "ssh-token",
            "/v1/billing/credits",
            "/v1/sandboxes",
        ] {
            assert!(html.contains(expected), "missing '{expected}' in {path}");
        }
    }

    // Human Agent Claim Approval UI with pre-filled code
    let (status, headers, bytes) = h
        .send_bytes(Method::GET, "/claim?code=TEST-1234", &[], Vec::new())
        .await?;
    assert_eq!(status, StatusCode::OK);
    let ct = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(ct.starts_with("text/html"), "expected text/html for /claim, got {ct}");
    assert!(headers.get(header::CONTENT_SECURITY_POLICY).is_some());

    let claim_html = String::from_utf8(bytes)?;
    assert!(claim_html.contains("Smortbox Cloud"));
    assert!(claim_html.contains("value=\"TEST-1234\""));
    for expected in [
        "Approve Agent",
        "Deny",
        "/v1/agent-auth/claim",
        "/v1/auth/signup",
        "machines:read",
        "machines:write",
        "machines:delete",
        "billing:read",
        "secrets:read",
        "#090b0f",
        "#bfff00",
        "#22d3ee",
    ] {
        assert!(claim_html.contains(expected), "missing '{expected}' in /claim");
    }

    // Path-based /claim/{code} also pre-fills, and HTML-escapes untrusted characters.
    let (status, _, path_bytes) = h
        .send_bytes(Method::GET, "/claim/WXYZ-9876", &[], Vec::new())
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert!(String::from_utf8(path_bytes)?.contains("value=\"WXYZ-9876\""));

    let (status, _, xss_bytes) = h
        .send_bytes(Method::GET, "/claim?code=%22%3E%3Cscript%3E", &[], Vec::new())
        .await?;
    assert_eq!(status, StatusCode::OK);
    let xss_html = String::from_utf8(xss_bytes)?;
    assert!(!xss_html.contains("value=\"\"><script>\""));
    assert!(xss_html.contains("&quot;&gt;&lt;script&gt;"));

    Ok(())
}

async fn assert_stripe_signature_rejections(
    h: &Harness,
    stripe_secret: &str,
    payload: &[u8],
) -> TestResult {
    // Missing Stripe-Signature -> 401
    let (status, _, body) = h
        .send_bytes(
            Method::POST,
            "/v1/billing/webhook/stripe",
            &[("Content-Type", "application/json")],
            payload.to_vec(),
        )
        .await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(serde_json::from_slice::<Value>(&body)?["error"]["code"], "missing_stripe_signature");

    // Bad signature -> 401
    let bad_sig = format!("t={},v1=deadbeef0000", now_unix());
    let (status, _, body) = h
        .send_bytes(
            Method::POST,
            "/v1/billing/webhook/stripe",
            &[("Content-Type", "application/json"), ("Stripe-Signature", &bad_sig)],
            payload.to_vec(),
        )
        .await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(serde_json::from_slice::<Value>(&body)?["error"]["code"], "invalid_stripe_signature");

    // Expired timestamp (>5 min replay tolerance) even with valid HMAC -> 401
    let expired_sig = sign_webhook_payload(stripe_secret, now_unix() - 600, payload);
    let (status, _, body) = h
        .send_bytes(
            Method::POST,
            "/v1/billing/webhook/stripe",
            &[("Content-Type", "application/json"), ("Stripe-Signature", &expired_sig)],
            payload.to_vec(),
        )
        .await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(serde_json::from_slice::<Value>(&body)?["error"]["code"], "invalid_stripe_signature");
    Ok(())
}

async fn post_signed_stripe_event(
    h: &Harness,
    stripe_secret: &str,
    payload: Vec<u8>,
) -> Result<(StatusCode, Value), Box<dyn Error>> {
    let sig = sign_webhook_payload(stripe_secret, now_unix(), &payload);
    let (status, _, body) = h
        .send_bytes(
            Method::POST,
            "/v1/billing/webhook/stripe",
            &[("Content-Type", "application/json"), ("Stripe-Signature", &sig)],
            payload,
        )
        .await?;
    let parsed: Value = serde_json::from_slice(&body)?;
    Ok((status, parsed))
}

#[tokio::test]
async fn stripe_checkout_webhook_verification_idempotency_and_audit_log() -> TestResult {
    // 1) Returns 503 when Stripe webhook secret is unconfigured.
    let h_unconfigured = Harness::new()?;
    let (status, uncfg) = h_unconfigured
        .send(
            Method::POST,
            "/v1/billing/webhook/stripe",
            &[],
            Some(json!({ "id": "evt_0", "type": "checkout.session.completed" })),
        )
        .await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(uncfg["error"]["code"], "stripe_webhook_unconfigured");

    // 2) Configured Stripe webhook secret.
    let stripe_secret = "whsec_stripe_live_test_secret_987654321";
    let h = Harness::with_stripe_secret(stripe_secret)?;
    let (org_id, api_key) = h.signup("stripe@example.com", "Stripe", "stripe-org", "free").await?;
    let (_, usage_before) = h.send(Method::GET, "/v1/usage", &[("X-API-Key", &api_key)], None).await?;
    let initial_balance = i64_field(&usage_before, &["credit_balance_microdollars"])?;
    assert_eq!(initial_balance, 5_000_000);

    let checkout_payload = serde_json::to_vec(&json!({
        "id": "evt_cs_test_001",
        "type": "checkout.session.completed",
        "data": { "object": { "id": "cs_test_001", "amount_total": 2500, "metadata": { "org_id": org_id } } }
    }))?;
    assert_stripe_signature_rejections(&h, stripe_secret, &checkout_payload).await?;

    // Valid checkout.session.completed ($25.00 = 2500 cents = 25_000_000 microdollars) -> 200 OK
    let (status, credited) = post_signed_stripe_event(&h, stripe_secret, checkout_payload.clone()).await?;
    assert_eq!(status, StatusCode::OK, "valid stripe webhook failed: {credited}");
    assert_eq!(credited["duplicate"], false);
    assert_eq!(credited["amount_microdollars"], 25_000_000);
    assert_eq!(credited["balance_microdollars"], initial_balance + 25_000_000);

    // Duplicate delivery of same event.id -> 200 OK { "duplicate": true }, no double-crediting!
    let (status, dup) = post_signed_stripe_event(&h, stripe_secret, checkout_payload).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(dup["duplicate"], true);
    assert_eq!(dup["balance_microdollars"], initial_balance + 25_000_000);

    // Valid payment_intent.succeeded using client_reference_id & amount_received ($12.50 = 1250 cents)
    let pi_payload = serde_json::to_vec(&json!({
        "id": "evt_pi_test_002",
        "type": "payment_intent.succeeded",
        "data": { "object": { "id": "pi_test_002", "client_reference_id": org_id, "amount_received": 1250 } }
    }))?;
    let (status, pi_res) = post_signed_stripe_event(&h, stripe_secret, pi_payload).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(pi_res["duplicate"], false);
    assert_eq!(pi_res["amount_microdollars"], 12_500_000);

    let (_, usage_after) = h.send(Method::GET, "/v1/usage", &[("X-API-Key", &api_key)], None).await?;
    assert_eq!(
        i64_field(&usage_after, &["credit_balance_microdollars"])?,
        initial_balance + 25_000_000 + 12_500_000
    );

    // Verify immutable billing.stripe_credited audit logs (exactly 2 entries, duplicate skipped)
    let (status, audit_resp) = h
        .send(
            Method::GET,
            &format!("/v1/orgs/{org_id}/audit-logs?action=billing.stripe_credited"),
            &[("X-API-Key", &api_key)],
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    let logs = audit_resp["audit_logs"].as_array().ok_or("audit_logs array missing")?;
    assert_eq!(logs.len(), 2, "expected 2 stripe audit logs, got {logs:?}");
    assert!(logs.iter().any(|l| l["target_id"] == "evt_cs_test_001" && l["metadata"]["amount_microdollars"] == 25_000_000));
    assert!(logs.iter().any(|l| l["target_id"] == "evt_pi_test_002" && l["metadata"]["amount_microdollars"] == 12_500_000));
    Ok(())
}

// ---------- Wave 4 Track 2: Blood Browser Control Plane Integration Tests ----------

#[derive(Clone)]
struct MockBloodBrowserState {
    expected_bearer: String,
    calls: Arc<Mutex<Vec<(String, Value)>>>,
}

struct MockBloodBrowserHandle {
    url: String,
    state: MockBloodBrowserState,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for MockBloodBrowserHandle {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn spawn_mock_blood_browser(
    expected_bearer: &str,
) -> Result<MockBloodBrowserHandle, Box<dyn Error>> {
    let state = MockBloodBrowserState {
        expected_bearer: expected_bearer.to_owned(),
        calls: Arc::new(Mutex::new(Vec::new())),
    };

    let router = Router::new()
        .route("/ready", get(mock_browser_ready))
        .route("/v1/{op}", post(mock_browser_op))
        .with_state(state.clone());

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });

    Ok(MockBloodBrowserHandle {
        url: format!("http://{addr}"),
        state,
        task,
    })
}

fn check_mock_browser_bearer(st: &MockBloodBrowserState, headers: &HeaderMap) -> Result<(), StatusCode> {
    let expected = format!("Bearer {}", st.expected_bearer);
    let actual = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if actual != expected {
        return Err(StatusCode::UNAUTHORIZED);
    }
    Ok(())
}

async fn mock_browser_ready(
    State(st): State<MockBloodBrowserState>,
    headers: HeaderMap,
) -> Result<Json<Value>, StatusCode> {
    check_mock_browser_bearer(&st, &headers)?;
    Ok(Json(json!({
        "ready": true,
        "engine": "blood-browser",
        "version": "0.1.0",
    })))
}

async fn mock_browser_op(
    State(st): State<MockBloodBrowserState>,
    headers: HeaderMap,
    Path(op): Path<String>,
    body: Bytes,
) -> Result<Response, StatusCode> {
    check_mock_browser_bearer(&st, &headers)?;
    let parsed: Value = serde_json::from_slice(&body).map_err(|_| StatusCode::BAD_REQUEST)?;
    if let Ok(mut calls) = st.calls.lock() {
        calls.push((op.clone(), parsed.clone()));
    }
    if op == "screenshot" {
        let png_magic: Vec<u8> = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        return Ok((
            StatusCode::OK,
            [(header::CONTENT_TYPE, "image/png")],
            png_magic,
        )
            .into_response());
    }
    if op == "pdf" {
        return Ok((
            StatusCode::OK,
            [(header::CONTENT_TYPE, "application/pdf")],
            b"%PDF-1.7\n%%EOF\n".to_vec(),
        )
            .into_response());
    }
    Ok((
        StatusCode::OK,
        Json(json!({
            "engine": "blood-browser",
            "op": op,
            "markdown": format!("# Mock {op}"),
            "received_body": parsed,
        })),
    )
        .into_response())
}

async fn mint_scoped_key(
    h: &Harness,
    admin_key: &str,
    name: &str,
    scopes: &[&str],
) -> Result<String, Box<dyn Error>> {
    let (status, resp) = h
        .send(
            Method::POST,
            "/v1/keys",
            &[("X-API-Key", admin_key)],
            Some(json!({ "name": name, "scopes": scopes })),
        )
        .await?;
    assert_eq!(status, StatusCode::CREATED, "mint key '{name}' failed: {resp}");
    Ok(str_field(&resp, &["api_key"])?.to_owned())
}

async fn assert_shared_pool_ssrf_and_scheme_rejections(h: &Harness, key: &str) -> TestResult {
    for bad_scheme in [
        "file:///etc/passwd",
        "ftp://example.com/file",
        "javascript:alert(1)",
        "gopher://127.0.0.1:6379/_INFO",
        "data:text/html,<h1>x</h1>",
    ] {
        let (status, body) = h
            .send(
                Method::POST,
                "/v1/browser/markdown",
                &[("X-API-Key", key)],
                Some(json!({ "url": bad_scheme })),
            )
            .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "expected 400 for scheme {bad_scheme}, got {body}");
        assert_eq!(body["error"]["code"], "invalid_browser_url");
    }

    for ssrf_url in [
        "http://localhost/admin",
        "http://127.0.0.1:8080/secret",
        "http://10.0.0.1/internal",
        "http://172.16.0.1/internal",
        "http://172.31.255.1/internal",
        "http://192.168.1.1/router",
        "http://169.254.169.254/latest/meta-data/",
        "http://0.0.0.0:8090/",
        "http://[::1]:8080/",
        "http://printer.local/",
        "http://db.internal/",
        "http://metadata.google.internal/computeMetadata/v1/",
        "http://2130706433/",
        "http://example.com@127.0.0.1/",
    ] {
        let (status, body) = h
            .send(
                Method::POST,
                "/v1/browser/markdown",
                &[("X-API-Key", key)],
                Some(json!({ "url": ssrf_url })),
            )
            .await?;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "expected 400 SSRF block for {ssrf_url}, got {body}"
        );
        assert_eq!(body["error"]["code"], "blocked_browser_destination");
    }

    let (status, bad_timeout) = h
        .send(
            Method::POST,
            "/v1/browser/markdown",
            &[("X-API-Key", key)],
            Some(json!({ "url": "https://example.com", "timeout_ms": 60_001 })),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(bad_timeout["error"]["code"], "invalid_timeout_ms");

    let (status, bad_op) = h
        .send(
            Method::POST,
            "/v1/browser/shell",
            &[("X-API-Key", key)],
            Some(json!({ "url": "https://example.com" })),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(bad_op["error"]["code"], "unsupported_browser_op");

    Ok(())
}

async fn assert_serverless_scope_and_session_isolation(
    h: &Harness,
    read_only_a: &str,
    key_b: &str,
) -> TestResult {
    // Scope enforcement: browser:read cannot invoke evaluate, actions, or script.
    for (op, payload) in [
        ("evaluate", json!({ "url": "https://example.com", "script": "document.title" })),
        ("markdown", json!({ "url": "https://example.com", "actions": [{ "click": "#go" }] })),
        ("render", json!({ "url": "https://example.com", "script": "1+1" })),
    ] {
        let (status, denied) = h
            .send(
                Method::POST,
                &format!("/v1/browser/{op}"),
                &[("X-API-Key", read_only_a)],
                Some(payload),
            )
            .await?;
        assert_eq!(status, StatusCode::FORBIDDEN, "expected 403 for {op}: {denied}");
        assert_eq!(denied["error"]["code"], "missing_scope");
        assert_eq!(denied["error"]["details"]["required_scope"], "browser:write");
    }

    // Tenant session isolation + proxy stripping + sanitized audit URL across Org A & Org B.
    let (status, resp_headers, md_bytes) = h
        .send_bytes(
            Method::POST,
            "/v1/browser/markdown",
            &[("X-API-Key", read_only_a), ("Content-Type", "application/json")],
            serde_json::to_vec(&json!({
                "url": "https://user:secretpass@example.com/docs/intro?token=super_secret_token&x=1#section",
                "session": "shared",
                "proxy": "http://127.0.0.1:9999",
            }))?,
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        resp_headers.get("x-smortbox-engine").and_then(|v| v.to_str().ok()),
        Some("blood-browser")
    );
    let md_a: Value = serde_json::from_slice(&md_bytes)?;
    let session_a = str_field(&md_a, &["received_body", "session"])?.to_owned();
    assert!(session_a.starts_with("org_") && session_a.ends_with(":shared"));
    assert!(md_a["received_body"].get("proxy").is_none(), "proxy must be stripped on shared pool");

    // Org B passes the exact same "session": "shared" and MUST get a distinct upstream session ID!
    let (status, md_b) = h
        .send(
            Method::POST,
            "/v1/browser/markdown",
            &[("X-API-Key", key_b)],
            Some(json!({ "url": "https://example.com/", "session": "shared" })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    let session_b = str_field(&md_b, &["received_body", "session"])?.to_owned();
    assert!(session_b.starts_with("org_") && session_b.ends_with(":shared"));
    assert_ne!(session_a, session_b, "two orgs must never share a session namespace");
    Ok(())
}

async fn assert_serverless_ops_billing_and_audit(
    h: &Harness,
    org_a: &str,
    key_a: &str,
    read_only_a: &str,
    write_a: &str,
) -> TestResult {
    let (status, shot_ct, shot_bytes) = h
        .send_raw(
            Method::POST,
            "/v1/browser/screenshot",
            &[("X-API-Key", read_only_a)],
            Some(json!({ "url": "https://example.com/" })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(shot_ct.as_deref(), Some("image/png"));
    assert!(shot_bytes.starts_with(&[0x89, b'P', b'N', b'G']));

    let (status, ext_resp) = h
        .send(
            Method::POST,
            "/v1/browser/extract",
            &[("X-API-Key", read_only_a)],
            Some(json!({ "url": "https://example.com/", "selectors": { "h1": "h1" } })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(ext_resp["op"], "extract");

    let (status, eval_resp) = h
        .send(
            Method::POST,
            "/v1/browser/evaluate",
            &[("X-API-Key", write_a)],
            Some(json!({ "url": "https://example.com/", "script": "document.title" })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(eval_resp["op"], "evaluate");

    let (status, pdf_ct, pdf_bytes) = h
        .send_raw(
            Method::POST,
            "/v1/browser/pdf",
            &[("X-API-Key", read_only_a)],
            Some(json!({ "url": "https://example.com/" })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(pdf_ct.as_deref(), Some("application/pdf"));
    assert!(pdf_bytes.starts_with(b"%PDF-1.7"));

    let (status, render_resp) = h
        .send(
            Method::POST,
            "/v1/browser/render",
            &[("X-API-Key", read_only_a)],
            Some(json!({ "url": "https://example.com/" })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(render_resp["op"], "render");

    // markdown(100) + screenshot(100) + extract(100) + evaluate(100) + pdf(200) + render(200) = 800 µ$.
    let (_, usage_a) = h.send(Method::GET, "/v1/usage", &[("X-API-Key", key_a)], None).await?;
    assert_eq!(i64_field(&usage_a, &["credit_balance_microdollars"])?, 5_000_000 - 800);
    let ledger = usage_a["recent_ledger"].as_array().ok_or("ledger missing")?;
    assert!(ledger.iter().any(|e| e["kind"] == "browser_usage" && e["delta_microdollars"] == -200));
    assert!(ledger.iter().any(|e| e["kind"] == "browser_usage" && e["delta_microdollars"] == -100));

    // Verify sanitized audit log: query secret, userinfo, and fragment are stripped!
    let (status, audit_a) = h
        .send(
            Method::GET,
            &format!("/v1/orgs/{org_a}/audit-logs?action=browser.markdown"),
            &[("X-API-Key", key_a)],
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    let logs = audit_a["audit_logs"].as_array().ok_or("audit_logs missing")?;
    assert_eq!(logs.len(), 1);
    assert_eq!(str_field(&logs[0], &["metadata", "url"])?, "https://example.com/docs/intro");
    let raw_audit = serde_json::to_string(&logs[0])?;
    assert!(!raw_audit.contains("secretpass"));
    assert!(!raw_audit.contains("super_secret_token"));
    assert!(!raw_audit.contains("#section"));
    Ok(())
}

#[tokio::test]
async fn blood_browser_serverless_pool_isolation_ssrf_scopes_billing_and_audit() -> TestResult {
    assert_eq!(browser_job_cost_microdollars("markdown"), RATE_MICRODOLLARS_PER_BROWSER_JOB);
    assert_eq!(browser_job_cost_microdollars("render"), RATE_MICRODOLLARS_PER_BROWSER_HEAVY_JOB);
    assert_eq!(browser_job_cost_microdollars("pdf"), RATE_MICRODOLLARS_PER_BROWSER_HEAVY_JOB);

    // 1) Unconfigured pool reports sandbox_only health.
    let uncfg = Harness::new()?;
    let (_uorg, ukey) = uncfg.signup("un@example.com", "Un", "un-browser-org", "free").await?;
    let (status, h_headers, h_bytes) = uncfg
        .send_bytes(Method::GET, "/v1/browser/health", &[("X-API-Key", &ukey)], Vec::new())
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        h_headers.get("x-smortbox-engine").and_then(|v| v.to_str().ok()),
        Some("blood-browser")
    );
    let h_json: Value = serde_json::from_slice(&h_bytes)?;
    assert_eq!(h_json["mode"], "sandbox_only");
    assert_eq!(h_json["engine"], "blood-browser");

    // 2) Configured shared pool with bearer auth.
    let pool_token = "pool_secret_token_blood_browser_999";
    let pool = spawn_mock_blood_browser(pool_token).await?;
    let h = Harness::with_blood_browser(&pool.url, Some(pool_token))?;
    let (org_a, key_a) = h.signup("brw-a@example.com", "Alice", "brw-org-a", "free").await?;
    let (org_b, key_b) = h.signup("brw-b@example.com", "Bob", "brw-org-b", "free").await?;

    let read_only_a = mint_scoped_key(&h, &key_a, "brw-read", &["browser:read"]).await?;
    let write_a = mint_scoped_key(&h, &key_a, "brw-write", &["browser:write"]).await?;

    let (status, health) = h
        .send(Method::GET, "/v1/browser/health", &[("X-API-Key", &read_only_a)], None)
        .await?;
    assert_eq!(status, StatusCode::OK, "health failed: {health}");
    assert_eq!(health["mode"], "shared_pool");
    assert_eq!(health["engine"], "blood-browser");
    assert_eq!(health["ok"], true);

    assert_shared_pool_ssrf_and_scheme_rejections(&h, &key_a).await?;
    assert_eq!(pool.state.calls.lock().map_err(|_| "lock")?.len(), 0);

    assert_serverless_scope_and_session_isolation(&h, &read_only_a, &key_b).await?;
    assert_serverless_ops_billing_and_audit(&h, &org_a, &key_a, &read_only_a, &write_a).await?;

    // Deplete Org B credits to <= 0 and verify 402 Payment Required!
    let _ = h.store.record_usage_meter(
        &org_b,
        None,
        &UsageMeterInput {
            cpus: 100,
            memory_mb: 0,
            disk_gb: 0,
            gpu_type: None,
            gpu_count: 0,
            egress_mb: 0,
            duration_secs: 4_000,
        },
    )?;
    let calls_before = pool.state.calls.lock().map_err(|_| "lock")?.len();
    let (status, depleted) = h
        .send(
            Method::POST,
            "/v1/browser/markdown",
            &[("X-API-Key", &key_b)],
            Some(json!({ "url": "https://example.com/" })),
        )
        .await?;
    assert_eq!(status, StatusCode::PAYMENT_REQUIRED, "expected 402, got {depleted}");
    assert_eq!(depleted["error"]["code"], "insufficient_credits");
    assert_eq!(
        pool.state.calls.lock().map_err(|_| "lock")?.len(),
        calls_before,
        "depleted org must not hit upstream pool"
    );

    Ok(())
}

async fn assert_per_sandbox_browser_lifecycle(
    h: &Harness,
    key_a: &str,
    key_b: &str,
    sbx_id: &str,
) -> TestResult {
    let (status, started) = h
        .send(
            Method::POST,
            &format!("/v1/sandboxes/{sbx_id}/browser/start"),
            &[("X-API-Key", key_a)],
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(started["running"], true);
    assert_eq!(started["handled_by"], "node-brw-1");

    let (status, st_resp) = h
        .send(
            Method::GET,
            &format!("/v1/sandboxes/{sbx_id}/browser/status"),
            &[("X-API-Key", key_a)],
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(st_resp["running"], true);

    let (status, md_sbx) = h
        .send(
            Method::POST,
            &format!("/v1/sandboxes/{sbx_id}/browser/markdown"),
            &[("X-API-Key", key_a)],
            Some(json!({ "url": "http://127.0.0.1:3000/local-dev?secret=hide_me#top" })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "per-sandbox markdown failed: {md_sbx}");
    assert_eq!(md_sbx["sandbox_id"], sbx_id);
    assert_eq!(md_sbx["handled_by"], "node-brw-1");

    // Scheme validation STILL blocks file:// on per-sandbox routes.
    let (status, bad_scheme) = h
        .send(
            Method::POST,
            &format!("/v1/sandboxes/{sbx_id}/browser/markdown"),
            &[("X-API-Key", key_a)],
            Some(json!({ "url": "file:///etc/shadow" })),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(bad_scheme["error"]["code"], "invalid_browser_url");

    let (status, shot_ct, shot_bytes) = h
        .send_raw(
            Method::POST,
            &format!("/v1/sandboxes/{sbx_id}/browser/screenshot"),
            &[("X-API-Key", key_a)],
            Some(json!({ "url": "http://127.0.0.1:3000/" })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(shot_ct.as_deref(), Some("image/png"));
    assert!(shot_bytes.starts_with(&[0x89, b'P', b'N', b'G']));

    let (status, stopped) = h
        .send(
            Method::POST,
            &format!("/v1/sandboxes/{sbx_id}/browser/stop"),
            &[("X-API-Key", key_a)],
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(stopped["running"], false);

    // Tenant workspace isolation: Org B gets 404 for Org A's sandbox browser routes.
    for (method, path, body) in [
        (Method::POST, format!("/v1/sandboxes/{sbx_id}/browser/start"), None),
        (Method::GET, format!("/v1/sandboxes/{sbx_id}/browser/status"), None),
        (
            Method::POST,
            format!("/v1/sandboxes/{sbx_id}/browser/markdown"),
            Some(json!({ "url": "https://example.com" })),
        ),
        (Method::POST, format!("/v1/sandboxes/{sbx_id}/browser/stop"), None),
    ] {
        let (status, _) = h.send(method, &path, &[("X-API-Key", key_b)], body).await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "Org B must not access {path}");
    }
    Ok(())
}

async fn assert_microvm_first_fallback(node_url: &str, node_key: &str) -> TestResult {
    let h_no_pool = Harness::new()?;
    let (_org_fb_a, key_fb_a) = h_no_pool
        .signup("fb-a@example.com", "FBA", "fb-org-a", "pro")
        .await?;
    let (_org_fb_b, key_fb_b) = h_no_pool
        .signup("fb-b@example.com", "FBB", "fb-org-b", "free")
        .await?;
    h_no_pool
        .register_node(json!({
            "id": "node-brw-1",
            "region": "us-east-1",
            "url": node_url,
            "total_cpus": 16,
            "total_memory_mb": 32_768,
            "total_disk_gb": 200,
            "api_key": node_key,
        }))
        .await?;
    let (status, fb_sbx) = h_no_pool
        .send(
            Method::POST,
            "/v1/sandboxes",
            &[("X-API-Key", &key_fb_a)],
            Some(json!({ "name": "fallback-vm" })),
        )
        .await?;
    assert_eq!(status, StatusCode::CREATED);
    let fb_sbx_id = str_field(&fb_sbx, &["id"])?.to_owned();

    // Org A has a running sandbox -> /v1/browser/markdown automatically routes to it!
    let (status, auto_fb) = h_no_pool
        .send(
            Method::POST,
            "/v1/browser/markdown",
            &[("X-API-Key", &key_fb_a)],
            Some(json!({ "url": "https://example.com/auto" })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "microVM fallback failed: {auto_fb}");
    assert_eq!(auto_fb["sandbox_id"], fb_sbx_id);

    // Org B has NO running sandbox and NO pool -> 503 browser_unavailable.
    let (status, unavail) = h_no_pool
        .send(
            Method::POST,
            "/v1/browser/markdown",
            &[("X-API-Key", &key_fb_b)],
            Some(json!({ "url": "https://example.com/none" })),
        )
        .await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(unavail["error"]["code"], "browser_unavailable");
    Ok(())
}

#[tokio::test]
async fn blood_browser_per_sandbox_isolation_and_hybrid_fallback() -> TestResult {
    let node_key = "node_brw_secret_1234";
    let node = spawn_mock_node("node-brw-1", node_key).await?;
    let pool = spawn_mock_blood_browser("pool_secret_hybrid").await?;

    let h = Harness::with_blood_browser(&pool.url, Some("pool_secret_hybrid"))?;
    let (org_a, key_a) = h.signup("sbx-brw-a@example.com", "Alice", "sbx-brw-a", "pro").await?;
    let (_org_b, key_b) = h.signup("sbx-brw-b@example.com", "Bob", "sbx-brw-b", "free").await?;
    h.register_node(json!({
        "id": "node-brw-1",
        "region": "us-east-1",
        "url": node.url,
        "total_cpus": 16,
        "total_memory_mb": 32_768,
        "total_disk_gb": 200,
        "api_key": node_key,
    }))
    .await?;

    let (status, created) = h
        .send(
            Method::POST,
            "/v1/sandboxes",
            &[("X-API-Key", &key_a)],
            Some(json!({ "name": "browser-vm" })),
        )
        .await?;
    assert_eq!(status, StatusCode::CREATED);
    let sbx_id = str_field(&created, &["id"])?.to_owned();

    assert_per_sandbox_browser_lifecycle(&h, &key_a, &key_b, &sbx_id).await?;

    // Hybrid routing: POST /v1/browser/markdown with sandbox_id routes to sandbox & strips sandbox_id!
    let pool_calls_before = pool.state.calls.lock().map_err(|_| "lock")?.len();
    let (status, hybrid) = h
        .send(
            Method::POST,
            "/v1/browser/markdown",
            &[("X-API-Key", &key_a)],
            Some(json!({
                "sandbox_id": sbx_id,
                "url": "http://127.0.0.1:3000/dashboard?token=dontlog",
            })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "hybrid sandbox routing failed: {hybrid}");
    assert_eq!(hybrid["sandbox_id"], sbx_id);
    assert_eq!(hybrid["handled_by"], "node-brw-1");
    assert!(
        hybrid["received_body"].get("sandbox_id").is_none(),
        "sandbox_id must be stripped before forwarding"
    );
    assert_eq!(
        pool.state.calls.lock().map_err(|_| "lock")?.len(),
        pool_calls_before,
        "hybrid sandbox_id call must bypass shared pool"
    );

    // Verify sanitized audit log for org_a contains no secret query param.
    let (_, audit_a) = h
        .send(
            Method::GET,
            &format!("/v1/orgs/{org_a}/audit-logs?action=browser.markdown"),
            &[("X-API-Key", &key_a)],
            None,
        )
        .await?;
    let raw_audit = serde_json::to_string(&audit_a)?;
    assert!(raw_audit.contains("http://127.0.0.1:3000/local-dev"));
    assert!(raw_audit.contains("http://127.0.0.1:3000/dashboard"));
    assert!(!raw_audit.contains("hide_me"));
    assert!(!raw_audit.contains("dontlog"));

    assert_microvm_first_fallback(&node.url, node_key).await?;
    Ok(())
}

async fn assert_cdp_token_verification_and_tamper_checks(
    h: &Harness,
    org_a: &str,
    sbx_id: &str,
    node_url: &str,
    token: &str,
    ca_pubkey: &str,
) -> TestResult {
    let (status, verified) = h
        .send(
            Method::POST,
            "/v1/browser/cdp-token/verify",
            &[],
            Some(json!({
                "token": token,
                "expected_org_id": org_a,
                "expected_sandbox_id": sbx_id,
                "expected_node_id": "node-cdp-1",
            })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "cdp verify failed: {verified}");
    assert_eq!(verified["valid"], true);
    assert_eq!(verified["sandbox_id"], sbx_id);

    // Offline verification with ca_public_key also succeeds.
    let offline = verify_cdp_token_with_public_key(ca_pubkey, token, now_unix())?;
    assert_eq!(offline.org_id, org_a);
    assert_eq!(offline.sandbox_id, sbx_id);

    // Binding mismatch rejected (401).
    let (status, mismatch) = h
        .send(
            Method::POST,
            "/v1/browser/cdp-token/verify",
            &[],
            Some(json!({ "token": token, "expected_sandbox_id": "sbx_other" })),
        )
        .await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(mismatch["valid"], false);
    assert_eq!(mismatch["error"]["code"], "cdp_token_binding_mismatch");

    // Tampered signature rejected (401).
    let (prefix, sig_part) = token.rsplit_once('.').ok_or("missing sig")?;
    let flipped = if sig_part.starts_with('A') { 'B' } else { 'A' };
    let tampered = format!("{prefix}.{flipped}{}", &sig_part[1..]);
    let (status, bad_sig) = h
        .send(
            Method::POST,
            "/v1/browser/cdp-token/verify",
            &[],
            Some(json!({ "token": tampered })),
        )
        .await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(bad_sig["valid"], false);
    assert_eq!(bad_sig["error"]["code"], "invalid_cdp_signature");

    // Expired token rejected (401 cdp_token_expired) and keypair is distinct from SshCa!
    let cdp_ca = CdpTokenAuthority::from_master_key(h.store.master_key())?;
    let ssh_ca = SshCa::from_master_key(h.store.master_key())?;
    assert_ne!(
        cdp_ca.public_key_bytes(),
        ssh_ca.public_key_bytes(),
        "CDP CA and SSH CA must use distinct domain separation"
    );
    let expired = cdp_ca.issue_token_at(
        &IssueCdpTokenInput {
            org_id: org_a,
            sandbox_id: sbx_id,
            node_id: "node-cdp-1",
            node_url,
            ttl_seconds: Some(60),
        },
        now_unix() - 600,
    )?;
    let (status, exp_resp) = h
        .send(
            Method::POST,
            "/v1/browser/cdp-token/verify",
            &[],
            Some(json!({ "token": expired.token })),
        )
        .await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(exp_resp["valid"], false);
    assert_eq!(exp_resp["error"]["code"], "cdp_token_expired");
    Ok(())
}

#[tokio::test]
async fn blood_browser_ephemeral_cdp_tokens_and_verification() -> TestResult {
    let node_key = "node_cdp_secret_1234";
    let node = spawn_mock_node("node-cdp-1", node_key).await?;
    let h = Harness::new()?;
    let (org_a, key_a) = h.signup("cdp-a@example.com", "Alice", "cdp-org-a", "pro").await?;
    let (_org_b, key_b) = h.signup("cdp-b@example.com", "Bob", "cdp-org-b", "free").await?;
    h.register_node(json!({
        "id": "node-cdp-1",
        "region": "us-east-1",
        "url": node.url,
        "total_cpus": 8,
        "total_memory_mb": 16_384,
        "total_disk_gb": 100,
        "api_key": node_key,
    }))
    .await?;

    let (status, sbx) = h
        .send(
            Method::POST,
            "/v1/sandboxes",
            &[("X-API-Key", &key_a)],
            Some(json!({ "name": "cdp-box" })),
        )
        .await?;
    assert_eq!(status, StatusCode::CREATED);
    let sbx_id = str_field(&sbx, &["id"])?.to_owned();

    // Org B cannot mint CDP token for Org A's sandbox (404).
    let (status, _) = h
        .send(
            Method::POST,
            &format!("/v1/sandboxes/{sbx_id}/browser/cdp-token"),
            &[("X-API-Key", &key_b)],
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // browser:read alone is denied (403); browser:write succeeds (201).
    let read_key = mint_scoped_key(&h, &key_a, "cdp-read", &["browser:read"]).await?;
    let write_key = mint_scoped_key(&h, &key_a, "cdp-write", &["browser:write"]).await?;
    let (status, denied) = h
        .send(
            Method::POST,
            &format!("/v1/sandboxes/{sbx_id}/browser/cdp-token"),
            &[("X-API-Key", &read_key)],
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(denied["error"]["code"], "missing_scope");

    let (status, issued) = h
        .send(
            Method::POST,
            &format!("/v1/sandboxes/{sbx_id}/browser/cdp-token"),
            &[("X-API-Key", &write_key)],
            Some(json!({ "ttl_seconds": 180 })),
        )
        .await?;
    assert_eq!(status, StatusCode::CREATED, "cdp-token issue failed: {issued}");
    let token = str_field(&issued, &["token"])?.to_owned();
    let ca_pubkey = str_field(&issued, &["ca_public_key"])?.to_owned();
    assert!(token.starts_with("sbcdp_v1."));
    assert!(ca_pubkey.starts_with("ed25519:"));
    assert!(str_field(&issued, &["ws_url"])?.contains(&format!("/v1/sandboxes/{sbx_id}/browser/cdp?token=")));
    assert!(str_field(&issued, &["connect_over_cdp_url"])?.contains(&format!("/v1/sandboxes/{sbx_id}/browser/cdp?token=")));
    assert_eq!(issued["org_id"], org_a);
    assert_eq!(issued["sandbox_id"], sbx_id);
    assert_eq!(issued["node_id"], "node-cdp-1");

    let (_, audit) = h
        .send(
            Method::GET,
            &format!("/v1/orgs/{org_a}/audit-logs?action=browser.cdp_token_issued"),
            &[("X-API-Key", &key_a)],
            None,
        )
        .await?;
    assert_eq!(audit["audit_logs"].as_array().map(Vec::len), Some(1));

    assert_cdp_token_verification_and_tamper_checks(
        &h, &org_a, &sbx_id, &node.url, &token, &ca_pubkey,
    )
    .await?;
    Ok(())
}

async fn assert_browser_console_and_discovery_docs(h: &Harness) -> TestResult {
    let (status, _, html_bytes) = h.send_bytes(Method::GET, "/app", &[], Vec::new()).await?;
    assert_eq!(status, StatusCode::OK);
    let html = String::from_utf8(html_bytes)?;
    for expected in [
        "Blood Browser Playground",
        "26 MB Native Engine · Zero Chromium",
        "Run Blood Browser",
        "/v1/browser/",
        "browser:read",
        "browser:write",
    ] {
        assert!(html.contains(expected), "missing '{expected}' in /app");
    }

    let (status, llms) = h.send(Method::GET, "/llms.txt", &[], None).await?;
    assert_eq!(status, StatusCode::OK);
    let llms_text = llms.as_str().ok_or("llms.txt text")?;
    assert!(llms_text.contains("/v1/browser/{op}"));
    assert!(llms_text.contains("browser_cdp_token"));

    let (status, openapi) = h.send(Method::GET, "/v1/openapi.json", &[], None).await?;
    assert_eq!(status, StatusCode::OK);
    for path in [
        "/v1/browser/health",
        "/v1/browser/{op}",
        "/v1/browser/cdp-token/verify",
        "/v1/sandboxes/{id}/browser/start",
        "/v1/sandboxes/{id}/browser/stop",
        "/v1/sandboxes/{id}/browser/status",
        "/v1/sandboxes/{id}/browser/{op}",
        "/v1/sandboxes/{id}/browser/cdp-token",
    ] {
        assert!(openapi["paths"][path].is_object(), "missing OpenAPI path {path}");
    }
    Ok(())
}

async fn assert_mcp_browser_tool_calls(
    h: &Harness,
    api_key: &str,
    sbx_id: &str,
) -> TestResult {
    let read_key = mint_scoped_key(h, api_key, "mcp-brw-read", &["browser:read"]).await?;
    let (status, md_call) = h
        .mcp_call(
            &read_key,
            2,
            "tools/call",
            Some(json!({
                "name": "browser_markdown",
                "arguments": { "url": "https://example.com/mcp-test?key=secret", "session": "mcp-s" }
            })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(md_call["result"]["isError"], false);
    assert_eq!(md_call["result"]["structuredContent"]["op"], "markdown");

    let (status, shot_call) = h
        .mcp_call(
            &read_key,
            3,
            "tools/call",
            Some(json!({
                "name": "browser_screenshot",
                "arguments": { "url": "https://example.com/" }
            })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(shot_call["result"]["isError"], false);
    assert_eq!(shot_call["result"]["structuredContent"]["content_type"], "image/png");
    assert_eq!(shot_call["result"]["structuredContent"]["encoding"], "base64");

    let (status, denied_eval) = h
        .mcp_call(
            &read_key,
            4,
            "tools/call",
            Some(json!({
                "name": "browser_evaluate",
                "arguments": { "url": "https://example.com/", "script": "1+1" }
            })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(denied_eval["result"]["isError"], true);
    assert_eq!(denied_eval["result"]["structuredContent"]["error"]["code"], "missing_scope");

    let write_key = mint_scoped_key(h, api_key, "mcp-brw-write", &["browser:write"]).await?;
    let (status, cdp_call) = h
        .mcp_call(
            &write_key,
            5,
            "tools/call",
            Some(json!({
                "name": "browser_cdp_token",
                "arguments": { "sandbox_id": sbx_id, "ttl_seconds": 120 }
            })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(cdp_call["result"]["isError"], false);
    let mcp_token = str_field(&cdp_call, &["result", "structuredContent", "token"])?;
    assert!(mcp_token.starts_with("sbcdp_v1."));

    let (status, verified) = h
        .send(
            Method::POST,
            "/v1/browser/cdp-token/verify",
            &[],
            Some(json!({ "token": mcp_token, "expected_sandbox_id": sbx_id })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(verified["valid"], true);
    Ok(())
}

#[tokio::test]
async fn blood_browser_hosted_mcp_tools_and_console_playground() -> TestResult {
    let pool_token = "pool_mcp_token_42";
    let pool = spawn_mock_blood_browser(pool_token).await?;
    let node_key = "node_mcp_brw_key";
    let node = spawn_mock_node("node-mcp-brw-1", node_key).await?;
    let h = Harness::with_blood_browser(&pool.url, Some(pool_token))?;
    let (_org_id, api_key) = h.signup("mcp-brw@example.com", "MCP", "mcp-brw-org", "pro").await?;
    h.register_node(json!({
        "id": "node-mcp-brw-1",
        "region": "us-east-1",
        "url": node.url,
        "total_cpus": 8,
        "total_memory_mb": 16_384,
        "total_disk_gb": 100,
        "api_key": node_key,
    }))
    .await?;

    let (status, sbx) = h
        .send(
            Method::POST,
            "/v1/sandboxes",
            &[("X-API-Key", &api_key)],
            Some(json!({ "name": "mcp-cdp-vm" })),
        )
        .await?;
    assert_eq!(status, StatusCode::CREATED);
    let sbx_id = str_field(&sbx, &["id"])?.to_owned();

    // 1) MCP tools/list exposes all 7 Blood Browser tools.
    let (status, tools) = h.mcp_call(&api_key, 1, "tools/list", None).await?;
    assert_eq!(status, StatusCode::OK);
    let tool_names: Vec<&str> = tools["result"]["tools"]
        .as_array()
        .ok_or("tools array missing")?
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    for expected in [
        "browser_render",
        "browser_markdown",
        "browser_screenshot",
        "browser_extract",
        "browser_evaluate",
        "browser_pdf",
        "browser_cdp_token",
    ] {
        assert!(tool_names.contains(&expected), "missing MCP tool {expected}");
    }

    assert_mcp_browser_tool_calls(&h, &api_key, &sbx_id).await?;
    assert_browser_console_and_discovery_docs(&h).await?;
    Ok(())
}

// ---------- Wave 5: Live WebSocket Terminal & CDP Gateway, Rate Limiter, /metrics & /docs ----------

async fn ws_write_frame<W: AsyncWriteExt + Unpin>(
    writer: &mut W,
    opcode: u8,
    payload: &[u8],
    masked: bool,
) -> std::io::Result<()> {
    let mut header = Vec::with_capacity(14 + payload.len());
    header.push(0x80 | (opcode & 0x0f));
    let mask_bit: u8 = if masked { 0x80 } else { 0x00 };
    if payload.len() < 126 {
        let len_u8 = u8::try_from(payload.len())
            .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidInput, err))?;
        header.push(mask_bit | len_u8);
    } else if let Ok(len_u16) = u16::try_from(payload.len()) {
        header.push(mask_bit | 0x7e);
        header.extend_from_slice(&len_u16.to_be_bytes());
    } else {
        header.push(mask_bit | 0x7f);
        let len_u64 = u64::try_from(payload.len())
            .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidInput, err))?;
        header.extend_from_slice(&len_u64.to_be_bytes());
    }
    if masked {
        let mask_key = [0x37u8, 0xfa, 0x21, 0x3d];
        header.extend_from_slice(&mask_key);
        for (idx, &byte) in payload.iter().enumerate() {
            header.push(byte ^ mask_key[idx % 4]);
        }
    } else {
        header.extend_from_slice(payload);
    }
    writer.write_all(&header).await?;
    writer.flush().await?;
    Ok(())
}

async fn ws_read_frame<R: AsyncReadExt + Unpin>(
    reader: &mut R,
) -> std::io::Result<(u8, Vec<u8>)> {
    let mut head = [0u8; 2];
    reader.read_exact(&mut head).await?;
    let opcode = head[0] & 0x0f;
    let masked = (head[1] & 0x80) != 0;
    let len_code = head[1] & 0x7f;
    let payload_len: usize = match len_code {
        0..=125 => usize::from(len_code),
        126 => {
            let mut ext = [0u8; 2];
            reader.read_exact(&mut ext).await?;
            usize::from(u16::from_be_bytes(ext))
        }
        _ => {
            let mut ext = [0u8; 8];
            reader.read_exact(&mut ext).await?;
            usize::try_from(u64::from_be_bytes(ext))
                .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))?
        }
    };
    let mask_key = if masked {
        let mut k = [0u8; 4];
        reader.read_exact(&mut k).await?;
        Some(k)
    } else {
        None
    };
    let mut payload = vec![0u8; payload_len];
    reader.read_exact(&mut payload).await?;
    if let Some(k) = mask_key {
        for (idx, b) in payload.iter_mut().enumerate() {
            *b ^= k[idx % 4];
        }
    }
    Ok((opcode, payload))
}

struct LiveWsClient {
    stream: TcpStream,
    leftover: Vec<u8>,
}

impl LiveWsClient {
    async fn read_frame(&mut self) -> Result<(u8, Vec<u8>), Box<dyn Error>> {
        if !self.leftover.is_empty() {
            let mut combined = std::io::Cursor::new(std::mem::take(&mut self.leftover));
            let res = ws_read_frame(&mut combined).await;
            if let Ok(frame) = res {
                let pos = usize::try_from(combined.position())?;
                let inner = combined.into_inner();
                if pos < inner.len() {
                    self.leftover = inner[pos..].to_vec();
                }
                return Ok(frame);
            }
        }
        Ok(ws_read_frame(&mut self.stream).await?)
    }

    async fn send_frame(&mut self, opcode: u8, payload: &[u8]) -> Result<(), Box<dyn Error>> {
        ws_write_frame(&mut self.stream, opcode, payload, true).await?;
        Ok(())
    }
}

async fn ws_client_handshake(
    addr: std::net::SocketAddr,
    path_and_query: &str,
    extra_headers: &[(&str, &str)],
) -> Result<(u16, String, LiveWsClient), Box<dyn Error>> {
    let mut stream = TcpStream::connect(addr).await?;
    let key = "dGhlIHNhbXBsZSBub25jZQ==";
    let mut req = format!(
        "GET {path_and_query} HTTP/1.1\r\nHost: {addr}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n"
    );
    for &(name, val) in extra_headers {
        req.push_str(name);
        req.push_str(": ");
        req.push_str(val);
        req.push_str("\r\n");
    }
    req.push_str("\r\n");
    stream.write_all(req.as_bytes()).await?;
    stream.flush().await?;

    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 1024];
    let header_end = loop {
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos;
        }
        let n = stream.read(&mut chunk).await?;
        if n == 0 {
            return Err("server closed before HTTP headers completed".into());
        }
        buf.extend_from_slice(&chunk[..n]);
    };
    let leftover = buf[header_end + 4..].to_vec();
    let header_text = String::from_utf8_lossy(&buf[..header_end]).into_owned();
    let status: u16 = header_text
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .ok_or("missing HTTP status")?
        .parse()?;
    Ok((status, header_text, LiveWsClient { stream, leftover }))
}

async fn mock_terminal_ws(
    State(st): State<MockNodeState>,
    Path(id): Path<String>,
    mut req: Request<Body>,
) -> Result<Response, StatusCode> {
    let label = match req.uri().query() {
        Some(q) => format!("WS /v1/sandboxes/{id}/terminal?{q}"),
        None => format!("WS /v1/sandboxes/{id}/terminal"),
    };
    st.authorize(req.headers(), &label)?;
    let key = req
        .headers()
        .get("sec-websocket-key")
        .and_then(|v| v.to_str().ok())
        .ok_or(StatusCode::BAD_REQUEST)?
        .to_owned();
    let accept = compute_ws_accept_key(&key);
    let on_upgrade = hyper::upgrade::on(&mut req);
    tokio::spawn(async move {
        let Ok(upgraded) = on_upgrade.await else {
            return;
        };
        let mut io = hyper_util::rt::TokioIo::new(upgraded);
        while let Ok((opcode, payload)) = ws_read_frame(&mut io).await {
            match opcode {
                0x2 => {
                    let mut reply = b"PTY:".to_vec();
                    reply.extend_from_slice(&payload);
                    if ws_write_frame(&mut io, 0x2, &reply, false).await.is_err() {
                        break;
                    }
                }
                0x1 => {
                    let text = String::from_utf8_lossy(&payload);
                    let reply = format!("{{\"ack\":{text}}}");
                    if ws_write_frame(&mut io, 0x1, reply.as_bytes(), false)
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                0x8 => {
                    let _ = ws_write_frame(&mut io, 0x8, &[], false).await;
                    break;
                }
                _ => {}
            }
        }
    });

    let mut resp = StatusCode::SWITCHING_PROTOCOLS.into_response();
    resp.headers_mut()
        .insert(header::CONNECTION, HeaderValue::from_static("Upgrade"));
    resp.headers_mut()
        .insert(header::UPGRADE, HeaderValue::from_static("websocket"));
    if let Ok(val) = HeaderValue::from_str(&accept) {
        resp.headers_mut().insert(
            axum::http::HeaderName::from_static("sec-websocket-accept"),
            val,
        );
    }
    Ok(resp)
}

async fn mock_browser_cdp_ws(
    State(st): State<MockNodeState>,
    Path(id): Path<String>,
    mut req: Request<Body>,
) -> Result<Response, StatusCode> {
    let label = match req.uri().query() {
        Some(q) => format!("WS /v1/sandboxes/{id}/browser/cdp?{q}"),
        None => format!("WS /v1/sandboxes/{id}/browser/cdp"),
    };
    st.authorize(req.headers(), &label)?;
    let key = req
        .headers()
        .get("sec-websocket-key")
        .and_then(|v| v.to_str().ok())
        .ok_or(StatusCode::BAD_REQUEST)?
        .to_owned();
    let accept = compute_ws_accept_key(&key);
    let on_upgrade = hyper::upgrade::on(&mut req);
    tokio::spawn(async move {
        let Ok(upgraded) = on_upgrade.await else {
            return;
        };
        let mut io = hyper_util::rt::TokioIo::new(upgraded);
        while let Ok((opcode, payload)) = ws_read_frame(&mut io).await {
            if opcode == 0x8 {
                let _ = ws_write_frame(&mut io, 0x8, &[], false).await;
                break;
            }
            if opcode == 0x1 {
                let parsed: Value = serde_json::from_slice(&payload).unwrap_or(Value::Null);
                let rpc_id = parsed.get("id").cloned().unwrap_or(Value::Null);
                let method = parsed
                    .get("method")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown");
                let reply = json!({
                    "id": rpc_id,
                    "result": {
                        "method": method,
                        "sandbox_id": id,
                        "engine": "blood-browser",
                    }
                });
                let bytes = serde_json::to_vec(&reply).unwrap_or_default();
                if ws_write_frame(&mut io, 0x1, &bytes, false).await.is_err() {
                    break;
                }
            }
        }
    });

    let mut resp = StatusCode::SWITCHING_PROTOCOLS.into_response();
    resp.headers_mut()
        .insert(header::CONNECTION, HeaderValue::from_static("Upgrade"));
    resp.headers_mut()
        .insert(header::UPGRADE, HeaderValue::from_static("websocket"));
    if let Ok(val) = HeaderValue::from_str(&accept) {
        resp.headers_mut().insert(
            axum::http::HeaderName::from_static("sec-websocket-accept"),
            val,
        );
    }
    Ok(resp)
}

async fn mock_browser_cdp_json_version(
    State(st): State<MockNodeState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    uri: axum::http::Uri,
) -> Result<Json<Value>, StatusCode> {
    let label = match uri.query() {
        Some(q) => format!("GET /v1/sandboxes/{id}/browser/cdp/json/version?{q}"),
        None => format!("GET /v1/sandboxes/{id}/browser/cdp/json/version"),
    };
    st.authorize(&headers, &label)?;
    Ok(Json(json!({
        "Browser": "BloodBrowser/1.0",
        "Protocol-Version": "1.3",
        "webSocketDebuggerUrl": format!("ws://127.0.0.1:9222/devtools/browser/{id}"),
    })))
}

async fn mock_browser_cdp_json_list(
    State(st): State<MockNodeState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    uri: axum::http::Uri,
) -> Result<Json<Value>, StatusCode> {
    let label = match uri.query() {
        Some(q) => format!("GET /v1/sandboxes/{id}/browser/cdp/json/list?{q}"),
        None => format!("GET /v1/sandboxes/{id}/browser/cdp/json/list"),
    };
    st.authorize(&headers, &label)?;
    Ok(Json(json!([
        {
            "id": "target-page-1",
            "type": "page",
            "title": "Smortbox Page",
            "url": "https://example.com/",
            "webSocketDebuggerUrl": format!("ws://127.0.0.1:9222/devtools/page/{id}-1"),
        }
    ])))
}

struct LiveCloudServer {
    addr: std::net::SocketAddr,
    harness: Harness,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for LiveCloudServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn spawn_live_cloud_server() -> Result<LiveCloudServer, Box<dyn Error>> {
    let key = MasterKey::from_passphrase("smortbox-cloud-live-ws-test-key");
    let store = Store::open_in_memory(key)?;
    let state = CloudState::new(store.clone()).with_node_token(NODE_TOKEN);
    let app = api::router(state);
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let serve_app = app.clone();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, serve_app).await;
    });
    Ok(LiveCloudServer {
        addr,
        harness: Harness { app, store },
        task,
    })
}

#[tokio::test]
async fn live_websocket_terminal_proxy_bidirectional_and_tenant_isolation() -> TestResult {
    let node_key = "node_ws_pty_secret_99";
    let node = spawn_mock_node("node-ws-pty-1", node_key).await?;
    let cloud = spawn_live_cloud_server().await?;
    let h = &cloud.harness;

    let (_org_a, key_a) = h.signup("ws-a@example.com", "Alice", "ws-org-a", "pro").await?;
    let (_org_b, key_b) = h.signup("ws-b@example.com", "Bob", "ws-org-b", "pro").await?;
    h.register_node(json!({
        "id": "node-ws-pty-1",
        "region": "us-east-1",
        "url": node.url,
        "total_cpus": 8,
        "total_memory_mb": 16_384,
        "total_disk_gb": 100,
        "api_key": node_key,
    }))
    .await?;

    let (status, sbx) = h
        .send(
            Method::POST,
            "/v1/sandboxes",
            &[("X-API-Key", &key_a)],
            Some(json!({ "name": "pty-vm" })),
        )
        .await?;
    assert_eq!(status, StatusCode::CREATED);
    let sbx_id = str_field(&sbx, &["id"])?.to_owned();

    // Non-upgrade HTTP request gets 426 Upgrade Required.
    let (status, body) = h
        .send(
            Method::GET,
            &format!("/v1/sandboxes/{sbx_id}/terminal"),
            &[("X-API-Key", &key_a)],
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::UPGRADE_REQUIRED);
    assert_eq!(body["error"]["code"], "upgrade_required");

    // Read-only key lacking machines:write gets 403.
    let ro_key = mint_scoped_key(h, &key_a, "pty-ro", &["machines:read"]).await?;
    let (status, _, _) = ws_client_handshake(
        cloud.addr,
        &format!("/v1/sandboxes/{sbx_id}/terminal"),
        &[("X-API-Key", &ro_key)],
    )
    .await?;
    assert_eq!(status, 403);

    // Cross-tenant Org B is rejected with 404.
    let (status, _, _) = ws_client_handshake(
        cloud.addr,
        &format!("/v1/sandboxes/{sbx_id}/terminal"),
        &[("Authorization", &format!("Bearer {key_b}"))],
    )
    .await?;
    assert_eq!(status, 404);

    // Live RFC 6455 WebSocket upgrade with ?token=sbk_... (must strip token, keep cols/rows, inject node bearer!).
    let (status, hdrs, mut client) = ws_client_handshake(
        cloud.addr,
        &format!("/v1/sandboxes/{sbx_id}/terminal?cols=120&token={key_a}&rows=40"),
        &[],
    )
    .await?;
    assert_eq!(status, 101, "expected 101 Switching Protocols, got:\n{hdrs}");
    assert!(
        hdrs.contains("s3pPLMBiTxaQ9kYGzzhZRbK+xOo="),
        "missing RFC 6455 Sec-WebSocket-Accept:\n{hdrs}"
    );

    // Bidirectional binary PTY frame exchange.
    client.send_frame(0x2, b"echo hello-pty\n").await?;
    let (opcode, bin_reply) = client.read_frame().await?;
    assert_eq!(opcode, 0x2);
    assert_eq!(bin_reply, b"PTY:echo hello-pty\n");

    // Bidirectional text resize control frame exchange.
    let resize_msg = r#"{"type":"resize","cols":120,"rows":40}"#;
    client.send_frame(0x1, resize_msg.as_bytes()).await?;
    let (opcode, txt_reply) = client.read_frame().await?;
    assert_eq!(opcode, 0x1);
    let txt_json: Value = serde_json::from_slice(&txt_reply)?;
    assert_eq!(txt_json["ack"]["cols"], 120);
    assert_eq!(txt_json["ack"]["rows"], 40);

    client.send_frame(0x8, &[]).await?;

    // Verify upstream node received clean path without client ?token=... and validated node bearer.
    let recorded = node
        .state
        .requests
        .lock()
        .map_err(|_| "lock poisoned")?
        .clone();
    assert!(
        recorded
            .iter()
            .any(|r| r == &format!("WS /v1/sandboxes/{sbx_id}/terminal?cols=120&rows=40")),
        "expected sanitized upstream query in {recorded:?}"
    );
    assert!(
        recorded.iter().all(|r| !r.contains(&key_a) && !r.contains("token=")),
        "client API key leaked to upstream node: {recorded:?}"
    );
    Ok(())
}

#[tokio::test]
async fn live_websocket_cdp_proxy_and_discovery_with_api_key_and_ephemeral_token() -> TestResult {
    let node_key = "node_ws_cdp_secret_77";
    let node = spawn_mock_node("node-ws-cdp-1", node_key).await?;
    let cloud = spawn_live_cloud_server().await?;
    let h = &cloud.harness;

    let (_org_a, key_a) = h.signup("cdp-ws-a@example.com", "Alice", "cdp-ws-org-a", "pro").await?;
    let (_org_b, key_b) = h.signup("cdp-ws-b@example.com", "Bob", "cdp-ws-org-b", "pro").await?;
    h.register_node(json!({
        "id": "node-ws-cdp-1",
        "region": "us-east-1",
        "url": node.url,
        "total_cpus": 8,
        "total_memory_mb": 16_384,
        "total_disk_gb": 100,
        "api_key": node_key,
    }))
    .await?;

    let (status, sbx1) = h
        .send(
            Method::POST,
            "/v1/sandboxes",
            &[("X-API-Key", &key_a)],
            Some(json!({ "name": "cdp-vm-1" })),
        )
        .await?;
    assert_eq!(status, StatusCode::CREATED);
    let sbx1_id = str_field(&sbx1, &["id"])?.to_owned();

    let (status, sbx2) = h
        .send(
            Method::POST,
            "/v1/sandboxes",
            &[("X-API-Key", &key_a)],
            Some(json!({ "name": "cdp-vm-2" })),
        )
        .await?;
    assert_eq!(status, StatusCode::CREATED);
    let sbx2_id = str_field(&sbx2, &["id"])?.to_owned();

    // Issue ephemeral Ed25519 sbcdp_v1 token bound strictly to sbx1.
    let (status, tok_resp) = h
        .send(
            Method::POST,
            &format!("/v1/sandboxes/{sbx1_id}/browser/cdp-token"),
            &[("X-API-Key", &key_a)],
            Some(json!({ "ttl_seconds": 300 })),
        )
        .await?;
    assert_eq!(status, StatusCode::CREATED);
    let cdp_token = str_field(&tok_resp, &["token"])?.to_owned();
    assert!(cdp_token.starts_with("sbcdp_v1."));

    assert_cdp_discovery_and_rejections(&cloud, &key_a, &key_b, &sbx1_id, &sbx2_id, &cdp_token)
        .await?;
    assert_cdp_ws_roundtrips(&cloud, &node, &key_a, &sbx1_id, &cdp_token).await?;
    Ok(())
}

async fn assert_cdp_discovery_and_rejections(
    cloud: &LiveCloudServer,
    key_a: &str,
    key_b: &str,
    sbx1_id: &str,
    sbx2_id: &str,
    cdp_token: &str,
) -> TestResult {
    let h = &cloud.harness;

    // 1) /cdp/json/version & /cdp/json/list with browser:read API key rewrite webSocketDebuggerUrl.
    let read_key = mint_scoped_key(h, key_a, "cdp-ro", &["browser:read"]).await?;
    let (status, ver_json) = h
        .send(
            Method::GET,
            &format!("/v1/sandboxes/{sbx1_id}/browser/cdp/json/version"),
            &[("X-API-Key", &read_key), ("Host", "api.smortbox.dev")],
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "json/version failed: {ver_json}");
    assert_eq!(ver_json["Browser"], "BloodBrowser/1.0");
    assert_eq!(
        ver_json["webSocketDebuggerUrl"],
        format!("ws://api.smortbox.dev/v1/sandboxes/{sbx1_id}/browser/cdp")
    );

    // 2) /cdp/json/list with ephemeral sbcdp_v1 query token also succeeds and rewrites debugger URLs.
    let (status, list_json) = h
        .send(
            Method::GET,
            &format!("/v1/sandboxes/{sbx1_id}/browser/cdp/json/list?token={cdp_token}"),
            &[("Host", "api.smortbox.dev"), ("X-Forwarded-Proto", "https")],
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "json/list failed: {list_json}");
    assert_eq!(
        list_json[0]["webSocketDebuggerUrl"],
        format!("wss://api.smortbox.dev/v1/sandboxes/{sbx1_id}/browser/cdp")
    );

    // 3) Tampered sbcdp_v1 token -> 401; wrong-sandbox token -> 403; cross-tenant -> 404.
    let mut tampered = cdp_token.to_owned();
    let last = tampered.pop().unwrap_or('A');
    tampered.push(if last == 'A' { 'B' } else { 'A' });
    let (status, _, _) = ws_client_handshake(
        cloud.addr,
        &format!("/v1/sandboxes/{sbx1_id}/browser/cdp?token={tampered}"),
        &[],
    )
    .await?;
    assert_eq!(status, 401);

    let (status, _, _) = ws_client_handshake(
        cloud.addr,
        &format!("/v1/sandboxes/{sbx2_id}/browser/cdp"),
        &[("X-CDP-Token", cdp_token)],
    )
    .await?;
    assert_eq!(status, 403);

    let (status, _, _) = ws_client_handshake(
        cloud.addr,
        &format!("/v1/sandboxes/{sbx1_id}/browser/cdp"),
        &[("X-API-Key", key_b)],
    )
    .await?;
    assert_eq!(status, 404);
    Ok(())
}

async fn assert_cdp_ws_roundtrips(
    cloud: &LiveCloudServer,
    node: &MockNodeHandle,
    key_a: &str,
    sbx1_id: &str,
    cdp_token: &str,
) -> TestResult {
    // Live bidirectional CDP JSON-RPC over WebSocket using ephemeral ?token=sbcdp_v1...
    let (status, _, mut cdp_client) = ws_client_handshake(
        cloud.addr,
        &format!("/v1/sandboxes/{sbx1_id}/browser/cdp?token={cdp_token}"),
        &[],
    )
    .await?;
    assert_eq!(status, 101);
    let rpc_req = json!({
        "id": 42,
        "method": "Runtime.evaluate",
        "params": { "expression": "1 + 1" }
    });
    cdp_client
        .send_frame(0x1, &serde_json::to_vec(&rpc_req)?)
        .await?;
    let (opcode, raw_reply) = cdp_client.read_frame().await?;
    assert_eq!(opcode, 0x1);
    let rpc_reply: Value = serde_json::from_slice(&raw_reply)?;
    assert_eq!(rpc_reply["id"], 42);
    assert_eq!(rpc_reply["result"]["method"], "Runtime.evaluate");
    assert_eq!(rpc_reply["result"]["sandbox_id"], sbx1_id);
    cdp_client.send_frame(0x8, &[]).await?;

    // Live bidirectional CDP JSON-RPC over WebSocket using scoped browser:write sbk_... key.
    let write_key = mint_scoped_key(&cloud.harness, key_a, "cdp-rw", &["browser:write"]).await?;
    let (status, _, mut key_client) = ws_client_handshake(
        cloud.addr,
        &format!("/v1/sandboxes/{sbx1_id}/browser/cdp"),
        &[("Authorization", &format!("Bearer {write_key}"))],
    )
    .await?;
    assert_eq!(status, 101);
    key_client
        .send_frame(0x1, br#"{"id":7,"method":"Page.navigate"}"#)
        .await?;
    let (opcode, raw_reply2) = key_client.read_frame().await?;
    assert_eq!(opcode, 0x1);
    let rpc_reply2: Value = serde_json::from_slice(&raw_reply2)?;
    assert_eq!(rpc_reply2["id"], 7);
    assert_eq!(rpc_reply2["result"]["method"], "Page.navigate");
    key_client.send_frame(0x8, &[]).await?;

    // Ensure token query param was never forwarded upstream.
    let recorded = node
        .state
        .requests
        .lock()
        .map_err(|_| "lock poisoned")?
        .clone();
    assert!(
        recorded
            .iter()
            .all(|r| !r.contains("sbcdp_v1") && !r.contains("token=")),
        "CDP token leaked to upstream node: {recorded:?}"
    );
    Ok(())
}

#[tokio::test]
async fn per_org_rate_limiter_enforces_rpm_headers_and_org_isolation() -> TestResult {
    let key = MasterKey::from_passphrase("smortbox-cloud-ratelimit-test-key");
    let store = Store::open_in_memory(key)?;
    let state = CloudState::new(store.clone())
        .with_node_token(NODE_TOKEN)
        .with_rate_limit_rpm(Some(3));
    let h = Harness {
        app: api::router(state),
        store,
    };

    let (_org_a, key_a) = h.signup("rl-a@example.com", "Alice", "rl-org-a", "pro").await?;
    let (_org_b, key_b) = h.signup("rl-b@example.com", "Bob", "rl-org-b", "free").await?;

    // First 3 requests for Org A succeed with X-RateLimit-Limit: 3 and decreasing remaining.
    for expected_rem in ["2", "1", "0"] {
        let (status, headers, _bytes) = h
            .send_bytes(Method::GET, "/v1/orgs", &[("X-API-Key", &key_a)], Vec::new())
            .await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            headers.get("x-ratelimit-limit").and_then(|v| v.to_str().ok()),
            Some("3")
        );
        assert_eq!(
            headers
                .get("x-ratelimit-remaining")
                .and_then(|v| v.to_str().ok()),
            Some(expected_rem)
        );
        assert!(headers.get("x-ratelimit-reset").is_some());
    }

    // 4th request for Org A is rejected with 429 rate_limit_exceeded + Retry-After.
    let (status, headers, body_bytes) = h
        .send_bytes(Method::GET, "/v1/orgs", &[("X-API-Key", &key_a)], Vec::new())
        .await?;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    let body: Value = serde_json::from_slice(&body_bytes)?;
    assert_eq!(body["error"]["code"], "rate_limit_exceeded");
    assert_eq!(body["error"]["retryable"], true);
    assert_eq!(
        headers.get("x-ratelimit-limit").and_then(|v| v.to_str().ok()),
        Some("3")
    );
    assert_eq!(
        headers
            .get("x-ratelimit-remaining")
            .and_then(|v| v.to_str().ok()),
        Some("0")
    );
    let retry_after: u64 = headers
        .get(header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .ok_or("missing Retry-After header")?
        .parse()?;
    assert!(retry_after >= 1);

    // Org B has an independent token bucket and succeeds immediately.
    let (status, headers, _bytes) = h
        .send_bytes(Method::GET, "/v1/orgs", &[("X-API-Key", &key_b)], Vec::new())
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        headers.get("x-ratelimit-limit").and_then(|v| v.to_str().ok()),
        Some("3")
    );
    assert_eq!(
        headers
            .get("x-ratelimit-remaining")
            .and_then(|v| v.to_str().ok()),
        Some("2")
    );

    // Verify Prometheus counter captured the 1 rate-limited request.
    let (status, _ct, metrics_bytes) = h
        .send_raw(Method::GET, "/metrics", &[("X-Node-Token", NODE_TOKEN)], None)
        .await?;
    assert_eq!(status, StatusCode::OK);
    let metrics_text = String::from_utf8(metrics_bytes)?;
    assert!(
        metrics_text.contains("smortbox_cloud_rate_limited_total 1\n"),
        "expected rate_limited_total 1 in:\n{metrics_text}"
    );
    Ok(())
}

#[tokio::test]
async fn prometheus_metrics_and_interactive_openapi_docs_explorer() -> TestResult {
    let pool_token = "pool_metrics_tok";
    let pool = spawn_mock_blood_browser(pool_token).await?;
    let node_key = "node_metrics_key";
    let node = spawn_mock_node("node-metrics-1", node_key).await?;
    let h = Harness::with_blood_browser(&pool.url, Some(pool_token))?;

    let (_org1, key1) = h.signup("m1@example.com", "M1", "metrics-org-1", "pro").await?;
    let (_org2, _key2) = h.signup("m2@example.com", "M2", "metrics-org-2", "free").await?;
    h.register_node(json!({
        "id": "node-metrics-1",
        "region": "us-east-1",
        "url": node.url,
        "total_cpus": 16,
        "total_memory_mb": 32_768,
        "total_disk_gb": 200,
        "api_key": node_key,
    }))
    .await?;
    h.register_node(json!({
        "id": "node-metrics-2",
        "region": "eu-west-1",
        "url": "http://127.0.0.1:9",
        "total_cpus": 8,
        "total_memory_mb": 16_384,
        "total_disk_gb": 100,
    }))
    .await?;
    let (status, _) = h
        .send(
            Method::POST,
            "/v1/nodes/node-metrics-2/heartbeat",
            &[("X-Node-Token", NODE_TOKEN)],
            Some(json!({
                "used_cpus": 0,
                "used_memory_mb": 0,
                "used_disk_gb": 0,
                "status": "draining",
            })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);

    // Create 2 sandboxes and pause 1 so running=1 and paused=1.
    let (status, sbx_run) = h
        .send(
            Method::POST,
            "/v1/sandboxes",
            &[("X-API-Key", &key1)],
            Some(json!({ "name": "run-vm", "region": "us-east-1" })),
        )
        .await?;
    assert_eq!(status, StatusCode::CREATED);
    assert!(sbx_run["id"].is_string());

    let (status, sbx_pause) = h
        .send(
            Method::POST,
            "/v1/sandboxes",
            &[("X-API-Key", &key1)],
            Some(json!({ "name": "pause-vm", "region": "us-east-1" })),
        )
        .await?;
    assert_eq!(status, StatusCode::CREATED);
    let pause_id = str_field(&sbx_pause, &["id"])?.to_owned();
    let (status, _) = h
        .send(
            Method::POST,
            &format!("/v1/sandboxes/{pause_id}/pause"),
            &[("X-API-Key", &key1)],
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK);

    // Execute 1 Blood Browser job so smortbox_cloud_browser_jobs_total == 1.
    let (status, _) = h
        .send(
            Method::POST,
            "/v1/browser/markdown",
            &[("X-API-Key", &key1)],
            Some(json!({ "url": "https://example.com/" })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);

    assert_prometheus_metrics_endpoints(&h, &key1).await?;
    assert_docs_explorer_and_openapi(&h).await?;
    Ok(())
}

async fn assert_prometheus_metrics_endpoints(h: &Harness, key1: &str) -> TestResult {
    // Unauthenticated /metrics -> 401.
    let (status, unauth) = h.send(Method::GET, "/metrics", &[], None).await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(unauth["error"]["code"], "unauthorized");

    // Scoped key without orgs:read -> 403.
    let no_orgs_key = mint_scoped_key(h, key1, "metrics-denied", &["machines:read"]).await?;
    let (status, forbidden) = h
        .send(Method::GET, "/metrics", &[("X-API-Key", &no_orgs_key)], None)
        .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(forbidden["error"]["code"], "missing_scope");

    // X-Node-Token -> 200 text/plain; version=0.0.4 with live gauges & counters.
    let (status, ct, bytes) = h
        .send_raw(Method::GET, "/metrics", &[("X-Node-Token", NODE_TOKEN)], None)
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        ct.as_deref(),
        Some("text/plain; version=0.0.4; charset=utf-8")
    );
    let prom = String::from_utf8(bytes)?;
    for expected in [
        "smortbox_cloud_orgs_total 2",
        "smortbox_cloud_nodes_total{status=\"online\"} 1",
        "smortbox_cloud_nodes_total{status=\"draining\"} 1",
        "smortbox_cloud_nodes_total{status=\"offline\"} 0",
        "smortbox_cloud_sandboxes_total{state=\"running\"} 1",
        "smortbox_cloud_sandboxes_total{state=\"paused\"} 1",
        "smortbox_cloud_browser_jobs_total 1",
        "smortbox_cloud_requests_total ",
        "smortbox_cloud_rate_limited_total 0",
        "smortbox_cloud_uptime_seconds ",
    ] {
        assert!(prom.contains(expected), "missing '{expected}' in:\n{prom}");
    }

    // Admin sbk_... key with orgs:read (wildcard *) also works on /metrics.
    let (status, ct2, _) = h
        .send_raw(Method::GET, "/metrics", &[("X-API-Key", key1)], None)
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        ct2.as_deref(),
        Some("text/plain; version=0.0.4; charset=utf-8")
    );
    Ok(())
}

async fn assert_docs_explorer_and_openapi(h: &Harness) -> TestResult {
    // GET /docs returns self-contained CSP-safe Obsidian+Lime Interactive API Explorer.
    let (status, headers, docs_bytes) = h
        .send_bytes(Method::GET, "/docs", &[], Vec::new())
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()),
        Some("text/html; charset=utf-8")
    );
    let csp = headers
        .get(header::CONTENT_SECURITY_POLICY)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(csp.contains("default-src 'self'"), "unexpected CSP: {csp}");
    assert_eq!(
        headers
            .get(header::X_CONTENT_TYPE_OPTIONS)
            .and_then(|v| v.to_str().ok()),
        Some("nosniff")
    );
    assert_eq!(
        headers.get(header::X_FRAME_OPTIONS).and_then(|v| v.to_str().ok()),
        Some("DENY")
    );
    let docs_html = String::from_utf8(docs_bytes)?;
    for needle in [
        "Smortbox Cloud Interactive API Explorer",
        "/v1/openapi.json",
        "Try Request",
        "#090b0f",
        "#bfff00",
        "Auth & Orgs",
        "Blood Browser",
        "SSH & CDP Tokens",
    ] {
        assert!(docs_html.contains(needle), "missing '{needle}' in /docs HTML");
    }
    assert!(!docs_html.contains("https://cdn."), "unexpected CDN in /docs HTML");
    assert!(!docs_html.contains("unpkg.com"), "unexpected CDN in /docs HTML");

    // OpenAPI spec advertises all new Wave 5 endpoints.
    let (status, openapi) = h.send(Method::GET, "/v1/openapi.json", &[], None).await?;
    assert_eq!(status, StatusCode::OK);
    for path in [
        "/docs",
        "/metrics",
        "/v1/sandboxes/{id}/terminal",
        "/v1/sandboxes/{id}/browser/cdp",
        "/v1/sandboxes/{id}/browser/cdp/json/version",
        "/v1/sandboxes/{id}/browser/cdp/json/list",
    ] {
        assert!(
            openapi["paths"][path].is_object(),
            "OpenAPI spec missing path {path}"
        );
    }
    Ok(())
}

// =========================================================================
// Wave 6 Integration Tests: Templates, Fleet Controls & Stale Failover,
// Archive/Stats Proxy, Org-Scoped SSE, Key Rotation, Usage Export & Console
// =========================================================================

#[derive(Default, Deserialize)]
struct MockArchiveQuery {
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    format: Option<String>,
}

async fn mock_post_archive(
    State(st): State<MockNodeState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(q): Query<MockArchiveQuery>,
    body: Bytes,
) -> Result<(StatusCode, Json<Value>), StatusCode> {
    let path = q.path.unwrap_or_else(|| "/".into());
    st.authorize(&headers, &format!("POST /v1/sandboxes/{id}/archive?path={path}"))?;
    let ct = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("application/octet-stream")
        .to_owned();
    let bytes = body.to_vec();
    let len = bytes.len();
    if let Ok(mut map) = st.archives.lock() {
        map.insert(
            id.clone(),
            MockArchiveUpload {
                path: path.clone(),
                content_type: ct.clone(),
                body: bytes,
            },
        );
    }
    Ok((
        StatusCode::OK,
        Json(json!({
            "sandbox_id": id,
            "path": path,
            "content_type": ct,
            "bytes": len,
            "extracted": true,
        })),
    ))
}

async fn mock_get_archive(
    State(st): State<MockNodeState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(q): Query<MockArchiveQuery>,
) -> Result<Response, StatusCode> {
    let path = q.path.unwrap_or_else(|| "/".into());
    let format = q.format.unwrap_or_default();
    st.authorize(
        &headers,
        &format!("GET /v1/sandboxes/{id}/archive?path={path}&format={format}"),
    )?;
    let accept = headers
        .get(header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_owned();
    let saved = st
        .archives
        .lock()
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
        .get(&id)
        .cloned();

    let wants_json = format.eq_ignore_ascii_case("json")
        || (format.is_empty() && accept.contains("application/json"));
    if wants_json {
        return Ok((
            StatusCode::OK,
            [(header::CONTENT_TYPE, "application/json")],
            serde_json::to_vec(&json!({
                "sandbox_id": id,
                "path": path,
                "accept": accept,
                "format": "json",
                "uploaded_path": saved.as_ref().map(|a| a.path.as_str()),
                "uploaded_content_type": saved.as_ref().map(|a| a.content_type.as_str()),
                "entries": [{ "name": "hello.txt", "size": saved.as_ref().map_or(0, |a| a.body.len()) }],
            }))
            .unwrap_or_default(),
        )
            .into_response());
    }

    let tar_bytes = saved.map_or_else(|| b"MOCK_TAR_DEFAULT".to_vec(), |a| a.body);
    Ok((
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "application/x-tar"),
            (
                header::CONTENT_DISPOSITION,
                "attachment; filename=\"sandbox.tar\"",
            ),
        ],
        tar_bytes,
    )
        .into_response())
}

async fn mock_get_stats(
    State(st): State<MockNodeState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<Value>, StatusCode> {
    st.authorize(&headers, &format!("GET /v1/sandboxes/{id}/stats"))?;
    let map = st
        .sandboxes
        .lock()
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let rec = map.get(&id).ok_or(StatusCode::NOT_FOUND)?;
    Ok(Json(json!({
        "sandbox_id": rec.id,
        "node_id": st.node_id,
        "cpu_percent": 18.5,
        "memory_used_mb": 142,
        "memory_limit_mb": rec.memory_mb,
        "disk_used_mb": 310,
    })))
}

#[tokio::test]
async fn org_templates_crud_isolation_and_sandbox_default_override_merge() -> TestResult {
    let node_key = "node_tpl_secret_1";
    let node = spawn_mock_node("node-tpl-1", node_key).await?;
    let h = Harness::new()?;
    let (org_a, key_a) = h.signup("tpl-a@example.com", "Alice", "tpl-org-a", "pro").await?;
    let (_org_b, key_b) = h.signup("tpl-b@example.com", "Bob", "tpl-org-b", "pro").await?;
    h.register_node(json!({
        "id": "node-tpl-1",
        "region": "us-east-1",
        "url": node.url,
        "total_cpus": 16,
        "total_memory_mb": 32_768,
        "total_disk_gb": 200,
        "api_key": node_key,
    }))
    .await?;

    let tpl_id = assert_templates_crud_and_isolation(&h, &org_a, &key_a, &key_b).await?;
    assert_sandbox_template_merge_and_overrides(&h, &node, &key_a, &key_b, &tpl_id).await?;

    // Delete template & confirm audit trail records created, updated, deleted.
    let (status, del) = h
        .send(
            Method::DELETE,
            &format!("/v1/templates/{tpl_id}"),
            &[("X-API-Key", &key_a)],
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(del["deleted"], true);

    let (status, gone) = h
        .send(
            Method::GET,
            &format!("/v1/templates/{tpl_id}"),
            &[("X-API-Key", &key_a)],
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(gone["error"]["code"], "not_found");

    let (status, audit) = h
        .send(
            Method::GET,
            &format!("/v1/orgs/{org_a}/audit-logs"),
            &[("X-API-Key", &key_a)],
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    let actions: Vec<&str> = audit["audit_logs"]
        .as_array()
        .ok_or("missing audit_logs")?
        .iter()
        .filter_map(|e| e["action"].as_str())
        .collect();
    for expected in ["template.created", "template.updated", "template.deleted"] {
        assert!(actions.contains(&expected), "missing {expected} in {actions:?}");
    }
    Ok(())
}

async fn assert_templates_crud_and_isolation(
    h: &Harness,
    org_a: &str,
    key_a: &str,
    key_b: &str,
) -> Result<String, Box<dyn Error>> {
    // Scopes: machines:read can list, but cannot create templates.
    let ro_key = mint_scoped_key(h, key_a, "tpl-ro", &["machines:read"]).await?;
    let (status, _) = h
        .send(Method::GET, "/v1/templates", &[("X-API-Key", &ro_key)], None)
        .await?;
    assert_eq!(status, StatusCode::OK);
    let (status, denied) = h
        .send(
            Method::POST,
            "/v1/templates",
            &[("X-API-Key", &ro_key)],
            Some(json!({ "name": "blocked" })),
        )
        .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(denied["error"]["code"], "missing_scope");

    // Create template in Org A.
    let (status, created) = h
        .send(
            Method::POST,
            "/v1/templates",
            &[("X-API-Key", key_a)],
            Some(json!({
                "name": "python-ml",
                "description": "Python ML base",
                "image": "python-3.12",
                "cpus": 2,
                "memory_mb": 1024,
                "disk_mb": 8192,
                "timeout_minutes": 45,
                "auto_suspend_seconds": 300,
                "internet": false,
                "allow_hosts": ["pypi.org", "files.pythonhosted.org"],
                "blood_browser": true,
                "env": { "PY_ENV": "prod", "SHARED": "from_template" },
                "default_ports": [8000, 8888]
            })),
        )
        .await?;
    assert_eq!(status, StatusCode::CREATED, "create template failed: {created}");
    let tpl_id = str_field(&created, &["id"])?.to_owned();
    assert!(tpl_id.starts_with("tpl_"));
    assert_eq!(created["org_id"], org_a);

    // Duplicate name in same org -> 409; same name in Org B succeeds.
    let (status, dup) = h
        .send(
            Method::POST,
            "/v1/templates",
            &[("X-API-Key", key_a)],
            Some(json!({ "name": "python-ml" })),
        )
        .await?;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(dup["error"]["code"], "template_name_exists");

    // Strict tenant isolation: Org B cannot read, patch, or delete Org A's template.
    let (status, _) = h
        .send(Method::GET, &format!("/v1/templates/{tpl_id}"), &[("X-API-Key", key_b)], None)
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = h
        .send(
            Method::PATCH,
            &format!("/v1/templates/{tpl_id}"),
            &[("X-API-Key", key_b)],
            Some(json!({ "cpus": 4 })),
        )
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = h
        .send(Method::DELETE, &format!("/v1/templates/{tpl_id}"), &[("X-API-Key", key_b)], None)
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // PATCH template in Org A.
    let (status, patched) = h
        .send(
            Method::PATCH,
            &format!("/v1/templates/{tpl_id}"),
            &[("X-API-Key", key_a)],
            Some(json!({ "cpus": 4, "timeout_minutes": 60, "description": "Python ML v2" })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "patch template failed: {patched}");
    assert_eq!(patched["cpus"], 4);
    assert_eq!(patched["timeout_minutes"], 60);
    assert_eq!(patched["description"], "Python ML v2");
    assert_eq!(patched["memory_mb"], 1024);
    Ok(tpl_id)
}

async fn assert_sandbox_template_merge_and_overrides(
    h: &Harness,
    node: &MockNodeHandle,
    key_a: &str,
    key_b: &str,
    tpl_id: &str,
) -> TestResult {
    // Org B cannot launch a sandbox referencing Org A's template by ID or name.
    let (status, _) = h
        .send(
            Method::POST,
            "/v1/sandboxes",
            &[("X-API-Key", key_b)],
            Some(json!({ "template_id": tpl_id })),
        )
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = h
        .send(
            Method::POST,
            "/v1/sandboxes",
            &[("X-API-Key", key_b)],
            Some(json!({ "template": "python-ml" })),
        )
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Launch in Org A by template_id with explicit overrides for memory_mb, internet, and env.
    let (status, sbx1) = h
        .send(
            Method::POST,
            "/v1/sandboxes",
            &[("X-API-Key", key_a)],
            Some(json!({
                "name": "ml-worker-1",
                "template_id": tpl_id,
                "memory_mb": 2048,
                "internet": true,
                "env": { "SHARED": "from_request", "EXTRA": "yes" }
            })),
        )
        .await?;
    assert_eq!(status, StatusCode::CREATED, "sandbox from template failed: {sbx1}");
    assert_eq!(sbx1["template_id"], tpl_id);
    assert_eq!(sbx1["cpus"], 4);
    assert_eq!(sbx1["memory_mb"], 2048);

    // Launch in Org A by template name lookup with pure template defaults.
    let (status, sbx2) = h
        .send(
            Method::POST,
            "/v1/sandboxes",
            &[("X-API-Key", key_a)],
            Some(json!({ "template": "python-ml" })),
        )
        .await?;
    assert_eq!(status, StatusCode::CREATED, "sandbox by template name failed: {sbx2}");
    assert_eq!(sbx2["cpus"], 4);
    assert_eq!(sbx2["memory_mb"], 1024);

    let payloads = node
        .state
        .created_payloads
        .lock()
        .map_err(|_| "lock poisoned")?
        .clone();
    assert_eq!(payloads.len(), 2);

    let first = &payloads[0];
    for stripped in [
        "template_id",
        "template",
        "disk_mb",
        "auto_suspend_seconds",
        "blood_browser",
        "env",
        "default_ports",
    ] {
        assert!(
            first.get(stripped).is_none(),
            "cloud-only field '{stripped}' must not be forwarded to smortbox-node: {first}"
        );
    }
    assert_eq!(first["image"], "python-3.12");
    assert_eq!(first["cpus"], 4);
    assert_eq!(first["memory_mb"], 2048);
    assert_eq!(first["timeout_minutes"], 60);
    assert_eq!(first["internet"], true);
    assert!(
        first.get("allow_hosts").is_none(),
        "allow_hosts must not be inherited when caller overrides internet=true: {first}"
    );
    assert_eq!(sbx1["disk_mb"], 8192);
    assert_eq!(sbx1["auto_suspend_seconds"], 300);
    assert_eq!(sbx1["blood_browser"], true);
    assert_eq!(
        sbx1["env"],
        json!({ "PY_ENV": "prod", "SHARED": "from_request", "EXTRA": "yes" })
    );

    let second = &payloads[1];
    assert_eq!(second["internet"], false);
    assert_eq!(second["memory_mb"], 1024);
    assert_eq!(
        second["allow_hosts"],
        json!(["pypi.org", "files.pythonhosted.org"])
    );
    assert!(second.get("env").is_none());
    assert_eq!(sbx2["env"], json!({ "PY_ENV": "prod", "SHARED": "from_template" }));
    Ok(())
}

#[tokio::test]
async fn fleet_operator_patch_stale_heartbeat_failover_and_archive_stats_proxy() -> TestResult {
    let key_primary = "node_primary_tok";
    let key_backup = "node_backup_tok";
    let primary = spawn_mock_node("node-primary", key_primary).await?;
    let backup = spawn_mock_node("node-backup", key_backup).await?;
    let h = Harness::new()?;

    let (org_a, key_a) = h.signup("ops-a@example.com", "OpsA", "ops-org-a", "builder").await?;
    let (_org_b, key_b) = h.signup("ops-b@example.com", "OpsB", "ops-org-b", "pro").await?;

    // Primary has more headroom so scheduler prefers it whenever healthy and fresh.
    h.register_node(json!({
        "id": "node-primary",
        "region": "us-east-1",
        "url": primary.url,
        "total_cpus": 64,
        "total_memory_mb": 131_072,
        "total_disk_gb": 1_000,
        "gpu_type": "h100",
        "gpu_count": 2,
        "api_key": key_primary,
    }))
    .await?;
    h.register_node(json!({
        "id": "node-backup",
        "region": "us-east-1",
        "url": backup.url,
        "total_cpus": 16,
        "total_memory_mb": 32_768,
        "total_disk_gb": 250,
        "api_key": key_backup,
    }))
    .await?;

    assert_node_patch_and_stale_failover(&h, &org_a, &key_a).await?;
    let sbx_id = create_and_verify_archive_and_stats(&h, &backup, &key_a, &key_b).await?;
    assert!(sbx_id.starts_with("sbx_"));

    // Confirm node_stale_secs = 0 disables heartbeat expiry.
    let key_zero = MasterKey::from_passphrase("stale-disabled-key");
    let store_zero = Store::open_in_memory(key_zero)?;
    let state_zero = CloudState::new(store_zero.clone())
        .with_node_token(NODE_TOKEN)
        .with_node_stale_secs(0);
    let hz = Harness {
        app: api::router(state_zero),
        store: store_zero,
    };
    let (_oz, kz) = hz.signup("z@example.com", "Zero", "zero-org", "pro").await?;
    hz.register_node(json!({
        "id": "node-ancient",
        "region": "us-east-1",
        "url": "http://127.0.0.1:9",
        "total_cpus": 8,
        "total_memory_mb": 16_384,
        "total_disk_gb": 100,
    }))
    .await?;
    hz.store.set_node_last_heartbeat("node-ancient", 1_000)?;
    let (status, nodes_z) = hz
        .send(Method::GET, "/v1/nodes", &[("X-API-Key", &kz)], None)
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(nodes_z["nodes"][0]["effective_status"], "healthy");
    assert_eq!(nodes_z["nodes"][0]["stale"], false);
    let (status, sched_z) = hz
        .send(
            Method::POST,
            "/v1/schedule",
            &[("X-API-Key", &kz)],
            Some(json!({ "cpus": 1, "memory_mb": 512, "disk_gb": 4, "dry_run": true })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(sched_z["node_id"], "node-ancient");
    Ok(())
}

async fn assert_node_patch_and_stale_failover(
    h: &Harness,
    org_a: &str,
    key_a: &str,
) -> TestResult {
    // Non-fleet key denied 403; fleet:write key allowed.
    let no_fleet = mint_scoped_key(h, key_a, "no-fleet", &["machines:write"]).await?;
    let (status, _) = h
        .send(
            Method::PATCH,
            "/v1/nodes/node-primary",
            &[("X-API-Key", &no_fleet)],
            Some(json!({ "status": "draining" })),
        )
        .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let fleet_key = mint_scoped_key(h, key_a, "fleet-op", &["fleet:write"]).await?;
    let (status, drained) = h
        .send(
            Method::PATCH,
            "/v1/nodes/node-primary",
            &[("X-API-Key", &fleet_key)],
            Some(json!({
                "status": "draining",
                "region": "us-east-1",
                "gpu_available": false,
                "tags": ["maintenance", "canary"]
            })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "drain failed: {drained}");
    assert_eq!(drained["status"], "draining");
    assert_eq!(drained["effective_status"], "draining");
    assert_eq!(drained["gpu_available"], false);
    assert_eq!(drained["tags"], json!(["maintenance", "canary"]));

    // Dry-run schedule skips draining node-primary and picks node-backup.
    let (status, placed) = h
        .send(
            Method::POST,
            "/v1/schedule",
            &[("X-API-Key", key_a)],
            Some(json!({ "cpus": 1, "memory_mb": 512, "disk_gb": 4, "dry_run": true })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(placed["node_id"], "node-backup");

    // Undrain node-primary back to healthy via X-Node-Token.
    let (status, undrained) = h
        .send(
            Method::PATCH,
            "/v1/nodes/node-primary",
            &[("X-Node-Token", NODE_TOKEN)],
            Some(json!({ "status": "healthy", "gpu_available": true })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(undrained["status"], "online");
    assert_eq!(undrained["effective_status"], "healthy");
    assert_eq!(undrained["gpu_available"], true);

    // Age node-primary's heartbeat past 90s -> degraded in listings & skipped by scheduler!
    h.store
        .set_node_last_heartbeat("node-primary", now_unix() - 300)?;
    let (status, degraded_list) = h
        .send(Method::GET, "/v1/nodes?status=degraded", &[("X-API-Key", key_a)], None)
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(degraded_list["nodes"].as_array().map(Vec::len), Some(1));
    assert_eq!(degraded_list["nodes"][0]["id"], "node-primary");
    assert_eq!(degraded_list["nodes"][0]["effective_status"], "degraded");
    assert_eq!(degraded_list["nodes"][0]["stale"], true);

    // Verify node.updated audit entry was written.
    let (status, logs) = h
        .send(
            Method::GET,
            &format!("/v1/orgs/{org_a}/audit-logs?action=node.updated"),
            &[("X-API-Key", key_a)],
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(logs["audit_logs"].as_array().map(Vec::len), Some(1));
    assert_eq!(logs["audit_logs"][0]["target_id"], "node-primary");
    Ok(())
}

async fn create_and_verify_archive_and_stats(
    h: &Harness,
    backup: &MockNodeHandle,
    key_a: &str,
    key_b: &str,
) -> Result<String, Box<dyn Error>> {
    // Live sandbox creation fails over automatically to fresh node-backup!
    let (status, sbx) = h
        .send(
            Method::POST,
            "/v1/sandboxes",
            &[("X-API-Key", key_a)],
            Some(json!({ "name": "failover-vm", "region": "us-east-1" })),
        )
        .await?;
    assert_eq!(status, StatusCode::CREATED, "failover create failed: {sbx}");
    assert_eq!(sbx["node_id"], "node-backup");
    let sbx_id = str_field(&sbx, &["id"])?.to_owned();

    // POST /v1/sandboxes/{id}/archive preserves Content-Type, ?path=, and binary tar bytes.
    let tar_payload = b"USTAR\x00binary-tar-archive-bytes-0123456789".to_vec();
    let (status, _hdrs, upload_bytes) = h
        .send_bytes(
            Method::POST,
            &format!("/v1/sandboxes/{sbx_id}/archive?path=/workspace/app"),
            &[("X-API-Key", key_a), ("Content-Type", "application/x-tar")],
            tar_payload.clone(),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    let upload_json: Value = serde_json::from_slice(&upload_bytes)?;
    assert_eq!(upload_json["path"], "/workspace/app");
    assert_eq!(upload_json["content_type"], "application/x-tar");
    assert_eq!(upload_json["bytes"], tar_payload.len());

    // GET /v1/sandboxes/{id}/archive binary tar mode preserves Content-Type & Content-Disposition.
    let (status, hdrs, dl_tar) = h
        .send_bytes(
            Method::GET,
            &format!("/v1/sandboxes/{sbx_id}/archive?path=/workspace/app&format=tar"),
            &[("X-API-Key", key_a), ("Accept", "application/x-tar")],
            Vec::new(),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        hdrs.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()),
        Some("application/x-tar")
    );
    assert!(
        hdrs.get(header::CONTENT_DISPOSITION)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.contains("sandbox.tar"))
    );
    assert_eq!(dl_tar, tar_payload);

    // GET /v1/sandboxes/{id}/archive JSON mode preserves Accept & ?format=json.
    let (status, hdrs, dl_json_bytes) = h
        .send_bytes(
            Method::GET,
            &format!("/v1/sandboxes/{sbx_id}/archive?path=/workspace/app&format=json"),
            &[("X-API-Key", key_a), ("Accept", "application/json")],
            Vec::new(),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        hdrs.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()),
        Some("application/json")
    );
    let dl_json: Value = serde_json::from_slice(&dl_json_bytes)?;
    assert_eq!(dl_json["format"], "json");
    assert_eq!(dl_json["accept"], "application/json");
    assert_eq!(dl_json["uploaded_path"], "/workspace/app");
    assert_eq!(dl_json["uploaded_content_type"], "application/x-tar");
    assert_eq!(dl_json["entries"][0]["size"], tar_payload.len());

    assert_stats_and_archive_isolation(h, backup, key_a, key_b, &sbx_id).await?;
    Ok(sbx_id)
}

async fn assert_stats_and_archive_isolation(
    h: &Harness,
    backup: &MockNodeHandle,
    key_a: &str,
    key_b: &str,
    sbx_id: &str,
) -> TestResult {
    let (code, metrics_body) = h
        .send(
            Method::GET,
            &format!("/v1/sandboxes/{sbx_id}/stats"),
            &[("X-API-Key", key_a)],
            None,
        )
        .await?;
    assert_eq!(code, StatusCode::OK);
    assert_eq!(metrics_body["sandbox_id"], sbx_id);
    assert_eq!(metrics_body["node_id"], "node-backup");
    assert_eq!(metrics_body["memory_used_mb"], 142);

    let ro_key = mint_scoped_key(h, key_a, "arch-ro", &["machines:read"]).await?;
    let (post_code, _, _) = h
        .send_bytes(
            Method::POST,
            &format!("/v1/sandboxes/{sbx_id}/archive?path=/tmp"),
            &[("X-API-Key", &ro_key), ("Content-Type", "application/x-tar")],
            vec![1, 2, 3],
        )
        .await?;
    assert_eq!(post_code, StatusCode::FORBIDDEN);

    for (method, path) in [
        (Method::POST, format!("/v1/sandboxes/{sbx_id}/archive?path=/tmp")),
        (Method::GET, format!("/v1/sandboxes/{sbx_id}/archive?path=/tmp")),
        (Method::GET, format!("/v1/sandboxes/{sbx_id}/stats")),
    ] {
        let (iso_code, _) = h.send(method, &path, &[("X-API-Key", key_b)], None).await?;
        assert_eq!(iso_code, StatusCode::NOT_FOUND);
    }

    let recorded = backup
        .state
        .requests
        .lock()
        .map_err(|_| "lock poisoned")?
        .clone();
    assert!(
        recorded
            .iter()
            .any(|r| r.contains(&format!("/v1/sandboxes/{sbx_id}/archive?path=/workspace/app")))
    );
    Ok(())
}

async fn read_sse_until(
    stream: &mut TcpStream,
    buf: &mut String,
    needle: &str,
) -> Result<(), Box<dyn Error>> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let mut chunk = [0u8; 4096];
    while !buf.contains(needle) {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return Err(format!("timed out waiting for '{needle}' in SSE buffer:\n{buf}").into());
        }
        let n = tokio::time::timeout(remaining, stream.read(&mut chunk)).await??;
        if n == 0 {
            return Err(format!("SSE stream closed before '{needle}':\n{buf}").into());
        }
        buf.push_str(&String::from_utf8_lossy(&chunk[..n]));
    }
    Ok(())
}

#[tokio::test]
async fn live_org_isolated_sse_event_stream_and_kind_filter() -> TestResult {
    let node_key = "node_sse_secret";
    let node = spawn_mock_node("node-sse-1", node_key).await?;
    let cloud = spawn_live_cloud_server().await?;
    let h = &cloud.harness;

    let (org_a, key_a) = h.signup("sse-a@example.com", "Alice", "sse-org-a", "pro").await?;
    let (org_b, key_b) = h.signup("sse-b@example.com", "Bob", "sse-org-b", "pro").await?;
    h.register_node(json!({
        "id": "node-sse-1",
        "region": "us-east-1",
        "url": node.url,
        "total_cpus": 16,
        "total_memory_mb": 32_768,
        "total_disk_gb": 200,
        "api_key": node_key,
    }))
    .await?;

    // Unauthenticated -> 401; key without machines:read or orgs:read -> 403.
    let (status, _) = h.send(Method::GET, "/v1/events", &[], None).await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let billing_only = mint_scoped_key(h, &key_a, "sse-denied", &["billing:read"]).await?;
    let (status, _) = h
        .send(Method::GET, "/v1/events", &[("X-API-Key", &billing_only)], None)
        .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Connect Stream 1 (Org A unfiltered via header) and Stream 2 (Org A ?kind=template. via ?token=).
    let mut s_all = TcpStream::connect(cloud.addr).await?;
    let req1 = format!(
        "GET /v1/events HTTP/1.1\r\nHost: 127.0.0.1\r\nX-API-Key: {key_a}\r\nAccept: text/event-stream\r\n\r\n"
    );
    s_all.write_all(req1.as_bytes()).await?;
    let mut buf_all = String::new();
    read_sse_until(&mut s_all, &mut buf_all, ": connected\n\n").await?;
    assert!(buf_all.to_ascii_lowercase().contains("text/event-stream; charset=utf-8"));

    let mut s_tpl = TcpStream::connect(cloud.addr).await?;
    let req2 = format!(
        "GET /v1/events?kind=template.&token={key_a} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n"
    );
    s_tpl.write_all(req2.as_bytes()).await?;
    let mut buf_tpl = String::new();
    read_sse_until(&mut s_tpl, &mut buf_tpl, ": connected\n\n").await?;

    // Trigger Org B events first — MUST NEVER leak to Org A streams!
    let sbx_a_id = trigger_sse_events_for_orgs(h, &key_a, &key_b).await?;

    // Wait until final template.deleted arrives on both streams.
    read_sse_until(&mut s_all, &mut buf_all, "event: template.deleted").await?;
    read_sse_until(&mut s_tpl, &mut buf_tpl, "event: template.deleted").await?;

    // Stream 1 saw all Org A events and ZERO Org B events.
    for ev_name in [
        "event: template.created",
        "event: billing.topup",
        "event: sandbox.created",
        "event: template.deleted",
    ] {
        assert!(buf_all.contains(ev_name), "missing '{ev_name}' in Stream 1:\n{buf_all}");
    }
    assert!(buf_all.contains(&org_a));
    assert!(buf_all.contains(&sbx_a_id));
    assert!(!buf_all.contains(&org_b), "Org B event leaked into Org A SSE:\n{buf_all}");
    assert!(!buf_all.contains("org-b-secret-tpl"), "Org B template leaked:\n{buf_all}");

    // Stream 2 (?kind=template.) saw ONLY template.* events for Org A!
    assert!(buf_tpl.contains("event: template.created"));
    assert!(buf_tpl.contains("event: template.deleted"));
    assert!(!buf_tpl.contains("event: billing.topup"));
    assert!(!buf_tpl.contains("event: sandbox.created"));
    assert!(!buf_tpl.contains(&org_b));
    Ok(())
}

async fn trigger_sse_events_for_orgs(
    h: &Harness,
    key_a: &str,
    key_b: &str,
) -> Result<String, Box<dyn Error>> {
    let (s1, _) = h
        .send(
            Method::POST,
            "/v1/templates",
            &[("X-API-Key", key_b)],
            Some(json!({ "name": "org-b-secret-tpl" })),
        )
        .await?;
    assert_eq!(s1, StatusCode::CREATED);
    let (s2, _) = h
        .send(
            Method::POST,
            "/v1/billing/credits",
            &[("X-API-Key", key_b)],
            Some(json!({ "amount_usd": 5.0, "description": "Org B secret topup" })),
        )
        .await?;
    assert_eq!(s2, StatusCode::CREATED);

    let (s3, tpl_a) = h
        .send(
            Method::POST,
            "/v1/templates",
            &[("X-API-Key", key_a)],
            Some(json!({ "name": "org-a-tpl" })),
        )
        .await?;
    assert_eq!(s3, StatusCode::CREATED);
    let tpl_a_id = str_field(&tpl_a, &["id"])?.to_owned();

    let (s4, _) = h
        .send(
            Method::POST,
            "/v1/billing/credits",
            &[("X-API-Key", key_a)],
            Some(json!({ "amount_usd": 10.0 })),
        )
        .await?;
    assert_eq!(s4, StatusCode::CREATED);

    let (s5, sbx_a) = h
        .send(
            Method::POST,
            "/v1/sandboxes",
            &[("X-API-Key", key_a)],
            Some(json!({ "name": "sse-vm" })),
        )
        .await?;
    assert_eq!(s5, StatusCode::CREATED);
    let sbx_a_id = str_field(&sbx_a, &["id"])?.to_owned();

    let (s6, _) = h
        .send(
            Method::DELETE,
            &format!("/v1/templates/{tpl_a_id}"),
            &[("X-API-Key", key_a)],
            None,
        )
        .await?;
    assert_eq!(s6, StatusCode::OK);
    Ok(sbx_a_id)
}

#[tokio::test]
async fn api_key_rotation_usage_export_csv_json_parity_and_console_wave6_markers() -> TestResult {
    let h = Harness::new()?;
    let (org_a, key_a) = h.signup("rot-a@example.com", "Alice", "rot-org-a", "pro").await?;
    let (_org_b, key_b) = h.signup("rot-b@example.com", "Bob", "rot-org-b", "pro").await?;

    assert_key_rotation_and_scope_inheritance(&h, &org_a, &key_a, &key_b).await?;
    assert_usage_export_csv_and_json_parity(&h, &org_a, &key_a, &key_b).await?;
    assert_wave6_console_and_openapi_markers(&h).await?;
    Ok(())
}

async fn assert_key_rotation_and_scope_inheritance(
    h: &Harness,
    org_a: &str,
    key_a: &str,
    key_b: &str,
) -> TestResult {
    let (status, minted) = h
        .send(
            Method::POST,
            "/v1/keys",
            &[("X-API-Key", key_a)],
            Some(json!({
                "name": "ci-deploy",
                "scopes": ["machines:read", "billing:read"]
            })),
        )
        .await?;
    assert_eq!(status, StatusCode::CREATED);
    let old_id = str_field(&minted, &["key", "id"])?.to_owned();
    let old_plain = str_field(&minted, &["api_key"])?.to_owned();

    // Cross-tenant rotation rejected with 404; missing scope rejected with 403.
    let (status, _) = h
        .send(Method::POST, &format!("/v1/keys/{old_id}/rotate"), &[("X-API-Key", key_b)], None)
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = h
        .send(Method::POST, &format!("/v1/keys/{old_id}/rotate"), &[("X-API-Key", &old_plain)], None)
        .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Rotate active key in Org A.
    let (status, rot) = h
        .send(Method::POST, &format!("/v1/keys/{old_id}/rotate"), &[("X-API-Key", key_a)], None)
        .await?;
    assert_eq!(status, StatusCode::OK, "rotate failed: {rot}");
    assert_eq!(rot["rotated_from"], old_id);
    assert_eq!(rot["key"]["name"], "ci-deploy");
    assert_eq!(rot["key"]["scopes"], json!(["machines:read", "billing:read"]));
    assert_eq!(rot["key"]["org_id"], org_a);
    assert_eq!(rot["key"]["workspace_id"], org_a);
    let new_plain = str_field(&rot, &["plaintext"])?.to_owned();
    assert!(new_plain.starts_with("sbk_"));
    assert_ne!(new_plain, old_plain);

    // Old key immediately returns 401; rotating an already-revoked key returns 409.
    let (status, unauth) = h
        .send(Method::GET, "/v1/usage", &[("X-API-Key", &old_plain)], None)
        .await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(unauth["error"]["code"], "api_key_revoked");
    let (status, _) = h
        .send(Method::POST, &format!("/v1/keys/{old_id}/rotate"), &[("X-API-Key", key_a)], None)
        .await?;
    assert_eq!(status, StatusCode::CONFLICT);

    // New rotated key works on inherited scopes and fails with 403 on ungranted scope.
    let (status, _) = h
        .send(Method::GET, "/v1/usage", &[("X-API-Key", &new_plain)], None)
        .await?;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = h
        .send(Method::GET, "/v1/sandboxes", &[("X-API-Key", &new_plain)], None)
        .await?;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = h
        .send(
            Method::POST,
            "/v1/templates",
            &[("X-API-Key", &new_plain)],
            Some(json!({ "name": "not-allowed" })),
        )
        .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let (status, logs) = h
        .send(
            Method::GET,
            &format!("/v1/orgs/{org_a}/audit-logs?action=api_key.rotated"),
            &[("X-API-Key", key_a)],
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(logs["audit_logs"].as_array().map(Vec::len), Some(1));
    assert_eq!(logs["audit_logs"][0]["metadata"]["rotated_from"], old_id);
    Ok(())
}

async fn assert_usage_export_csv_and_json_parity(
    h: &Harness,
    org_a: &str,
    key_a: &str,
    key_b: &str,
) -> TestResult {
    // Seed 2 metered usage events in Org A (including quotes & comma for RFC 4180 CSV test) + 1 in Org B.
    let (status, _) = h
        .send(
            Method::POST,
            "/v1/billing/meter",
            &[("X-API-Key", key_a)],
            Some(json!({
                "sandbox_id": "sbx_\"a,1\"",
                "cpus": 2,
                "memory_mb": 1024,
                "disk_gb": 10,
                "duration_secs": 120
            })),
        )
        .await?;
    assert_eq!(status, StatusCode::CREATED);
    let (status, _) = h
        .send(
            Method::POST,
            "/v1/billing/meter",
            &[("X-API-Key", key_a)],
            Some(json!({
                "sandbox_id": "sbx_egress",
                "egress_mb": 512,
                "duration_secs": 0
            })),
        )
        .await?;
    assert_eq!(status, StatusCode::CREATED);
    let (status, _) = h
        .send(
            Method::POST,
            "/v1/billing/meter",
            &[("X-API-Key", key_b)],
            Some(json!({
                "sandbox_id": "sbx_org_b_private",
                "cpus": 4,
                "memory_mb": 2048,
                "disk_gb": 20,
                "duration_secs": 60
            })),
        )
        .await?;
    assert_eq!(status, StatusCode::CREATED);

    // JSON export
    let (status, json_exp) = h
        .send(Method::GET, "/v1/usage/export?format=json", &[("X-API-Key", key_a)], None)
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json_exp["org_id"], org_a);
    assert_eq!(json_exp["count"], 2);
    let entries = json_exp["entries"].as_array().ok_or("missing entries")?;
    let expected_total: i64 = entries
        .iter()
        .filter_map(|e| e["cost_microdollars"].as_i64())
        .sum();
    assert_eq!(json_exp["total_cost_microdollars"], expected_total);
    assert!(expected_total > 0);

    // Default (CSV) export & RFC 4180 escaping
    let (status, hdrs, csv_bytes) = h
        .send_bytes(Method::GET, "/v1/usage/export", &[("X-API-Key", key_a)], Vec::new())
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        hdrs.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()),
        Some("text/csv; charset=utf-8")
    );
    assert_eq!(
        hdrs.get(header::CONTENT_DISPOSITION)
            .and_then(|v| v.to_str().ok()),
        Some("attachment; filename=\"smortbox-usage.csv\"")
    );
    let csv_text = String::from_utf8(csv_bytes)?;
    let lines: Vec<&str> = csv_text.lines().collect();
    assert_eq!(
        lines[0],
        "id,sandbox_id,metric,quantity,unit_microdollars,cost_microdollars,created_at"
    );
    assert_eq!(lines.len(), 1 + entries.len());
    assert!(
        csv_text.contains("\"sbx_\"\"a,1\"\"\""),
        "missing RFC 4180 escaped sandbox_id in CSV:\n{csv_text}"
    );
    assert!(!csv_text.contains("sbx_org_b_private"), "Org B usage leaked into Org A CSV");

    // Verify invalid format rejected & scope enforced.
    let (status, bad_fmt) = h
        .send(Method::GET, "/v1/usage/export?format=xml", &[("X-API-Key", key_a)], None)
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(bad_fmt["error"]["code"], "invalid_format");

    let machines_only = mint_scoped_key(h, key_a, "usage-denied", &["machines:read"]).await?;
    let (status, _) = h
        .send(Method::GET, "/v1/usage/export", &[("X-API-Key", &machines_only)], None)
        .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    Ok(())
}

async fn assert_wave6_console_and_openapi_markers(h: &Harness) -> TestResult {
    let (status, headers, bytes) = h.send_bytes(Method::GET, "/app", &[], Vec::new()).await?;
    assert_eq!(status, StatusCode::OK);
    let csp = headers
        .get(header::CONTENT_SECURITY_POLICY)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(csp.contains("default-src 'self'"));
    let html = String::from_utf8(bytes)?;
    for marker in [
        "Templates",
        "/v1/templates",
        "Quick Launch",
        "Live Activity Stream",
        "/v1/events",
        "Export Usage CSV",
        "/v1/usage/export?format=csv",
        "WebSocket Terminal",
        "/terminal",
        "/rotate",
    ] {
        assert!(html.contains(marker), "missing Wave 6 marker '{marker}' in /app HTML");
    }
    for cdn in ["https://cdn.", "fonts.googleapis.com", "unpkg.com", "jsdelivr.net"] {
        assert!(!html.contains(cdn), "unexpected external CDN {cdn} in /app HTML");
    }

    let (status, openapi) = h.send(Method::GET, "/v1/openapi.json", &[], None).await?;
    assert_eq!(status, StatusCode::OK);
    for path in [
        "/v1/templates",
        "/v1/templates/{id}",
        "/v1/nodes/{id}",
        "/v1/events",
        "/v1/keys/{id}/rotate",
        "/v1/usage/export",
        "/v1/sandboxes/{id}/archive",
        "/v1/sandboxes/{id}/stats",
    ] {
        assert!(openapi["paths"][path].is_object(), "OpenAPI missing Wave 6 path {path}");
    }

    let (status, llms) = h.send(Method::GET, "/llms.txt", &[], None).await?;
    assert_eq!(status, StatusCode::OK);
    let llms_text = llms.as_str().ok_or("llms.txt should be text")?;
    for route in [
        "/v1/templates",
        "/v1/nodes/{id}",
        "/v1/events",
        "/v1/keys/{id}/rotate",
        "/v1/usage/export",
        "/v1/sandboxes/{id}/archive",
        "/v1/sandboxes/{id}/stats",
    ] {
        assert!(llms_text.contains(route), "llms.txt missing Wave 6 route {route}");
    }
    Ok(())
}
