#![allow(clippy::unwrap_used, clippy::too_many_lines)]

use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode, header};
use futures_util::{SinkExt, StreamExt};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use smortbox::api::{ApiKey, router};
use smortbox::fake::FakeOrchestrator;
use smortbox::public_url::PublicUrl;
use smortbox::sandboxes::{Limits, Sandboxes};
use smortbox::store::{Sandbox, Store};
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::{Error as WsError, Message as WsMessage};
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

#[tokio::test]
async fn cdp_discovery_rewrites_websocket_urls_and_supports_auto_start_and_auto_wake() {
    let app = app();
    let (cs, _, cb) = send(
        &app,
        authed(
            "POST",
            "/v1/sandboxes",
            Body::from(r#"{"name":"cdp-disc"}"#),
        ),
    )
    .await;
    assert_eq!(cs, StatusCode::CREATED);
    let sb: Sandbox = serde_json::from_slice(&cb).unwrap();
    let expected_path = format!("/v1/sandboxes/{}/browser/cdp", sb.id);

    // Unauthenticated discovery is refused with 401.
    let unauth = Request::builder()
        .method("GET")
        .uri(format!("{expected_path}/json/version"))
        .body(Body::empty())
        .unwrap();
    let (us, _, _) = send(&app, unauth).await;
    assert_eq!(us, StatusCode::UNAUTHORIZED);

    // GET /json/version without Host rewrites webSocketDebuggerUrl to relative path.
    let (vs, vh, vb) = send(
        &app,
        authed(
            "GET",
            &format!("{expected_path}/json/version"),
            Body::empty(),
        ),
    )
    .await;
    assert_eq!(vs, StatusCode::OK);
    assert_eq!(vh.get(header::CONTENT_TYPE).unwrap(), "application/json");
    assert_eq!(vh.get(header::X_CONTENT_TYPE_OPTIONS).unwrap(), "nosniff");
    let version: Value = serde_json::from_slice(&vb).unwrap();
    assert!(
        version["Browser"]
            .as_str()
            .unwrap()
            .contains("BloodBrowser")
    );
    assert_eq!(version["Protocol-Version"], "1.3");
    assert_eq!(version["webSocketDebuggerUrl"], expected_path);
    assert!(!String::from_utf8_lossy(&vb).contains("127.0.0.1:9224"));

    // GET /json/list with Host + X-Forwarded-Proto: https rewrites target URLs to wss://...
    let list_req = Request::builder()
        .method("GET")
        .uri(format!("{expected_path}/json/list"))
        .header("X-API-Key", KEY)
        .header(header::HOST, "node.example.com")
        .header("X-Forwarded-Proto", "https")
        .body(Body::empty())
        .unwrap();
    let (ls, lh, lb) = send(&app, list_req).await;
    assert_eq!(ls, StatusCode::OK);
    assert_eq!(lh.get(header::CONTENT_TYPE).unwrap(), "application/json");
    let targets: Value = serde_json::from_slice(&lb).unwrap();
    let targets = targets.as_array().unwrap();
    assert_eq!(targets.len(), 1);
    assert_eq!(targets[0]["id"], "blood-page-1");
    assert_eq!(
        targets[0]["webSocketDebuggerUrl"],
        format!("wss://node.example.com{expected_path}")
    );
    assert!(!String::from_utf8_lossy(&lb).contains("127.0.0.1:9224"));

    // Stopping Blood Browser and calling /json/version auto-starts Blood Browser in http+cdp mode.
    let (stops, _, _) = send(
        &app,
        authed(
            "POST",
            &format!("/v1/sandboxes/{}/browser/stop", sb.id),
            Body::empty(),
        ),
    )
    .await;
    assert_eq!(stops, StatusCode::OK);

    let (vs2, _, vb2) = send(
        &app,
        authed(
            "GET",
            &format!("{expected_path}/json/version"),
            Body::empty(),
        ),
    )
    .await;
    assert_eq!(vs2, StatusCode::OK);
    let version2: Value = serde_json::from_slice(&vb2).unwrap();
    assert_eq!(version2["webSocketDebuggerUrl"], expected_path);

    // Paused sandbox rejects CDP discovery without X-Auto-Wake and resumes with X-Auto-Wake: 1.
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

    let (paused_status, _, paused_body) = send(
        &app,
        authed(
            "GET",
            &format!("{expected_path}/json/version"),
            Body::empty(),
        ),
    )
    .await;
    assert_eq!(paused_status, StatusCode::CONFLICT);
    assert!(String::from_utf8_lossy(&paused_body).contains("paused"));

    let wake_req = Request::builder()
        .method("GET")
        .uri(format!("{expected_path}/json/version"))
        .header("X-API-Key", KEY)
        .header("X-Auto-Wake", "1")
        .body(Body::empty())
        .unwrap();
    let (ws, _, _) = send(&app, wake_req).await;
    assert_eq!(ws, StatusCode::OK);
}

#[tokio::test]
async fn cdp_live_websocket_tunnel_bridges_json_rpc_commands() {
    let router = app();
    let probe = router.clone();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });

    // Create sandbox via live HTTP/1.1 connection using axum's app or raw request.
    let (sb_id, ws_url) = {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpStream;

        let mut sock = TcpStream::connect(addr).await.unwrap();
        let body = r#"{"name":"cdp-ws"}"#;
        let req = format!(
            "POST /v1/sandboxes HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {KEY}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        sock.write_all(req.as_bytes()).await.unwrap();
        let mut resp = Vec::new();
        sock.read_to_end(&mut resp).await.unwrap();
        let text = String::from_utf8(resp).unwrap();
        let (_, resp_body) = text.split_once("\r\n\r\n").unwrap();
        let sb: Sandbox = serde_json::from_str(resp_body).unwrap();

        // Discover CDP WebSocket URL via live /json/version.
        let mut sock2 = TcpStream::connect(addr).await.unwrap();
        let req2 = format!(
            "GET /v1/sandboxes/{}/browser/cdp/json/version HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {KEY}\r\nConnection: close\r\n\r\n",
            sb.id
        );
        sock2.write_all(req2.as_bytes()).await.unwrap();
        let mut resp2 = Vec::new();
        sock2.read_to_end(&mut resp2).await.unwrap();
        let text2 = String::from_utf8(resp2).unwrap();
        let (_, body2) = text2.split_once("\r\n\r\n").unwrap();
        let version: Value = serde_json::from_str(body2).unwrap();
        let ws_url = version["webSocketDebuggerUrl"].as_str().unwrap().to_owned();
        assert_eq!(
            ws_url,
            format!("ws://{addr}/v1/sandboxes/{}/browser/cdp", sb.id)
        );
        (sb.id, ws_url)
    };

    // Connect real WebSocket client to the discovered CDP URL.
    let mut ws_req = ws_url.as_str().into_client_request().unwrap();
    ws_req
        .headers_mut()
        .insert("Authorization", format!("Bearer {KEY}").parse().unwrap());
    let (mut socket, upgrade_resp) = tokio_tungstenite::connect_async(ws_req).await.unwrap();
    assert_eq!(upgrade_resp.status(), StatusCode::SWITCHING_PROTOCOLS);

    // 1. Browser.getVersion
    socket
        .send(WsMessage::text(r#"{"id":1,"method":"Browser.getVersion"}"#))
        .await
        .unwrap();
    let msg1 = tokio::time::timeout(Duration::from_secs(5), socket.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let WsMessage::Text(text1) = msg1 else {
        panic!("expected text CDP response, got {msg1:?}");
    };
    let val1: Value = serde_json::from_str(text1.as_str()).unwrap();
    assert_eq!(val1["id"], 1);
    assert_eq!(val1["result"]["protocolVersion"], "1.3");
    assert!(
        val1["result"]["product"]
            .as_str()
            .unwrap()
            .contains("BloodBrowser")
    );

    // 2. Runtime.evaluate (1+1 -> 2)
    socket
        .send(WsMessage::text(
            r#"{"id":2,"method":"Runtime.evaluate","params":{"expression":"1+1"}}"#,
        ))
        .await
        .unwrap();
    let msg2 = tokio::time::timeout(Duration::from_secs(5), socket.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let WsMessage::Text(text2) = msg2 else {
        panic!("expected text CDP response, got {msg2:?}");
    };
    let val2: Value = serde_json::from_str(text2.as_str()).unwrap();
    assert_eq!(val2["id"], 2);
    assert_eq!(val2["result"]["result"]["type"], "number");
    assert_eq!(val2["result"]["result"]["value"], 2);

    // 3. Target.getTargets
    socket
        .send(WsMessage::text(r#"{"id":3,"method":"Target.getTargets"}"#))
        .await
        .unwrap();
    let msg3 = tokio::time::timeout(Duration::from_secs(5), socket.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let WsMessage::Text(text3) = msg3 else {
        panic!("expected text CDP response, got {msg3:?}");
    };
    let val3: Value = serde_json::from_str(text3.as_str()).unwrap();
    assert_eq!(val3["id"], 3);
    assert_eq!(val3["result"]["targetInfos"][0]["targetId"], "blood-page-1");

    // 4. Generic CDP command acknowledgment
    socket
        .send(WsMessage::text(r#"{"id":4,"method":"Page.enable"}"#))
        .await
        .unwrap();
    let msg4 = tokio::time::timeout(Duration::from_secs(5), socket.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let WsMessage::Text(text4) = msg4 else {
        panic!("expected text CDP response, got {msg4:?}");
    };
    let val4: Value = serde_json::from_str(text4.as_str()).unwrap();
    assert_eq!(
        val4,
        json!({ "id": 4, "result": { "ok": true, "engine": "blood-browser" } })
    );

    // Cleanly close WebSocket.
    socket.send(WsMessage::Close(None)).await.unwrap();
    let _ = tokio::time::timeout(Duration::from_secs(5), socket.close(None)).await;

    // Auth and error status checks on the WebSocket route.
    for (target_id, key, expected_status) in [
        (sb_id.as_str(), "wrong-key", 401),
        ("missing-sandbox", KEY, 404),
    ] {
        let url = format!("ws://{addr}/v1/sandboxes/{target_id}/browser/cdp");
        let mut bad_req = url.into_client_request().unwrap();
        bad_req
            .headers_mut()
            .insert("Authorization", format!("Bearer {key}").parse().unwrap());
        let Err(WsError::Http(resp)) = tokio_tungstenite::connect_async(bad_req).await else {
            panic!("expected HTTP rejection for {target_id}");
        };
        assert_eq!(resp.status(), expected_status);
    }

    // Plain non-WebSocket HTTP GET to /browser/cdp returns 400.
    let plain = Request::builder()
        .method("GET")
        .uri(format!("/v1/sandboxes/{sb_id}/browser/cdp"))
        .header("X-API-Key", KEY)
        .body(Body::empty())
        .unwrap();
    let (ps, _, _) = send(&probe, plain).await;
    assert_eq!(ps, StatusCode::BAD_REQUEST);

    server.abort();
}

#[tokio::test]
async fn prometheus_metrics_endpoint_requires_auth_and_reports_live_node_state() {
    let app = app();

    // Unauthenticated request returns 401 with WWW-Authenticate: Bearer.
    let unauth = Request::builder()
        .method("GET")
        .uri("/metrics")
        .body(Body::empty())
        .unwrap();
    let (us, uh, _) = send(&app, unauth).await;
    assert_eq!(us, StatusCode::UNAUTHORIZED);
    assert_eq!(uh.get(header::WWW_AUTHENTICATE).unwrap(), "Bearer");

    // Wrong API key also returns 401.
    let wrong = Request::builder()
        .method("GET")
        .uri("/metrics")
        .header("Authorization", "Bearer wrong-key")
        .body(Body::empty())
        .unwrap();
    let (ws, _, _) = send(&app, wrong).await;
    assert_eq!(ws, StatusCode::UNAUTHORIZED);

    // Create 2 sandboxes: one running (2 vCPUs, 1024 MiB), one paused, plus 1 snapshot.
    let (s1, _, b1) = send(
        &app,
        authed(
            "POST",
            "/v1/sandboxes",
            Body::from(r#"{"name":"run-one","cpus":2,"memory_mb":1024}"#),
        ),
    )
    .await;
    assert_eq!(s1, StatusCode::CREATED);
    let sb1: Sandbox = serde_json::from_slice(&b1).unwrap();

    let (s2, _, b2) = send(
        &app,
        authed(
            "POST",
            "/v1/sandboxes",
            Body::from(r#"{"name":"pause-one","cpus":1,"memory_mb":512}"#),
        ),
    )
    .await;
    assert_eq!(s2, StatusCode::CREATED);
    let sb2: Sandbox = serde_json::from_slice(&b2).unwrap();

    let (ps, _, _) = send(
        &app,
        authed(
            "POST",
            &format!("/v1/sandboxes/{}/pause", sb2.id),
            Body::empty(),
        ),
    )
    .await;
    assert_eq!(ps, StatusCode::OK);

    let (ss, _, _) = send(
        &app,
        authed(
            "POST",
            &format!("/v1/sandboxes/{}/snapshot", sb1.id),
            Body::from(r#"{"name":"snap-one"}"#),
        ),
    )
    .await;
    assert_eq!(ss, StatusCode::CREATED);

    // Scrape /metrics with valid Bearer token.
    let scrape1 = Request::builder()
        .method("GET")
        .uri("/metrics")
        .header("Authorization", format!("Bearer {KEY}"))
        .body(Body::empty())
        .unwrap();
    let (ms, mh, mb) = send(&app, scrape1).await;
    assert_eq!(ms, StatusCode::OK);
    assert_eq!(
        mh.get(header::CONTENT_TYPE).unwrap(),
        "text/plain; version=0.0.4; charset=utf-8"
    );
    let text = String::from_utf8(mb).unwrap();

    for expected_line in [
        "# TYPE smortbox_sandboxes_total gauge",
        "smortbox_sandboxes_total{state=\"running\"} 1",
        "smortbox_sandboxes_total{state=\"paused\"} 1",
        "smortbox_sandboxes_total{state=\"starting\"} 0",
        "smortbox_sandboxes_total{state=\"stopping\"} 0",
        "smortbox_sandboxes_total{state=\"failed\"} 0",
        "smortbox_vcpus_used 2",
        "smortbox_vcpus_limit 16",
        "smortbox_memory_mb_used 1024",
        "smortbox_memory_mb_limit 8192",
        "smortbox_snapshots_total 1",
        "# TYPE smortbox_http_requests_total counter",
        "# TYPE smortbox_uptime_seconds gauge",
    ] {
        assert!(
            text.lines().any(|line| line == expected_line),
            "missing metric line `{expected_line}` in:\n{text}"
        );
    }

    let reqs_1: u64 = text
        .lines()
        .find_map(|line| line.strip_prefix("smortbox_http_requests_total "))
        .unwrap()
        .parse()
        .unwrap();
    assert!(reqs_1 >= 7, "expected at least 7 requests, got {reqs_1}");

    let uptime: f64 = text
        .lines()
        .find_map(|line| line.strip_prefix("smortbox_uptime_seconds "))
        .unwrap()
        .parse()
        .unwrap();
    assert!(uptime.is_finite() && uptime >= 0.0);

    // Scraping /metrics a second time increments smortbox_http_requests_total.
    let (ms2, _, mb2) = send(&app, authed("GET", "/metrics", Body::empty())).await;
    assert_eq!(ms2, StatusCode::OK);
    let text2 = String::from_utf8(mb2).unwrap();
    let reqs_2: u64 = text2
        .lines()
        .find_map(|line| line.strip_prefix("smortbox_http_requests_total "))
        .unwrap()
        .parse()
        .unwrap();
    assert_eq!(reqs_2, reqs_1 + 1);
}
