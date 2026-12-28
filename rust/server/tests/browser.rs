#![allow(clippy::unwrap_used, clippy::too_many_lines)]

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode, header};
use http_body_util::BodyExt;
use serde_json::Value;
use smortbox::api::{ApiKey, router};
use smortbox::fake::FakeOrchestrator;
use smortbox::public_url::PublicUrl;
use smortbox::sandboxes::{Limits, Sandboxes};
use smortbox::store::{Sandbox, Store};
use tower::ServiceExt;

const KEY: &str = "test-key-0123456789-0123456789-abc";

fn app() -> Router {
    let store = Store::in_memory().unwrap();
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

async fn send(app: &Router, request: Request<Body>) -> (StatusCode, HeaderMap, Vec<u8>) {
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    (status, headers, body.to_vec())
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
async fn browser_lifecycle_and_all_operations_work() {
    let app = app();
    let (cs, _, cb) = send(
        &app,
        authed("POST", "/v1/sandboxes", Body::from(r#"{"name":"web"}"#)),
    )
    .await;
    assert_eq!(cs, StatusCode::CREATED);
    let sb: Sandbox = serde_json::from_slice(&cb).unwrap();
    let base = format!("/v1/sandboxes/{}/browser", sb.id);

    // Start Blood Browser with http + cdp modes
    let (s, h, b) = send(
        &app,
        authed(
            "POST",
            &format!("{base}/start"),
            Body::from(r#"{"modes":["http","cdp"]}"#),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(h.get(header::X_CONTENT_TYPE_OPTIONS).unwrap(), "nosniff");
    let started: Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(started["engine"], "blood-browser");
    assert_eq!(started["running"], true);
    assert_eq!(started["http_port"], 9222);
    assert_eq!(started["cdp_port"], 9224);
    assert_eq!(started["modes"], serde_json::json!(["http", "cdp"]));

    // Status reflects running state
    let (s, _, b) = send(
        &app,
        authed("GET", &format!("{base}/status"), Body::empty()),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let st: Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(st["engine"], "blood-browser");
    assert_eq!(st["running"], true);
    assert_eq!(st["http_port"], 9222);
    assert_eq!(st["cdp_port"], 9224);

    // Markdown operation
    let (s, h, b) = send(
        &app,
        authed(
            "POST",
            &format!("{base}/markdown"),
            Body::from(r#"{"url":"https://example.com"}"#),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(h.get(header::CONTENT_TYPE).unwrap(), "application/json");
    assert_eq!(h.get(header::X_CONTENT_TYPE_OPTIONS).unwrap(), "nosniff");
    let md: Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(md["url"], "https://example.com");
    assert!(md["markdown"].as_str().unwrap().contains("Example Domain"));

    // Screenshot operation returns PNG bytes with image/png + nosniff
    let (s, h, b) = send(
        &app,
        authed(
            "POST",
            &format!("{base}/screenshot"),
            Body::from(r#"{"url":"https://example.com"}"#),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(h.get(header::CONTENT_TYPE).unwrap(), "image/png");
    assert_eq!(h.get(header::X_CONTENT_TYPE_OPTIONS).unwrap(), "nosniff");
    assert!(b.starts_with(b"\x89PNG\r\n\x1a\n"));

    // PDF operation returns %PDF-1.4 bytes with application/pdf + nosniff
    let (s, h, b) = send(
        &app,
        authed(
            "POST",
            &format!("{base}/pdf"),
            Body::from(r#"{"url":"https://example.com"}"#),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(h.get(header::CONTENT_TYPE).unwrap(), "application/pdf");
    assert_eq!(h.get(header::X_CONTENT_TYPE_OPTIONS).unwrap(), "nosniff");
    assert!(b.starts_with(b"%PDF-1.4\n"));

    // Render and remaining structured JSON operations
    for op in [
        "render", "html", "text", "links", "metadata", "tables", "extract", "evaluate",
    ] {
        let (s, h, b) = send(
            &app,
            authed(
                "POST",
                &format!("{base}/{op}"),
                Body::from(r#"{"url":"https://example.com"}"#),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "op {op} failed");
        assert_eq!(h.get(header::CONTENT_TYPE).unwrap(), "application/json");
        assert_eq!(h.get(header::X_CONTENT_TYPE_OPTIONS).unwrap(), "nosniff");
        let val: Value = serde_json::from_slice(&b).unwrap();
        assert_eq!(val["engine"], "blood-browser");
    }

    // Stop Blood Browser
    let (s, _, b) = send(&app, authed("POST", &format!("{base}/stop"), Body::empty())).await;
    assert_eq!(s, StatusCode::OK);
    let stopped: Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(stopped["running"], false);

    // Status now reports stopped
    let (s, _, b) = send(
        &app,
        authed("GET", &format!("{base}/status"), Body::empty()),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let st2: Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(st2["running"], false);
}

#[tokio::test]
async fn browser_rejects_unknown_op_and_invalid_mode_and_supports_auto_wake() {
    let app = app();
    let (_, _, cb) = send(
        &app,
        authed("POST", "/v1/sandboxes", Body::from(r#"{"name":"wake"}"#)),
    )
    .await;
    let sb: Sandbox = serde_json::from_slice(&cb).unwrap();
    let base = format!("/v1/sandboxes/{}/browser", sb.id);

    // Unknown op returns 400
    let (s, _, b) = send(
        &app,
        authed("POST", &format!("{base}/unknown"), Body::from("{}")),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(String::from_utf8_lossy(&b).contains("invalid_browser_op"));

    // Invalid mode on start returns 400
    let (s, _, b) = send(
        &app,
        authed(
            "POST",
            &format!("{base}/start"),
            Body::from(r#"{"modes":["bogus"]}"#),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(String::from_utf8_lossy(&b).contains("invalid_browser_mode"));

    // Configure auto-suspend and pause sandbox
    let (as_s, _, _) = send(
        &app,
        authed(
            "POST",
            &format!("/v1/sandboxes/{}/auto-suspend", sb.id),
            Body::from(r#"{"idle_minutes":10}"#),
        ),
    )
    .await;
    assert_eq!(as_s, StatusCode::OK);

    let (ps, _, _) = send(
        &app,
        authed(
            "POST",
            &format!("/v1/sandboxes/{}/pause", sb.id),
            Body::empty(),
        ),
    )
    .await;
    assert_eq!(ps, StatusCode::OK);

    // Without X-Auto-Wake, browser op on paused sandbox returns 409 paused
    let (cs, _, cb) = send(
        &app,
        authed(
            "POST",
            &format!("{base}/markdown"),
            Body::from(r#"{"url":"https://example.com"}"#),
        ),
    )
    .await;
    assert_eq!(cs, StatusCode::CONFLICT);
    assert!(String::from_utf8_lossy(&cb).contains("paused"));

    // With X-Auto-Wake: 1, transparently resumes sandbox and runs /browser/markdown
    let wake_req = Request::builder()
        .method("POST")
        .uri(format!("{base}/markdown"))
        .header("X-API-Key", KEY)
        .header("X-Auto-Wake", "1")
        .body(Body::from(r#"{"url":"https://example.com"}"#))
        .unwrap();
    let (ws, _, wb) = send(&app, wake_req).await;
    assert_eq!(ws, StatusCode::OK);
    let md: Value = serde_json::from_slice(&wb).unwrap();
    assert_eq!(md["engine"], "blood-browser");

    // Pause again and wake via X-Auto-Wake: true on /browser/status
    let (ps2, _, _) = send(
        &app,
        authed(
            "POST",
            &format!("/v1/sandboxes/{}/pause", sb.id),
            Body::empty(),
        ),
    )
    .await;
    assert_eq!(ps2, StatusCode::OK);

    let wake_status = Request::builder()
        .method("GET")
        .uri(format!("{base}/status"))
        .header("X-API-Key", KEY)
        .header("X-Auto-Wake", "true")
        .body(Body::empty())
        .unwrap();
    let (ws2, _, wb2) = send(&app, wake_status).await;
    assert_eq!(ws2, StatusCode::OK);
    let st: Value = serde_json::from_slice(&wb2).unwrap();
    assert_eq!(st["running"], true);
}
