#![allow(clippy::unwrap_used, clippy::expect_used, clippy::too_many_lines)]

use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode, header};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use smortbox::api::{ApiKey, router};
use smortbox::archive::{
    ArchiveDownloadJson, ArchiveEntry, ArchiveUploadResult, base64_decode, base64_encode,
    decode_tar, encode_tar,
};
use smortbox::fake::FakeOrchestrator;
use smortbox::public_url::PublicUrl;
use smortbox::sandboxes::{Limits, NodeEvent, SandboxStats, Sandboxes};
use smortbox::store::{Sandbox, State, Store};
use tower::ServiceExt;

const KEY: &str = "test-key-0123456789-0123456789-abc";

fn app() -> Router {
    let store = Store::in_memory().unwrap();
    let limits = Limits {
        max_sandboxes: 8,
        cpus: 16,
        memory_mb: 8192,
        min_free_memory_mb: 0,
        max_saved: 8,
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

/// Helper that builds a raw POSIX USTAR tar block with an arbitrary (possibly malicious) path.
fn raw_tar_with_path(path: &str, payload: &[u8]) -> Vec<u8> {
    let mut header = [0u8; 512];
    header[..path.len()].copy_from_slice(path.as_bytes());
    header[100..108].copy_from_slice(b"0000644\0");
    header[108..116].copy_from_slice(b"0000000\0");
    header[116..124].copy_from_slice(b"0000000\0");
    header[124..136].copy_from_slice(format!("{:011o}\0", payload.len()).as_bytes());
    header[136..148].copy_from_slice(b"00000000000\0");
    header[148..156].copy_from_slice(b"        ");
    header[156] = b'0';
    header[257..263].copy_from_slice(b"ustar\0");
    header[263..265].copy_from_slice(b"00");
    let sum: u32 = header.iter().map(|&b| u32::from(b)).sum();
    header[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());

    let mut out = Vec::new();
    out.extend_from_slice(&header);
    out.extend_from_slice(payload);
    let rem = payload.len() % 512;
    if rem != 0 {
        out.resize(out.len() + (512 - rem), 0);
    }
    out.resize(out.len() + 1024, 0);
    out
}

async fn next_sse_chunk(body: &mut Body) -> String {
    let frame = tokio::time::timeout(Duration::from_secs(3), body.frame())
        .await
        .expect("timed out waiting for SSE frame")
        .expect("SSE stream ended unexpectedly")
        .expect("SSE frame error");
    let bytes = frame.into_data().expect("expected SSE data frame");
    String::from_utf8(bytes.to_vec()).unwrap()
}

fn parse_sse_event(chunk: &str) -> (String, NodeEvent) {
    let mut event_name = None;
    let mut data_line = None;
    for line in chunk.lines() {
        if let Some(ev) = line.strip_prefix("event: ") {
            event_name = Some(ev.to_owned());
        } else if let Some(data) = line.strip_prefix("data: ") {
            data_line = Some(data.to_owned());
        }
    }
    let name = event_name.expect("missing event: line");
    let json = data_line.expect("missing data: line");
    let parsed: NodeEvent = serde_json::from_str(&json).unwrap();
    (name, parsed)
}

#[tokio::test]
async fn workspace_archive_tar_and_json_roundtrip_and_traversal_guard() {
    let app = app();
    let (cs, _, cb) = send(
        &app,
        authed("POST", "/v1/sandboxes", Body::from(r#"{"name":"arch"}"#)),
    )
    .await;
    assert_eq!(cs, StatusCode::CREATED);
    let sb: Sandbox = serde_json::from_slice(&cb).unwrap();

    let binary_payload: Vec<u8> = (0u8..=255).cycle().take(1200).collect();
    let long_rel = "packages/workspace_long_segment_alpha/subdirectory_beta_segment/nested_gamma_component/ustar_prefix_verification/config_payload.bin";
    assert!(long_rel.len() > 100);

    let tar_bytes = encode_tar(&[
        ArchiveEntry::directory("src"),
        ArchiveEntry::file("README.md", b"# Hello Archive\n".to_vec()),
        ArchiveEntry::file("src/lib.rs", b"pub fn answer() -> u32 { 42 }\n".to_vec()),
        ArchiveEntry::file(long_rel, binary_payload.clone()),
    ])
    .unwrap();

    // Upload raw tar to default /workspace
    let upload_req = Request::builder()
        .method("POST")
        .uri(format!("/v1/sandboxes/{}/archive?path=/workspace", sb.id))
        .header("X-API-Key", KEY)
        .header(header::CONTENT_TYPE, "application/x-tar")
        .body(Body::from(tar_bytes))
        .unwrap();
    let (us, _, ub) = send(&app, upload_req).await;
    assert_eq!(us, StatusCode::OK);
    let uploaded: ArchiveUploadResult = serde_json::from_slice(&ub).unwrap();
    assert_eq!(uploaded.path, "/workspace");
    assert_eq!(uploaded.files_written, 3);
    assert_eq!(
        uploaded.bytes_written,
        (b"# Hello Archive\n".len()
            + b"pub fn answer() -> u32 { 42 }\n".len()
            + binary_payload.len()) as u64
    );
    assert_eq!(
        uploaded.paths,
        vec![
            "/workspace/README.md",
            "/workspace/src/lib.rs",
            &format!("/workspace/{long_rel}"),
        ]
    );

    // Verify extracted files via existing GET /files
    let (fs1, _, fb1) = send(
        &app,
        authed(
            "GET",
            &format!("/v1/sandboxes/{}/files?path=/workspace/src/lib.rs", sb.id),
            Body::empty(),
        ),
    )
    .await;
    assert_eq!(fs1, StatusCode::OK);
    assert_eq!(fb1, b"pub fn answer() -> u32 { 42 }\n");

    let (fs2, _, fb2) = send(
        &app,
        authed(
            "GET",
            &format!("/v1/sandboxes/{}/files?path=/workspace/{long_rel}", sb.id),
            Body::empty(),
        ),
    )
    .await;
    assert_eq!(fs2, StatusCode::OK);
    assert_eq!(fb2, binary_payload);

    // Download as POSIX USTAR tar and verify byte-for-byte parity
    let (ds, dh, db) = send(
        &app,
        authed(
            "GET",
            &format!("/v1/sandboxes/{}/archive?path=/workspace", sb.id),
            Body::empty(),
        ),
    )
    .await;
    assert_eq!(ds, StatusCode::OK);
    assert_eq!(dh.get(header::CONTENT_TYPE).unwrap(), "application/x-tar");
    let decoded = decode_tar(&db).unwrap();
    assert_eq!(decoded.len(), 3);
    assert_eq!(decoded[0].path, "README.md");
    assert_eq!(decoded[0].data, b"# Hello Archive\n");
    assert_eq!(decoded[1].path, long_rel);
    assert_eq!(decoded[1].data, binary_payload);
    assert_eq!(decoded[2].path, "src/lib.rs");
    assert_eq!(decoded[2].data, b"pub fn answer() -> u32 { 42 }\n");

    // Download via ?format=json and verify exact byte-for-byte parity
    let (js, _, jb) = send(
        &app,
        authed(
            "GET",
            &format!(
                "/v1/sandboxes/{}/archive?path=/workspace&format=json",
                sb.id
            ),
            Body::empty(),
        ),
    )
    .await;
    assert_eq!(js, StatusCode::OK);
    let dl_json: ArchiveDownloadJson = serde_json::from_slice(&jb).unwrap();
    assert_eq!(dl_json.path, "/workspace");
    assert_eq!(dl_json.files.len(), 3);
    assert_eq!(dl_json.files[0].path, "README.md");
    assert_eq!(
        base64_decode(&dl_json.files[0].content_base64).unwrap(),
        b"# Hello Archive\n"
    );
    assert_eq!(dl_json.files[1].path, long_rel);
    assert_eq!(
        base64_decode(&dl_json.files[1].content_base64).unwrap(),
        binary_payload
    );
    assert_eq!(dl_json.files[2].path, "src/lib.rs");
    assert_eq!(
        base64_decode(&dl_json.files[2].content_base64).unwrap(),
        b"pub fn answer() -> u32 { 42 }\n"
    );

    // Download via Accept: application/json also returns identical JSON archive
    let accept_json_req = Request::builder()
        .method("GET")
        .uri(format!("/v1/sandboxes/{}/archive?path=/workspace", sb.id))
        .header("X-API-Key", KEY)
        .header(header::ACCEPT, "application/json")
        .body(Body::empty())
        .unwrap();
    let (ajs, _, ajb) = send(&app, accept_json_req).await;
    assert_eq!(ajs, StatusCode::OK);
    let accept_json: ArchiveDownloadJson = serde_json::from_slice(&ajb).unwrap();
    assert_eq!(accept_json, dl_json);

    // Pause sandbox, then upload JSON batch with X-Auto-Wake: 1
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

    let batch_body = json!({
        "files": [
            { "path": "extra/hello.txt", "content_base64": base64_encode(b"woken") },
            { "path": "/tmp/abs.txt", "content_base64": base64_encode(b"abs-ok") }
        ]
    });
    let batch_req = Request::builder()
        .method("POST")
        .uri(format!("/v1/sandboxes/{}/archive?path=/workspace", sb.id))
        .header("X-API-Key", KEY)
        .header("X-Auto-Wake", "1")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(batch_body.to_string()))
        .unwrap();
    let (bs, _, bb) = send(&app, batch_req).await;
    assert_eq!(bs, StatusCode::OK);
    let batch_reply: ArchiveUploadResult = serde_json::from_slice(&bb).unwrap();
    assert_eq!(batch_reply.files_written, 2);
    assert_eq!(
        batch_reply.paths,
        vec!["/workspace/extra/hello.txt", "/tmp/abs.txt"]
    );

    let (as1, _, ab1) = send(
        &app,
        authed(
            "GET",
            &format!("/v1/sandboxes/{}/files?path=/tmp/abs.txt", sb.id),
            Body::empty(),
        ),
    )
    .await;
    assert_eq!(as1, StatusCode::OK);
    assert_eq!(ab1, b"abs-ok");

    // Verify ../escape returns 400 in both tar and JSON modes
    let evil_tar = raw_tar_with_path("../escape", b"pwned");
    let evil_req = Request::builder()
        .method("POST")
        .uri(format!("/v1/sandboxes/{}/archive?path=/workspace", sb.id))
        .header("X-API-Key", KEY)
        .header(header::CONTENT_TYPE, "application/x-tar")
        .body(Body::from(evil_tar))
        .unwrap();
    let (es, _, _) = send(&app, evil_req).await;
    assert_eq!(es, StatusCode::BAD_REQUEST);

    let evil_json = json!({
        "files": [{ "path": "../escape", "content_base64": base64_encode(b"pwned") }]
    });
    let evil_json_req = Request::builder()
        .method("POST")
        .uri(format!("/v1/sandboxes/{}/archive?path=/workspace", sb.id))
        .header("X-API-Key", KEY)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(evil_json.to_string()))
        .unwrap();
    let (ejs, _, _) = send(&app, evil_json_req).await;
    assert_eq!(ejs, StatusCode::BAD_REQUEST);

    // Verify 404 on unknown sandbox (POST & GET)
    let ok_tar = encode_tar(&[ArchiveEntry::file("a.txt", b"a".to_vec())]).unwrap();
    let missing_post = Request::builder()
        .method("POST")
        .uri("/v1/sandboxes/does-not-exist/archive?path=/workspace")
        .header("X-API-Key", KEY)
        .header(header::CONTENT_TYPE, "application/x-tar")
        .body(Body::from(ok_tar))
        .unwrap();
    let (mp, _, _) = send(&app, missing_post).await;
    assert_eq!(mp, StatusCode::NOT_FOUND);

    let (mg, _, _) = send(
        &app,
        authed(
            "GET",
            "/v1/sandboxes/does-not-exist/archive?path=/workspace",
            Body::empty(),
        ),
    )
    .await;
    assert_eq!(mg, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn sandbox_stats_reports_live_allocation_ports_and_processes() {
    let app = app();

    // Missing sandbox -> 404
    let (ms, _, _) = send(
        &app,
        authed("GET", "/v1/sandboxes/missing-id/stats", Body::empty()),
    )
    .await;
    assert_eq!(ms, StatusCode::NOT_FOUND);

    // Create sandbox with custom allocation, allow_hosts, and secret
    let create_body = json!({
        "name": "telemetry",
        "cpus": 2,
        "memory_mb": 1024,
        "timeout_minutes": 45,
        "internet": false,
        "allow_hosts": ["api.openai.com", "github.com"],
        "secrets": [
            { "host": "api.openai.com", "header": "Authorization", "value": "Bearer sk-test" }
        ]
    });
    let (cs, _, cb) = send(
        &app,
        authed("POST", "/v1/sandboxes", Body::from(create_body.to_string())),
    )
    .await;
    assert_eq!(cs, StatusCode::CREATED);
    let sb: Sandbox = serde_json::from_slice(&cb).unwrap();

    // Share a port, start a background process, set idle auto-suspend, and write fake /proc files
    let (ps, _, _) = send(
        &app,
        authed(
            "POST",
            &format!("/v1/sandboxes/{}/ports", sb.id),
            Body::from(r#"{"port":3000}"#),
        ),
    )
    .await;
    assert_eq!(ps, StatusCode::CREATED);

    let (prs, _, _) = send(
        &app,
        authed(
            "POST",
            &format!("/v1/sandboxes/{}/processes", sb.id),
            Body::from(r#"{"command":"sleep 10"}"#),
        ),
    )
    .await;
    assert_eq!(prs, StatusCode::CREATED);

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

    // Check running stats (before /proc files -> guest.reachable = true without breaking fake)
    let (st1, _, sb1) = send(
        &app,
        authed(
            "GET",
            &format!("/v1/sandboxes/{}/stats", sb.id),
            Body::empty(),
        ),
    )
    .await;
    assert_eq!(st1, StatusCode::OK);
    let stats: SandboxStats = serde_json::from_slice(&sb1).unwrap();
    assert_eq!(stats.id, sb.id);
    assert_eq!(stats.name, "telemetry");
    assert_eq!(stats.state, State::Running);
    assert_eq!(stats.image, "default");
    assert_eq!(stats.cpus, 2);
    assert_eq!(stats.memory_mb, 1024);
    assert_eq!(stats.disk_mb, 0);
    assert!(!stats.internet);
    assert!(stats.expires_in_seconds.is_some_and(|secs| secs > 0));
    assert_eq!(stats.auto_suspend_seconds, 600);
    assert_eq!(stats.ports_count, 1);
    assert_eq!(stats.allow_hosts_count, 2);
    assert_eq!(stats.secrets_count, 1);
    assert_eq!(stats.created_at, sb.created_at);
    assert_eq!(stats.expires_at, sb.expires_at);
    assert_eq!(stats.processes_count, Some(1));
    assert!(stats.guest.as_ref().is_some_and(|g| g.reachable));

    // Write /proc/loadavg and /proc/meminfo into fake sandbox and confirm guest telemetry parses them
    let _ = send(
        &app,
        authed(
            "PUT",
            &format!("/v1/sandboxes/{}/files?path=/proc/loadavg", sb.id),
            Body::from("0.25 0.50 0.75 1/42 100\n"),
        ),
    )
    .await;
    let _ = send(
        &app,
        authed(
            "PUT",
            &format!("/v1/sandboxes/{}/files?path=/proc/meminfo", sb.id),
            Body::from("MemTotal:       1048576 kB\nMemAvailable:    786432 kB\n"),
        ),
    )
    .await;
    let (proc_status, _, proc_body) = send(
        &app,
        authed(
            "GET",
            &format!("/v1/sandboxes/{}/stats", sb.id),
            Body::empty(),
        ),
    )
    .await;
    assert_eq!(proc_status, StatusCode::OK);
    let telemetry: SandboxStats = serde_json::from_slice(&proc_body).unwrap();
    let guest = telemetry.guest.unwrap();
    assert!(guest.reachable);
    assert_eq!(guest.load_1m, Some(0.25));
    assert_eq!(guest.load_5m, Some(0.50));
    assert_eq!(guest.load_15m, Some(0.75));
    assert_eq!(guest.mem_total_mb, Some(1024));
    assert_eq!(guest.mem_available_mb, Some(768));

    // Pause sandbox -> stats reflects paused state without probing guest processes
    let (pause_s, _, _) = send(
        &app,
        authed(
            "POST",
            &format!("/v1/sandboxes/{}/pause", sb.id),
            Body::empty(),
        ),
    )
    .await;
    assert_eq!(pause_s, StatusCode::OK);

    let (st2, _, sb2) = send(
        &app,
        authed(
            "GET",
            &format!("/v1/sandboxes/{}/stats", sb.id),
            Body::empty(),
        ),
    )
    .await;
    assert_eq!(st2, StatusCode::OK);
    let paused_stats: SandboxStats = serde_json::from_slice(&sb2).unwrap();
    assert_eq!(paused_stats.state, State::Paused);
    assert_eq!(paused_stats.uptime_seconds, 0);
    assert_eq!(paused_stats.expires_in_seconds, None);
    assert_eq!(paused_stats.expires_at, "");
    assert_eq!(paused_stats.ports_count, 1);
    assert_eq!(paused_stats.processes_count, None);
    assert_eq!(paused_stats.guest, None);
}

#[tokio::test]
async fn node_sse_events_streams_lifecycle_and_filters_by_sandbox_id() {
    let app = app();

    // Unauthenticated request returns 401
    let unauth = Request::builder()
        .method("GET")
        .uri("/v1/events")
        .body(Body::empty())
        .unwrap();
    let (us, _, _) = send(&app, unauth).await;
    assert_eq!(us, StatusCode::UNAUTHORIZED);

    // Connect to unfiltered SSE stream
    let resp = app
        .clone()
        .oneshot(authed("GET", "/v1/events", Body::empty()))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        resp.headers().get(header::CONTENT_TYPE).unwrap(),
        "text/event-stream; charset=utf-8"
    );
    assert_eq!(
        resp.headers().get(header::CACHE_CONTROL).unwrap(),
        "no-cache"
    );
    let mut stream_body = resp.into_body();
    assert_eq!(next_sse_chunk(&mut stream_body).await, ": connected\n\n");

    // Trigger full lifecycle: create -> pause -> resume -> fork -> snapshot -> delete snapshot -> delete sandbox
    let (cs, _, cb) = send(
        &app,
        authed("POST", "/v1/sandboxes", Body::from(r#"{"name":"sse-a"}"#)),
    )
    .await;
    assert_eq!(cs, StatusCode::CREATED);
    let sb: Sandbox = serde_json::from_slice(&cb).unwrap();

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

    let (rs, _, _) = send(
        &app,
        authed(
            "POST",
            &format!("/v1/sandboxes/{}/resume", sb.id),
            Body::empty(),
        ),
    )
    .await;
    assert_eq!(rs, StatusCode::OK);

    let (fs, _, fb) = send(
        &app,
        authed(
            "POST",
            &format!("/v1/sandboxes/{}/fork", sb.id),
            Body::from(r#"{"count":1,"name":"sse-fork"}"#),
        ),
    )
    .await;
    assert_eq!(fs, StatusCode::CREATED);
    let forks: Vec<Sandbox> = serde_json::from_slice(&fb).unwrap();

    let (ss, _, sb_snap) = send(
        &app,
        authed(
            "POST",
            &format!("/v1/sandboxes/{}/snapshot", sb.id),
            Body::from(r#"{"name":"sse-snap"}"#),
        ),
    )
    .await;
    assert_eq!(ss, StatusCode::CREATED);
    let snap: Value = serde_json::from_slice(&sb_snap).unwrap();
    let snap_id = snap["id"].as_str().unwrap().to_owned();

    let (dss, _, _) = send(
        &app,
        authed("DELETE", &format!("/v1/snapshots/{snap_id}"), Body::empty()),
    )
    .await;
    assert_eq!(dss, StatusCode::NO_CONTENT);

    let (ds, _, _) = send(
        &app,
        authed("DELETE", &format!("/v1/sandboxes/{}", sb.id), Body::empty()),
    )
    .await;
    assert_eq!(ds, StatusCode::NO_CONTENT);

    let expected = [
        ("sandbox.created", Some(sb.id.as_str()), None),
        ("sandbox.paused", Some(sb.id.as_str()), None),
        ("sandbox.resumed", Some(sb.id.as_str()), None),
        ("sandbox.forked", Some(sb.id.as_str()), None),
        (
            "snapshot.created",
            Some(sb.id.as_str()),
            Some(snap_id.as_str()),
        ),
        ("snapshot.deleted", None, Some(snap_id.as_str())),
        ("sandbox.deleted", Some(sb.id.as_str()), None),
    ];

    for (want_event, want_sb, want_snap) in expected {
        let chunk = next_sse_chunk(&mut stream_body).await;
        let (ev_name, parsed) = parse_sse_event(&chunk);
        assert_eq!(ev_name, want_event);
        assert_eq!(parsed.event, want_event);
        assert_eq!(parsed.sandbox_id.as_deref(), want_sb);
        assert_eq!(parsed.snapshot_id.as_deref(), want_snap);
        assert!(!parsed.timestamp.is_empty());
    }

    // Clean up fork copy before filtered test
    let _ = send(
        &app,
        authed(
            "DELETE",
            &format!("/v1/sandboxes/{}", forks[0].id),
            Body::empty(),
        ),
    )
    .await;

    // Verify ?sandbox_id= filter isolates events cleanly
    let (_, _, b_bytes) = send(
        &app,
        authed("POST", "/v1/sandboxes", Body::from(r#"{"name":"watch"}"#)),
    )
    .await;
    let watched: Sandbox = serde_json::from_slice(&b_bytes).unwrap();

    let (_, _, c_bytes) = send(
        &app,
        authed("POST", "/v1/sandboxes", Body::from(r#"{"name":"other"}"#)),
    )
    .await;
    let other: Sandbox = serde_json::from_slice(&c_bytes).unwrap();

    let filtered_resp = app
        .clone()
        .oneshot(authed(
            "GET",
            &format!("/v1/events?sandbox_id={}", watched.id),
            Body::empty(),
        ))
        .await
        .unwrap();
    assert_eq!(filtered_resp.status(), StatusCode::OK);
    let mut filtered_body = filtered_resp.into_body();
    assert_eq!(next_sse_chunk(&mut filtered_body).await, ": connected\n\n");

    // Mutate `other` first, then `watched`
    let _ = send(
        &app,
        authed(
            "POST",
            &format!("/v1/sandboxes/{}/pause", other.id),
            Body::empty(),
        ),
    )
    .await;
    let _ = send(
        &app,
        authed(
            "DELETE",
            &format!("/v1/sandboxes/{}", other.id),
            Body::empty(),
        ),
    )
    .await;
    let _ = send(
        &app,
        authed(
            "POST",
            &format!("/v1/sandboxes/{}/pause", watched.id),
            Body::empty(),
        ),
    )
    .await;
    let _ = send(
        &app,
        authed(
            "DELETE",
            &format!("/v1/sandboxes/{}", watched.id),
            Body::empty(),
        ),
    )
    .await;

    let (ev1, parsed1) = parse_sse_event(&next_sse_chunk(&mut filtered_body).await);
    assert_eq!(ev1, "sandbox.paused");
    assert_eq!(parsed1.sandbox_id.as_deref(), Some(watched.id.as_str()));

    let (ev2, parsed2) = parse_sse_event(&next_sse_chunk(&mut filtered_body).await);
    assert_eq!(ev2, "sandbox.deleted");
    assert_eq!(parsed2.sandbox_id.as_deref(), Some(watched.id.as_str()));
}
