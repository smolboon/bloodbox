//! Real Blood Browser CDP discovery and live RFC 6455 WebSocket tunnel.
//!
//! Connects over the sandbox agent's port-forwarding channel (`Request::Connect { port: 9224 }`)
//! to Blood Browser's loopback CDP server inside the guest, so Firecracker, Docker, and
//! `FakeOrchestrator` all exercise the exact same HTTP/WebSocket tunnel code path.

use std::time::Duration;

use axum::body::{Body, to_bytes};
use axum::extract::ws::{
    CloseFrame as AxumCloseFrame, Message as AxumMessage, WebSocket, WebSocketUpgrade,
};
use axum::http::{HeaderMap, HeaderValue, Request as HttpRequest, StatusCode, header};
use axum::response::{IntoResponse, Response};
use futures_util::{Sink, SinkExt, StreamExt};
use hyper::client::conn::http1;
use hyper_util::rt::TokioIo;
use serde_json::Value;
use smortbox_agent::protocol::BrowserAction;
use tokio::time::{sleep, timeout};
use tokio_tungstenite::tungstenite::Message as GuestMessage;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::header::{
    AUTHORIZATION as WS_AUTHORIZATION, HeaderValue as WsHeaderValue,
};
use tokio_tungstenite::tungstenite::protocol::{CloseFrame as GuestCloseFrame, WebSocketConfig};
use tokio_tungstenite::{WebSocketStream, client_async_with_config};

use crate::orchestrator::{Orchestrator, Stream};
use crate::sandboxes::{Error, Sandboxes};

/// Loopback TCP port where `blood-browser serve --cdp` listens inside the guest.
pub(crate) const CDP_PORT: u16 = 9224;
/// Loopback bearer token file written by `smortbox-browser start` inside the guest.
const BROWSER_TOKEN_FILE: &str = "/tmp/smortbox-browser/token";
/// Maximum WebSocket message / frame size bridged over the CDP tunnel (4 MiB).
const MAX_CDP_MESSAGE_BYTES: usize = 4 * 1024 * 1024;
/// Maximum HTTP response size accepted from CDP JSON discovery endpoints (1 MiB).
const MAX_DISCOVERY_BYTES: usize = 1024 * 1024;
/// Timeout for a single guest CDP HTTP discovery request or WebSocket handshake.
const CDP_IO_TIMEOUT: Duration = Duration::from_secs(15);
/// Retry attempts after auto-starting `blood-browser` in `cdp` mode.
const CDP_START_RETRIES: usize = 20;
const CDP_RETRY_DELAY: Duration = Duration::from_millis(100);

/// Fetches `/json/version` or `/json/list` from guest port `9224` and rewrites every
/// `webSocketDebuggerUrl` to point cleanly to `/v1/sandboxes/{id}/browser/cdp`.
pub(crate) async fn discovery<O: Orchestrator>(
    sandboxes: &Sandboxes<O>,
    id: &str,
    guest_path: &str,
    headers: &HeaderMap,
    auto_wake: bool,
) -> Result<Response, Error> {
    let stream = open_cdp_stream(sandboxes, id, auto_wake).await?;
    let token = read_guest_token(sandboxes, id).await;
    let mut payload = fetch_guest_json(stream, guest_path, token.as_deref()).await?;
    let public_url = public_cdp_url(headers, id);
    rewrite_discovery_urls(&mut payload, &public_url);
    let body = serde_json::to_vec(&payload)
        .map_err(|error| Error::Internal(format!("cdp json encode: {error}")))?;
    let response_headers = [
        (
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        ),
        (
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        ),
    ];
    Ok((StatusCode::OK, response_headers, body).into_response())
}

/// Opens the guest CDP WebSocket first, so sandbox or handshake errors stay ordinary HTTP errors.
pub(crate) async fn upgrade<O: Orchestrator>(
    socket: WebSocketUpgrade,
    sandboxes: &Sandboxes<O>,
    id: &str,
    auto_wake: bool,
) -> Result<Response, Error> {
    let stream = open_cdp_stream(sandboxes, id, auto_wake).await?;
    let token = read_guest_token(sandboxes, id).await;
    let guest = handshake_guest_ws(stream, token.as_deref()).await?;
    Ok(socket
        .max_message_size(MAX_CDP_MESSAGE_BYTES)
        .max_frame_size(MAX_CDP_MESSAGE_BYTES)
        .on_upgrade(move |client| bridge(client, guest)))
}

async fn open_cdp_stream<O: Orchestrator>(
    sandboxes: &Sandboxes<O>,
    id: &str,
    auto_wake: bool,
) -> Result<Box<dyn Stream>, Error> {
    sandboxes.ensure_awake(id, auto_wake).await?;
    match sandboxes.connect_port(id, CDP_PORT).await {
        Ok(stream) => return Ok(stream),
        Err(Error::Invalid { .. }) => {}
        Err(error) => return Err(error),
    }

    // Port 9224 is not listening yet; auto-start Blood Browser with HTTP + CDP modes.
    let reply = sandboxes
        .browser_action(
            id,
            BrowserAction::Start {
                modes: vec!["http".into(), "cdp".into()],
            },
            &[],
            false,
        )
        .await?;
    if !reply.ok {
        let detail = if reply.details.is_empty() {
            format!("status {}", reply.status)
        } else {
            reply.details
        };
        return Err(Error::Backend(format!(
            "blood-browser CDP failed to start: {detail}"
        )));
    }

    for attempt in 0..CDP_START_RETRIES {
        match sandboxes.connect_port(id, CDP_PORT).await {
            Ok(stream) => return Ok(stream),
            Err(Error::Invalid { .. }) if attempt + 1 < CDP_START_RETRIES => {
                sleep(CDP_RETRY_DELAY).await;
            }
            Err(Error::Invalid { .. }) => {
                return Err(Error::Backend(format!(
                    "blood-browser CDP is not listening on port {CDP_PORT}"
                )));
            }
            Err(error) => return Err(error),
        }
    }
    Err(Error::Backend(format!(
        "blood-browser CDP is not listening on port {CDP_PORT}"
    )))
}

async fn read_guest_token<O: Orchestrator>(sandboxes: &Sandboxes<O>, id: &str) -> Option<String> {
    let bytes = sandboxes.read_file(id, BROWSER_TOKEN_FILE).await.ok()?;
    let text = std::str::from_utf8(&bytes).ok()?.trim();
    if text.is_empty()
        || text
            .bytes()
            .any(|byte| byte < 0x20 || byte == 0x7f || byte == b'\r' || byte == b'\n')
    {
        return None;
    }
    Some(text.to_owned())
}

async fn fetch_guest_json(
    stream: Box<dyn Stream>,
    guest_path: &str,
    token: Option<&str>,
) -> Result<Value, Error> {
    let work = async {
        let (mut sender, conn) = http1::handshake::<_, Body>(TokioIo::new(stream))
            .await
            .map_err(|error| Error::Backend(format!("CDP HTTP handshake failed: {error}")))?;
        tokio::spawn(async move {
            let _ = conn.await;
        });

        let mut builder = HttpRequest::builder()
            .method("GET")
            .uri(guest_path)
            .header(header::HOST, format!("127.0.0.1:{CDP_PORT}"))
            .header(header::CONNECTION, "close");
        if let Some(tok) = token {
            builder = builder.header(header::AUTHORIZATION, format!("Bearer {tok}"));
        }
        let request = builder
            .body(Body::empty())
            .map_err(|error| Error::Internal(format!("cdp http request: {error}")))?;

        let response = sender
            .send_request(request)
            .await
            .map_err(|error| Error::Backend(format!("CDP discovery request failed: {error}")))?;
        let status = response.status();
        let bytes = to_bytes(Body::new(response.into_body()), MAX_DISCOVERY_BYTES)
            .await
            .map_err(|error| Error::Backend(format!("CDP discovery body unreadable: {error}")))?;
        if !status.is_success() {
            return Err(Error::Backend(format!(
                "blood-browser CDP {guest_path} answered HTTP {}",
                status.as_u16()
            )));
        }
        serde_json::from_slice(&bytes).map_err(|error| {
            Error::Backend(format!("CDP discovery returned invalid JSON: {error}"))
        })
    };

    timeout(CDP_IO_TIMEOUT, work)
        .await
        .map_err(|_| Error::Backend("blood-browser CDP discovery timed out".into()))?
}

async fn handshake_guest_ws(
    stream: Box<dyn Stream>,
    token: Option<&str>,
) -> Result<WebSocketStream<Box<dyn Stream>>, Error> {
    let uri = format!("ws://127.0.0.1:{CDP_PORT}/devtools/browser");
    let mut request = uri
        .into_client_request()
        .map_err(|error| Error::Internal(format!("cdp websocket request: {error}")))?;
    if let Some(tok) = token
        && let Ok(value) = WsHeaderValue::from_str(&format!("Bearer {tok}"))
    {
        request.headers_mut().insert(WS_AUTHORIZATION, value);
    }
    let config = WebSocketConfig::default()
        .max_message_size(Some(MAX_CDP_MESSAGE_BYTES))
        .max_frame_size(Some(MAX_CDP_MESSAGE_BYTES));
    let (guest, _) = timeout(
        CDP_IO_TIMEOUT,
        client_async_with_config(request, stream, Some(config)),
    )
    .await
    .map_err(|_| Error::Backend("blood-browser CDP WebSocket handshake timed out".into()))?
    .map_err(|error| Error::Backend(format!("blood-browser CDP WebSocket failed: {error}")))?;
    Ok(guest)
}

enum ClosedBy {
    Client(Option<GuestCloseFrame>),
    Guest(Option<AxumCloseFrame>),
}

async fn bridge(client: WebSocket, guest: WebSocketStream<Box<dyn Stream>>) {
    let (mut to_client, mut from_client) = client.split();
    let (mut to_guest, mut from_guest) = guest.split();

    let closed_by = tokio::select! {
        close = forward_client_to_guest(&mut from_client, &mut to_guest) => ClosedBy::Client(close),
        close = forward_guest_to_client(&mut from_guest, &mut to_client) => ClosedBy::Guest(close),
    };

    match closed_by {
        ClosedBy::Client(close) => {
            let _ = to_guest.send(GuestMessage::Close(close)).await;
            let _ = to_guest.close().await;
        }
        ClosedBy::Guest(close) => {
            let _ = to_client.send(AxumMessage::Close(close)).await;
            let _ = to_client.close().await;
        }
    }
}

async fn forward_client_to_guest(
    client: &mut (impl futures_util::Stream<Item = Result<AxumMessage, axum::Error>> + Unpin),
    guest: &mut (impl Sink<GuestMessage> + Unpin),
) -> Option<GuestCloseFrame> {
    while let Some(Ok(message)) = client.next().await {
        let forwarded = match message {
            AxumMessage::Text(text) => GuestMessage::text(text.as_str()),
            AxumMessage::Binary(bytes) => GuestMessage::Binary(bytes),
            AxumMessage::Ping(_) | AxumMessage::Pong(_) => continue,
            AxumMessage::Close(frame) => {
                return frame.map(|close| GuestCloseFrame {
                    code: close.code.into(),
                    reason: close.reason.as_str().into(),
                });
            }
        };
        if guest.send(forwarded).await.is_err() {
            return None;
        }
    }
    None
}

async fn forward_guest_to_client(
    guest: &mut (
             impl futures_util::Stream<
        Item = Result<GuestMessage, tokio_tungstenite::tungstenite::Error>,
    > + Unpin
         ),
    client: &mut (impl Sink<AxumMessage> + Unpin),
) -> Option<AxumCloseFrame> {
    while let Some(Ok(message)) = guest.next().await {
        let forwarded = match message {
            GuestMessage::Text(text) => AxumMessage::Text(text.as_str().into()),
            GuestMessage::Binary(bytes) => AxumMessage::Binary(bytes),
            GuestMessage::Ping(_) | GuestMessage::Pong(_) | GuestMessage::Frame(_) => continue,
            GuestMessage::Close(frame) => {
                return frame.map(|close| AxumCloseFrame {
                    code: close.code.into(),
                    reason: close.reason.as_str().into(),
                });
            }
        };
        if client.send(forwarded).await.is_err() {
            return None;
        }
    }
    None
}

fn public_cdp_url(headers: &HeaderMap, id: &str) -> String {
    let path = format!("/v1/sandboxes/{id}/browser/cdp");
    let Some(host) = headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|host| is_safe_host(host))
    else {
        return path;
    };
    let is_https = headers
        .get("x-forwarded-proto")
        .and_then(|value| value.to_str().ok())
        .is_some_and(|proto| {
            proto
                .split(',')
                .next()
                .is_some_and(|first| first.trim().eq_ignore_ascii_case("https"))
        });
    let scheme = if is_https { "wss" } else { "ws" };
    format!("{scheme}://{host}{path}")
}

fn is_safe_host(host: &str) -> bool {
    !host.is_empty()
        && host.len() <= 255
        && host.bytes().all(|byte| {
            byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b':' | b'[' | b']')
        })
}

fn rewrite_discovery_urls(payload: &mut Value, public_url: &str) {
    match payload {
        Value::Object(map) => {
            map.insert(
                "webSocketDebuggerUrl".to_owned(),
                Value::String(public_url.to_owned()),
            );
            map.remove("devtoolsFrontendUrl");
        }
        Value::Array(items) => {
            for item in items {
                if let Value::Object(map) = item {
                    if map.contains_key("webSocketDebuggerUrl") {
                        map.insert(
                            "webSocketDebuggerUrl".to_owned(),
                            Value::String(public_url.to_owned()),
                        );
                    }
                    map.remove("devtoolsFrontendUrl");
                }
            }
        }
        _ => {}
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn rewrites_version_and_list_websocket_urls() {
        let mut version = json!({
            "Browser": "BloodBrowser/0.1.1",
            "webSocketDebuggerUrl": "ws://127.0.0.1:9224/devtools/browser"
        });
        rewrite_discovery_urls(
            &mut version,
            "ws://127.0.0.1:8080/v1/sandboxes/abc/browser/cdp",
        );
        assert_eq!(
            version["webSocketDebuggerUrl"],
            "ws://127.0.0.1:8080/v1/sandboxes/abc/browser/cdp"
        );

        let mut list = json!([
            {
                "id": "page-1",
                "webSocketDebuggerUrl": "ws://127.0.0.1:9224/devtools/page/page-1",
                "devtoolsFrontendUrl": "/devtools/inspector.html?ws=127.0.0.1:9224/devtools/page/page-1"
            }
        ]);
        rewrite_discovery_urls(&mut list, "/v1/sandboxes/abc/browser/cdp");
        assert_eq!(
            list[0]["webSocketDebuggerUrl"],
            "/v1/sandboxes/abc/browser/cdp"
        );
        assert!(list[0].get("devtoolsFrontendUrl").is_none());
    }

    #[test]
    fn builds_safe_public_cdp_url_from_headers() {
        let empty = HeaderMap::new();
        assert_eq!(
            public_cdp_url(&empty, "sb1"),
            "/v1/sandboxes/sb1/browser/cdp"
        );

        let mut local = HeaderMap::new();
        local.insert(header::HOST, HeaderValue::from_static("127.0.0.1:8080"));
        assert_eq!(
            public_cdp_url(&local, "sb1"),
            "ws://127.0.0.1:8080/v1/sandboxes/sb1/browser/cdp"
        );

        let mut tls = HeaderMap::new();
        tls.insert(header::HOST, HeaderValue::from_static("node.example.com"));
        tls.insert("x-forwarded-proto", HeaderValue::from_static("https"));
        assert_eq!(
            public_cdp_url(&tls, "sb1"),
            "wss://node.example.com/v1/sandboxes/sb1/browser/cdp"
        );

        let mut bad = HeaderMap::new();
        bad.insert(header::HOST, HeaderValue::from_static("evil.test/path?x=1"));
        assert_eq!(public_cdp_url(&bad, "sb1"), "/v1/sandboxes/sb1/browser/cdp");
    }
}
