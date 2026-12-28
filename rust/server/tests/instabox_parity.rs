#![allow(clippy::unwrap_used, clippy::too_many_lines)]

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use smortbox::api::{ApiKey, router};
use smortbox::crypto::VaultKey;
use smortbox::fake::FakeOrchestrator;
use smortbox::public_url::PublicUrl;
use smortbox::sandboxes::{Limits, Sandboxes};
use smortbox::store::{Sandbox, Store};
use tower::ServiceExt;

const KEY: &str = "test-key-0123456789-0123456789-abc";

fn app() -> Router {
    let store = Store::in_memory()
        .unwrap()
        .with_vault_key(VaultKey::from_passphrase("master-vault-passphrase-123456"));
    let limits = Limits {
        max_sandboxes: 5,
        cpus: 16,
        memory_mb: 8192,
        min_free_memory_mb: 0,
        max_saved: 5,
    };
    let sandboxes = Sandboxes::new(store, FakeOrchestrator::default(), limits);
    let previews: PublicUrl = "http://preview.localhost:8080".parse().unwrap();
    router(sandboxes, ApiKey::new(KEY).unwrap(), previews)
}

async fn send(app: &Router, request: Request<Body>) -> (StatusCode, Vec<u8>) {
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    (status, body.to_vec())
}

fn authed(method: &str, uri: &str, body: Body) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(uri)
        .header("X-API-Key", KEY)
        .body(body)
        .unwrap()
}

#[tokio::test]
async fn x_api_key_idempotency_and_confirm_delete_work() {
    let app = app();

    // Create with Idempotency-Key + X-API-Key
    let req1 = Request::builder()
        .method("POST")
        .uri("/v1/sandboxes")
        .header("X-API-Key", KEY)
        .header("Idempotency-Key", "idem-create-1")
        .body(Body::from(r#"{"name":"alpha"}"#))
        .unwrap();
    let (s1, b1) = send(&app, req1).await;
    assert_eq!(s1, StatusCode::CREATED);
    let sb1: Sandbox = serde_json::from_slice(&b1).unwrap();

    // Retry with same Idempotency-Key returns exact same sandbox without creating a second one.
    let req2 = Request::builder()
        .method("POST")
        .uri("/v1/sandboxes")
        .header("X-API-Key", KEY)
        .header("Idempotency-Key", "idem-create-1")
        .body(Body::from(r#"{"name":"alpha"}"#))
        .unwrap();
    let (s2, b2) = send(&app, req2).await;
    assert_eq!(s2, StatusCode::CREATED);
    let sb2: Sandbox = serde_json::from_slice(&b2).unwrap();
    assert_eq!(sb1.id, sb2.id);

    // Wrong X-Confirm-Delete returns 409 delete_confirmation_required.
    let bad_del = Request::builder()
        .method("DELETE")
        .uri(format!("/v1/sandboxes/{}", sb1.id))
        .header("X-API-Key", KEY)
        .header("X-Confirm-Delete", "wrong-name")
        .body(Body::empty())
        .unwrap();
    let (sd, bd) = send(&app, bad_del).await;
    assert_eq!(sd, StatusCode::CONFLICT);
    assert!(String::from_utf8_lossy(&bd).contains("delete_confirmation_required"));

    // Exact name in X-Confirm-Delete succeeds.
    let ok_del = Request::builder()
        .method("DELETE")
        .uri(format!("/v1/sandboxes/{}", sb1.id))
        .header("X-API-Key", KEY)
        .header("X-Confirm-Delete", "alpha")
        .body(Body::empty())
        .unwrap();
    let (sd2, _) = send(&app, ok_del).await;
    assert_eq!(sd2, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn exec_argv_sse_streaming_and_auto_wake() {
    let app = app();
    let (_, b) = send(
        &app,
        authed("POST", "/v1/sandboxes", Body::from(r#"{"name":"dev"}"#)),
    )
    .await;
    let sb: Sandbox = serde_json::from_slice(&b).unwrap();

    // Shell-less argv exec + SSE streaming
    let req = Request::builder()
        .method("POST")
        .uri(format!("/v1/sandboxes/{}/exec", sb.id))
        .header("X-API-Key", KEY)
        .header(header::ACCEPT, "text/event-stream")
        .body(Body::from(r#"{"argv":["echo","hi","$X"]}"#))
        .unwrap();
    let (status, body) = send(&app, req).await;
    assert_eq!(status, StatusCode::OK);
    let text = String::from_utf8(body).unwrap();
    assert!(text.contains("event: stdout"));
    assert!(text.contains("fake-argv: echo hi $X"));
    assert!(text.contains("event: exit"));

    // Pause sandbox, then exec with X-Auto-Wake: 1 transparently resumes and runs!
    let (ps, _) = send(
        &app,
        authed(
            "POST",
            &format!("/v1/sandboxes/{}/pause", sb.id),
            Body::empty(),
        ),
    )
    .await;
    assert_eq!(ps, StatusCode::OK);

    let wake_req = Request::builder()
        .method("POST")
        .uri(format!("/v1/sandboxes/{}/exec", sb.id))
        .header("X-API-Key", KEY)
        .header("X-Auto-Wake", "1")
        .body(Body::from(r#"{"command":"uptime"}"#))
        .unwrap();
    let (ws, wb) = send(&app, wake_req).await;
    assert_eq!(ws, StatusCode::OK);
    assert!(String::from_utf8_lossy(&wb).contains("fake: uptime"));
}

#[tokio::test]
async fn streaming_large_files_desktop_resize_and_restore() {
    let app = app();
    let (_, b) = send(
        &app,
        authed("POST", "/v1/sandboxes", Body::from(r#"{"name":"box1"}"#)),
    )
    .await;
    let sb: Sandbox = serde_json::from_slice(&b).unwrap();

    // Stream a 6 MiB file (larger than the 5 MiB single-frame limit!) over /files/content.
    let payload = vec![b'Z'; 6 * 1024 * 1024];
    let (ws, _) = send(
        &app,
        authed(
            "PUT",
            &format!("/v1/sandboxes/{}/files/content?path=/work/big.bin", sb.id),
            Body::from(payload.clone()),
        ),
    )
    .await;
    assert_eq!(ws, StatusCode::NO_CONTENT);
    let (rs, got) = send(
        &app,
        authed(
            "GET",
            &format!("/v1/sandboxes/{}/files/content?path=/work/big.bin", sb.id),
            Body::empty(),
        ),
    )
    .await;
    assert_eq!(rs, StatusCode::OK);
    assert_eq!(got.len(), payload.len());

    // Desktop start + action + screenshot
    let (ds, _) = send(
        &app,
        authed(
            "POST",
            &format!("/v1/sandboxes/{}/desktop/start", sb.id),
            Body::from(r#"{"width":1440,"height":900}"#),
        ),
    )
    .await;
    assert_eq!(ds, StatusCode::OK);
    let (sc, png) = send(
        &app,
        authed(
            "GET",
            &format!("/v1/sandboxes/{}/desktop/screenshot", sb.id),
            Body::empty(),
        ),
    )
    .await;
    assert_eq!(sc, StatusCode::OK);
    assert!(png.starts_with(b"\x89PNG"));

    // Snapshot -> modify -> in-place restore -> original content returns!
    let (_, snap_b) = send(
        &app,
        authed(
            "POST",
            &format!("/v1/sandboxes/{}/snapshot", sb.id),
            Body::from(r#"{"name":"clean"}"#),
        ),
    )
    .await;
    let snap: Value = serde_json::from_slice(&snap_b).unwrap();
    let snap_id = snap["id"].as_str().unwrap();

    let _ = send(
        &app,
        authed(
            "PUT",
            &format!("/v1/sandboxes/{}/files?path=/work/after.txt", sb.id),
            Body::from("dirty"),
        ),
    )
    .await;
    let (rest_s, _) = send(
        &app,
        authed(
            "POST",
            &format!("/v1/sandboxes/{}/restore", sb.id),
            Body::from(json!({ "snapshot": snap_id }).to_string()),
        ),
    )
    .await;
    assert_eq!(rest_s, StatusCode::OK);
    let (after_s, _) = send(
        &app,
        authed(
            "GET",
            &format!("/v1/sandboxes/{}/files?path=/work/after.txt", sb.id),
            Body::empty(),
        ),
    )
    .await;
    assert_eq!(after_s, StatusCode::NOT_FOUND);

    // Resize with restart: true
    let (rz_s, rz_b) = send(
        &app,
        authed(
            "POST",
            &format!("/v1/sandboxes/{}/resize", sb.id),
            Body::from(r#"{"cpus":4,"memory_mb":2048,"restart":true}"#),
        ),
    )
    .await;
    assert_eq!(rz_s, StatusCode::OK);
    let resized: Sandbox = serde_json::from_slice(&rz_b).unwrap();
    assert_eq!(resized.cpus, 4);
    assert_eq!(resized.memory_mb, 2048);
}

#[tokio::test]
async fn org_secrets_and_webhooks_crud() {
    let app = app();

    // Upsert encrypted org secret
    let (ss, sb) = send(
        &app,
        authed(
            "POST",
            "/v1/secrets",
            Body::from(r#"{"name":"openai","host":"api.openai.com","header":"Authorization","value":"Bearer sk-secret"}"#),
        ),
    )
    .await;
    assert_eq!(ss, StatusCode::CREATED);
    let sec: Value = serde_json::from_slice(&sb).unwrap();
    assert!(sec["placeholder"].as_str().unwrap().starts_with("sbsec_"));
    assert!(!String::from_utf8_lossy(&sb).contains("sk-secret"));

    let (ls, lb) = send(&app, authed("GET", "/v1/secrets", Body::empty())).await;
    assert_eq!(ls, StatusCode::OK);
    assert!(String::from_utf8_lossy(&lb).contains("openai"));
    assert!(!String::from_utf8_lossy(&lb).contains("sk-secret"));

    // Create & list webhooks
    let (ws, wb) = send(
        &app,
        authed(
            "POST",
            "/v1/webhooks",
            Body::from(r#"{"url":"https://example.com/hook","events":["sandbox.started","sandbox.deleted"]}"#),
        ),
    )
    .await;
    assert_eq!(ws, StatusCode::CREATED);
    let hook: Value = serde_json::from_slice(&wb).unwrap();
    let hook_id = hook["id"].as_str().unwrap();
    assert!(hook["secret"].as_str().unwrap().starts_with("whsec_"));

    let (_, list_b) = send(&app, authed("GET", "/v1/webhooks", Body::empty())).await;
    assert!(!String::from_utf8_lossy(&list_b).contains("whsec_"));

    let (ds, _) = send(
        &app,
        authed("DELETE", &format!("/v1/webhooks/{hook_id}"), Body::empty()),
    )
    .await;
    assert_eq!(ds, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn auto_suspend_oci_import_and_jailer_args() {
    use smortbox::config::JailerConfig;
    use smortbox::firecracker::build_jailer_args;
    use std::path::Path;

    let app = app();
    let (_, b) = send(
        &app,
        authed("POST", "/v1/sandboxes", Body::from(r#"{"name":"idlebox"}"#)),
    )
    .await;
    let sb: Sandbox = serde_json::from_slice(&b).unwrap();

    // Configure idle auto-suspend
    let (as_s, as_b) = send(
        &app,
        authed(
            "POST",
            &format!("/v1/sandboxes/{}/auto-suspend", sb.id),
            Body::from(r#"{"idle_minutes":15}"#),
        ),
    )
    .await;
    assert_eq!(as_s, StatusCode::OK);
    let as_json: Value = serde_json::from_slice(&as_b).unwrap();
    assert_eq!(as_json["idle_minutes"], 15);

    // Import OCI image into a bootable snapshot
    let (im_s, im_b) = send(
        &app,
        authed(
            "POST",
            "/v1/snapshots/import",
            Body::from(r#"{"image":"node:22-slim","name":"node22"}"#),
        ),
    )
    .await;
    assert_eq!(im_s, StatusCode::CREATED);
    let snap: Value = serde_json::from_slice(&im_b).unwrap();
    assert_eq!(snap["image"], "node:22-slim");
    assert_eq!(snap["name"], "node22");

    // Start a sandbox from the imported OCI snapshot
    let snap_id = snap["id"].as_str().unwrap();
    let (cs, cb) = send(
        &app,
        authed(
            "POST",
            "/v1/sandboxes",
            Body::from(json!({ "snapshot": snap_id, "name": "from-oci" }).to_string()),
        ),
    )
    .await;
    assert_eq!(cs, StatusCode::CREATED);
    let from_oci: Sandbox = serde_json::from_slice(&cb).unwrap();
    assert_eq!(from_oci.image, "node:22-slim");

    // Reject invalid OCI reference
    let (bad_s, _) = send(
        &app,
        authed(
            "POST",
            "/v1/snapshots/import",
            Body::from(r#"{"image":"bad image; rm -rf /","name":"bad"}"#),
        ),
    )
    .await;
    assert_eq!(bad_s, StatusCode::BAD_REQUEST);

    // Verify per-slot Firecracker jailer UID/GID/chroot isolation args
    let jailer = JailerConfig {
        binary: "/usr/local/bin/jailer".into(),
        uid_base: 20_000,
        gid_base: 20_000,
        chroot_base_dir: "/srv/jailer".into(),
    };
    let args = build_jailer_args(
        &jailer,
        "sb_abc",
        7,
        Path::new("/usr/local/bin/firecracker"),
    );
    assert!(args.windows(2).any(|w| w == ["--uid", "20007"]));
    assert!(args.windows(2).any(|w| w == ["--gid", "20007"]));
    assert!(
        args.windows(2)
            .any(|w| w == ["--chroot-base-dir", "/srv/jailer"])
    );
    assert!(args.windows(2).any(|w| w == ["--seccomp-level", "2"]));
}
