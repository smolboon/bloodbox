//! Raw RFC 6455 HTTP/1.1 WebSocket Upgrade tunneling gateway to fleet `smortbox-node` hosts.
//!
//! Performs an upstream HTTP/1.1 `Upgrade: websocket` handshake over a direct
//! [`tokio::net::TcpStream`] with the owning compute node, injects the internal node bearer
//! token, validates the upstream `101 Switching Protocols` response and RFC 6455
//! `Sec-WebSocket-Accept` hash, returns `101 Switching Protocols` to the client, and bridges
//! the upgraded client stream with the upstream TCP socket via [`tokio::io::copy_bidirectional`].
//!
//! Zero WebSocket frame re-encoding overhead and `#![forbid(unsafe_code)]`.

use std::fmt;
use std::time::Duration;

use aws_lc_rs::digest::{Context, SHA1_FOR_LEGACY_USE_ONLY};
use axum::extract::Request;
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use hyper_util::rt::TokioIo;
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

/// RFC 6455 Section 4.2.2 WebSocket handshake GUID.
const WS_ACCEPT_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
/// Default timeout for establishing the upstream TCP connection and reading the `101` response.
pub const DEFAULT_WS_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// Maximum upstream HTTP response header size accepted during the `101` handshake (16 KiB).
const MAX_UPSTREAM_HEADER_BYTES: usize = 16 * 1024;

/// Configuration for tunneling a single client WebSocket upgrade to a fleet `smortbox-node`.
#[derive(Debug, Clone)]
pub struct WsProxyConfig {
    /// Base URL of the owning `smortbox-node` (e.g. `http://127.0.0.1:8080`).
    pub node_url: String,
    /// Upstream request path and optional query string (with any client auth `token` stripped).
    pub upstream_path_and_query: String,
    /// Optional internal node bearer token injected as `Authorization: Bearer <token>`.
    pub bearer_token: Option<String>,
    /// Connect + HTTP upgrade handshake timeout.
    pub handshake_timeout: Duration,
}

impl WsProxyConfig {
    /// Creates a [`WsProxyConfig`] with [`DEFAULT_WS_HANDSHAKE_TIMEOUT`].
    #[must_use]
    pub fn new(
        node_url: impl Into<String>,
        upstream_path_and_query: impl Into<String>,
        bearer_token: Option<String>,
    ) -> Self {
        Self {
            node_url: node_url.into(),
            upstream_path_and_query: upstream_path_and_query.into(),
            bearer_token,
            handshake_timeout: DEFAULT_WS_HANDSHAKE_TIMEOUT,
        }
    }
}

/// Failure encountered while validating or establishing a tunneled WebSocket upgrade.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WsProxyError {
    /// Client request was not an RFC 6455 HTTP/1.1 WebSocket upgrade (`426 Upgrade Required`).
    UpgradeRequired(String),
    /// Client upgrade headers were malformed or contained forbidden characters (`400`).
    InvalidRequest(String),
    /// Target node URL used an unsupported scheme or malformed authority (`502`).
    UnsupportedUpstream(String),
    /// TCP connection or write to the upstream node failed or timed out (`502`).
    UpstreamConnect(String),
    /// Upstream node returned an invalid HTTP/1.1 upgrade response (`502`).
    UpstreamHandshake(String),
    /// Upstream node explicitly rejected the upgrade with a non-101 HTTP status.
    UpstreamRejected { status: u16, reason: String },
}

impl WsProxyError {
    /// HTTP status code associated with this error.
    #[must_use]
    pub fn status_code(&self) -> StatusCode {
        match self {
            Self::UpgradeRequired(_) => StatusCode::UPGRADE_REQUIRED,
            Self::InvalidRequest(_) => StatusCode::BAD_REQUEST,
            Self::UnsupportedUpstream(_)
            | Self::UpstreamConnect(_)
            | Self::UpstreamHandshake(_) => StatusCode::BAD_GATEWAY,
            Self::UpstreamRejected { status, .. } => {
                StatusCode::from_u16(*status).unwrap_or(StatusCode::BAD_GATEWAY)
            }
        }
    }

    /// Stable machine-readable error code for structured JSON error envelopes.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::UpgradeRequired(_) => "upgrade_required",
            Self::InvalidRequest(_) => "invalid_websocket_request",
            Self::UnsupportedUpstream(_) => "unsupported_upstream_node",
            Self::UpstreamConnect(_) => "upstream_ws_connect_failed",
            Self::UpstreamHandshake(_) => "upstream_ws_handshake_failed",
            Self::UpstreamRejected { .. } => "upstream_ws_rejected",
        }
    }

    /// Whether the caller may retry this failure.
    #[must_use]
    pub const fn retryable(&self) -> bool {
        match self {
            Self::UpgradeRequired(_) | Self::InvalidRequest(_) | Self::UnsupportedUpstream(_) => {
                false
            }
            Self::UpstreamConnect(_) | Self::UpstreamHandshake(_) => true,
            Self::UpstreamRejected { status, .. } => *status >= 500,
        }
    }
}

impl fmt::Display for WsProxyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UpgradeRequired(msg)
            | Self::InvalidRequest(msg)
            | Self::UnsupportedUpstream(msg) => f.write_str(msg),
            Self::UpstreamConnect(msg) => write!(f, "failed to connect to upstream node: {msg}"),
            Self::UpstreamHandshake(msg) => {
                write!(f, "upstream WebSocket handshake failed: {msg}")
            }
            Self::UpstreamRejected { status, reason } => {
                write!(f, "upstream node rejected WebSocket upgrade with HTTP {status}: {reason}")
            }
        }
    }
}

impl std::error::Error for WsProxyError {}

/// Computes the RFC 6455 `Sec-WebSocket-Accept` value for a client `Sec-WebSocket-Key`.
#[must_use]
pub fn compute_ws_accept_key(sec_websocket_key: &str) -> String {
    let mut ctx = Context::new(&SHA1_FOR_LEGACY_USE_ONLY);
    ctx.update(sec_websocket_key.trim().as_bytes());
    ctx.update(WS_ACCEPT_GUID.as_bytes());
    let digest = ctx.finish();
    BASE64_STANDARD.encode(digest.as_ref())
}

/// Returns `true` if `headers` contain HTTP/1.1 WebSocket upgrade headers
/// (`Connection` includes `upgrade` and `Upgrade` includes `websocket`).
#[must_use]
pub fn is_websocket_upgrade(headers: &HeaderMap) -> bool {
    let has_upgrade_conn = headers
        .get_all(header::CONNECTION)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|s| s.split(','))
        .any(|tok| tok.trim().eq_ignore_ascii_case("upgrade"));

    let has_ws_upgrade = headers
        .get_all(header::UPGRADE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|s| s.split(','))
        .any(|tok| tok.trim().eq_ignore_ascii_case("websocket"));

    has_upgrade_conn && has_ws_upgrade
}

/// Extracts a non-empty `?token=...` query parameter from `uri`, percent-decoding `%XX` escapes.
#[must_use]
pub fn extract_query_token(uri: &Uri) -> Option<String> {
    let query = uri.query()?;
    for pair in query.split('&') {
        if let Some((key, val)) = pair.split_once('=')
            && key == "token"
        {
            let decoded = percent_decode(val);
            let trimmed = decoded.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_owned());
            }
        }
    }
    None
}

/// Combines `base_path` with `uri`'s query string while stripping any `token=...` parameter
/// so client API keys or ephemeral CDP tokens are never leaked to upstream fleet nodes.
#[must_use]
pub fn path_with_sanitized_query(base_path: &str, uri: &Uri) -> String {
    let Some(query) = uri.query() else {
        return base_path.to_owned();
    };
    let kept: Vec<&str> = query
        .split('&')
        .filter(|pair| {
            if pair.is_empty() {
                return false;
            }
            let key = pair.split_once('=').map_or(*pair, |(k, _)| k);
            key != "token"
        })
        .collect();
    if kept.is_empty() {
        base_path.to_owned()
    } else {
        format!("{base_path}?{}", kept.join("&"))
    }
}

/// Rewrites `webSocketDebuggerUrl` fields inside CDP `/json/version` (JSON object) or
/// `/json/list` (JSON array) payloads to point to Smortbox Cloud's CDP WebSocket gateway
/// path `/v1/sandboxes/{sandbox_id}/browser/cdp`.
///
/// Returns `Some(rewritten_bytes)` when `body` is valid JSON containing at least one rewritten
/// `webSocketDebuggerUrl`, or `None` if no rewrite was needed.
#[must_use]
pub fn rewrite_cdp_debugger_urls(
    body: &[u8],
    request_headers: &HeaderMap,
    sandbox_id: &str,
) -> Option<Vec<u8>> {
    let mut val: Value = serde_json::from_slice(body).ok()?;
    let target_ws_url = build_cloud_cdp_ws_url(request_headers, sandbox_id);
    let mut changed = false;

    match &mut val {
        Value::Object(map) => {
            if map
                .get("webSocketDebuggerUrl")
                .and_then(Value::as_str)
                .is_some()
            {
                map.insert(
                    "webSocketDebuggerUrl".into(),
                    Value::String(target_ws_url),
                );
                changed = true;
            }
        }
        Value::Array(items) => {
            for item in items {
                if let Some(map) = item.as_object_mut()
                    && map
                        .get("webSocketDebuggerUrl")
                        .and_then(Value::as_str)
                        .is_some()
                {
                    map.insert(
                        "webSocketDebuggerUrl".into(),
                        Value::String(target_ws_url.clone()),
                    );
                    changed = true;
                }
            }
        }
        _ => {}
    }

    if !changed {
        return None;
    }
    serde_json::to_vec(&val).ok()
}

fn build_cloud_cdp_ws_url(headers: &HeaderMap, sandbox_id: &str) -> String {
    let path = format!("/v1/sandboxes/{sandbox_id}/browser/cdp");
    let raw_host = headers
        .get("x-forwarded-host")
        .or_else(|| headers.get(header::HOST))
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|h| !h.is_empty() && !contains_ctl_or_space(h));

    let Some(host) = raw_host else {
        return path;
    };

    let proto = headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .map_or("http", str::trim);
    let ws_scheme = if proto.eq_ignore_ascii_case("https") || proto.eq_ignore_ascii_case("wss") {
        "wss"
    } else {
        "ws"
    };

    format!("{ws_scheme}://{host}{path}")
}

/// Validates the incoming HTTP/1.1 WebSocket upgrade request, establishes an upstream WebSocket
/// upgrade to the target `smortbox-node`, spawns a bidirectional raw TCP/upgrade bridge, and
/// returns `101 Switching Protocols` to the client.
///
/// # Errors
/// Returns [`WsProxyError`] when the client did not request a WebSocket upgrade (`426`),
/// sent invalid upgrade headers (`400`), or the upstream node could not complete `101` (`502` or upstream status).
pub async fn tunnel_websocket(
    mut req: Request,
    config: WsProxyConfig,
) -> Result<Response, WsProxyError> {
    if !is_websocket_upgrade(req.headers()) {
        return Err(WsProxyError::UpgradeRequired(
            "WebSocket upgrade required: send 'Connection: Upgrade', 'Upgrade: websocket', 'Sec-WebSocket-Key', and 'Sec-WebSocket-Version: 13'".into(),
        ));
    }

    let client_key = header_value_safe(req.headers(), "sec-websocket-key")?.ok_or_else(|| {
        WsProxyError::InvalidRequest("missing 'Sec-WebSocket-Key' header".into())
    })?;
    let ws_version = header_value_safe(req.headers(), "sec-websocket-version")?
        .unwrap_or_else(|| "13".to_owned());
    if ws_version != "13" {
        return Err(WsProxyError::UpgradeRequired(format!(
            "unsupported Sec-WebSocket-Version '{ws_version}'; version 13 is required"
        )));
    }

    let ws_protocol = header_value_safe(req.headers(), "sec-websocket-protocol")?;
    let ws_extensions = header_value_safe(req.headers(), "sec-websocket-extensions")?;
    let origin = header_value_safe(req.headers(), "origin")?;

    let target = parse_upstream_target(&config.node_url, &config.upstream_path_and_query)?;
    if let Some(token) = config.bearer_token.as_deref()
        && has_crlf_or_nul(token)
    {
        return Err(WsProxyError::UnsupportedUpstream(
            "node bearer token contains invalid header characters".into(),
        ));
    }

    // Capture the hyper upgrade future before returning the 101 response.
    let on_upgrade = hyper::upgrade::on(&mut req);

    let (mut upstream, negotiated, leftover) = tokio::time::timeout(
        config.handshake_timeout,
        connect_and_handshake(
            &target,
            &client_key,
            &ws_version,
            config.bearer_token.as_deref(),
            ws_protocol.as_deref(),
            ws_extensions.as_deref(),
            origin.as_deref(),
        ),
    )
    .await
    .map_err(|_| {
        WsProxyError::UpstreamConnect(format!(
            "timed out after {}s completing WebSocket handshake with upstream node",
            config.handshake_timeout.as_secs()
        ))
    })??;

    let mut response = StatusCode::SWITCHING_PROTOCOLS.into_response();
    let resp_headers = response.headers_mut();
    resp_headers.insert(header::CONNECTION, HeaderValue::from_static("Upgrade"));
    resp_headers.insert(header::UPGRADE, HeaderValue::from_static("websocket"));
    let accept_val = HeaderValue::from_str(&negotiated.accept).map_err(|_| {
        WsProxyError::UpstreamHandshake("upstream returned invalid Sec-WebSocket-Accept header".into())
    })?;
    resp_headers.insert(HeaderName::from_static("sec-websocket-accept"), accept_val);

    if let Some(proto) = negotiated.protocol
        && let Ok(val) = HeaderValue::from_str(&proto)
    {
        resp_headers.insert(HeaderName::from_static("sec-websocket-protocol"), val);
    }
    if let Some(ext) = negotiated.extensions
        && let Ok(val) = HeaderValue::from_str(&ext)
    {
        resp_headers.insert(HeaderName::from_static("sec-websocket-extensions"), val);
    }

    tokio::spawn(async move {
        let Ok(upgraded) = on_upgrade.await else {
            return;
        };
        let mut client_io = TokioIo::new(upgraded);
        if !leftover.is_empty() {
            if client_io.write_all(&leftover).await.is_err() {
                return;
            }
            if client_io.flush().await.is_err() {
                return;
            }
        }
        let _ = tokio::io::copy_bidirectional(&mut client_io, &mut upstream).await;
    });

    Ok(response)
}

struct UpstreamTarget {
    connect_host: String,
    port: u16,
    host_header: String,
    request_uri: String,
}

struct NegotiatedWsHeaders {
    accept: String,
    protocol: Option<String>,
    extensions: Option<String>,
}

async fn connect_and_handshake(
    target: &UpstreamTarget,
    client_key: &str,
    ws_version: &str,
    bearer_token: Option<&str>,
    ws_protocol: Option<&str>,
    ws_extensions: Option<&str>,
    origin: Option<&str>,
) -> Result<(TcpStream, NegotiatedWsHeaders, Vec<u8>), WsProxyError> {
    let mut stream = TcpStream::connect((target.connect_host.as_str(), target.port))
        .await
        .map_err(|err| WsProxyError::UpstreamConnect(err.to_string()))?;
    let _ = stream.set_nodelay(true);

    let mut req_buf = String::with_capacity(512);
    req_buf.push_str("GET ");
    req_buf.push_str(&target.request_uri);
    req_buf.push_str(" HTTP/1.1\r\n");
    req_buf.push_str("Host: ");
    req_buf.push_str(&target.host_header);
    req_buf.push_str("\r\n");
    req_buf.push_str("Connection: Upgrade\r\n");
    req_buf.push_str("Upgrade: websocket\r\n");
    req_buf.push_str("Sec-WebSocket-Key: ");
    req_buf.push_str(client_key);
    req_buf.push_str("\r\n");
    req_buf.push_str("Sec-WebSocket-Version: ");
    req_buf.push_str(ws_version);
    req_buf.push_str("\r\n");
    if let Some(token) = bearer_token
        && !token.is_empty()
    {
        req_buf.push_str("Authorization: Bearer ");
        req_buf.push_str(token);
        req_buf.push_str("\r\n");
    }
    if let Some(proto) = ws_protocol {
        req_buf.push_str("Sec-WebSocket-Protocol: ");
        req_buf.push_str(proto);
        req_buf.push_str("\r\n");
    }
    if let Some(ext) = ws_extensions {
        req_buf.push_str("Sec-WebSocket-Extensions: ");
        req_buf.push_str(ext);
        req_buf.push_str("\r\n");
    }
    if let Some(orig) = origin {
        req_buf.push_str("Origin: ");
        req_buf.push_str(orig);
        req_buf.push_str("\r\n");
    }
    req_buf.push_str("\r\n");

    stream
        .write_all(req_buf.as_bytes())
        .await
        .map_err(|err| WsProxyError::UpstreamConnect(err.to_string()))?;
    stream
        .flush()
        .await
        .map_err(|err| WsProxyError::UpstreamConnect(err.to_string()))?;

    let (header_bytes, leftover) = read_http_response_headers(&mut stream).await?;
    let negotiated = parse_upstream_upgrade_response(&header_bytes, client_key)?;

    Ok((stream, negotiated, leftover))
}

async fn read_http_response_headers(
    stream: &mut TcpStream,
) -> Result<(Vec<u8>, Vec<u8>), WsProxyError> {
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 2048];
    loop {
        if let Some(pos) = find_header_terminator(&buf) {
            let leftover = buf.split_off(pos + 4);
            buf.truncate(pos);
            return Ok((buf, leftover));
        }
        if buf.len() >= MAX_UPSTREAM_HEADER_BYTES {
            return Err(WsProxyError::UpstreamHandshake(
                "upstream HTTP upgrade response headers exceeded 16 KiB limit".into(),
            ));
        }
        let n = stream
            .read(&mut chunk)
            .await
            .map_err(|err| WsProxyError::UpstreamHandshake(err.to_string()))?;
        if n == 0 {
            return Err(WsProxyError::UpstreamHandshake(
                "upstream node closed connection before completing HTTP upgrade handshake".into(),
            ));
        }
        buf.extend_from_slice(&chunk[..n]);
    }
}

fn find_header_terminator(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

fn parse_upstream_upgrade_response(
    header_bytes: &[u8],
    client_key: &str,
) -> Result<NegotiatedWsHeaders, WsProxyError> {
    let text = std::str::from_utf8(header_bytes).map_err(|_| {
        WsProxyError::UpstreamHandshake("upstream HTTP upgrade response was not valid UTF-8".into())
    })?;
    let mut lines = text.split("\r\n");
    let status_line = lines.next().ok_or_else(|| {
        WsProxyError::UpstreamHandshake("upstream HTTP upgrade response had empty status line".into())
    })?;

    let mut parts = status_line.splitn(3, ' ');
    let version = parts.next().unwrap_or("");
    let status_str = parts.next().unwrap_or("");
    let reason = parts.next().unwrap_or("").trim();

    if !version.starts_with("HTTP/1.") {
        return Err(WsProxyError::UpstreamHandshake(format!(
            "unexpected upstream HTTP version '{version}'"
        )));
    }
    let status: u16 = status_str.parse().map_err(|_| {
        WsProxyError::UpstreamHandshake(format!("invalid upstream status code '{status_str}'"))
    })?;
    if status != StatusCode::SWITCHING_PROTOCOLS.as_u16() {
        return Err(WsProxyError::UpstreamRejected {
            status,
            reason: if reason.is_empty() {
                "non-101 response".to_owned()
            } else {
                reason.to_owned()
            },
        });
    }

    let mut accept: Option<String> = None;
    let mut protocol: Option<String> = None;
    let mut extensions: Option<String> = None;

    for line in lines {
        if line.is_empty() {
            continue;
        }
        let Some((name, val)) = line.split_once(':') else {
            continue;
        };
        let name_lower = name.trim().to_ascii_lowercase();
        let trimmed_val = val.trim();
        match name_lower.as_str() {
            "sec-websocket-accept" => accept = Some(trimmed_val.to_owned()),
            "sec-websocket-protocol" => protocol = Some(trimmed_val.to_owned()),
            "sec-websocket-extensions" => extensions = Some(trimmed_val.to_owned()),
            _ => {}
        }
    }

    let accept = accept.ok_or_else(|| {
        WsProxyError::UpstreamHandshake("upstream 101 response missing Sec-WebSocket-Accept".into())
    })?;
    let expected = compute_ws_accept_key(client_key);
    if accept != expected {
        return Err(WsProxyError::UpstreamHandshake(
            "upstream Sec-WebSocket-Accept mismatch".into(),
        ));
    }

    Ok(NegotiatedWsHeaders {
        accept,
        protocol,
        extensions,
    })
}

fn parse_upstream_target(
    node_url: &str,
    upstream_path_and_query: &str,
) -> Result<UpstreamTarget, WsProxyError> {
    let trimmed = node_url.trim();
    if trimmed.is_empty() || contains_ctl_or_space(trimmed) {
        return Err(WsProxyError::UnsupportedUpstream(
            "upstream node URL is empty or malformed".into(),
        ));
    }
    if contains_ctl_or_space(upstream_path_and_query) {
        return Err(WsProxyError::InvalidRequest(
            "request path/query contains disallowed whitespace or control characters".into(),
        ));
    }

    let Some(rest) = strip_ws_or_http_prefix(trimmed) else {
        let is_tls = (trimmed.len() >= 8 && trimmed[..8].eq_ignore_ascii_case("https://"))
            || (trimmed.len() >= 6 && trimmed[..6].eq_ignore_ascii_case("wss://"));
        if is_tls {
            return Err(WsProxyError::UnsupportedUpstream(
                "TLS upstream node URLs (https:// / wss://) are not supported by the raw TCP WebSocket tunnel; configure an internal http:// mesh URL".into(),
            ));
        }
        return Err(WsProxyError::UnsupportedUpstream(format!(
            "upstream node URL must start with http:// or ws://, got '{trimmed}'"
        )));
    };

    let (authority, base_path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], rest[idx..].trim_end_matches('/')),
        None => (rest, ""),
    };
    let hostport = authority.rsplit_once('@').map_or(authority, |(_, hp)| hp);
    if hostport.is_empty() {
        return Err(WsProxyError::UnsupportedUpstream(
            "upstream node URL is missing host".into(),
        ));
    }

    let (connect_host, port, is_ipv6) = parse_host_and_port(hostport)?;
    let host_header = match (is_ipv6, port) {
        (true, 80) => format!("[{connect_host}]"),
        (true, p) => format!("[{connect_host}]:{p}"),
        (false, 80) => connect_host.clone(),
        (false, p) => format!("{connect_host}:{p}"),
    };

    let req_path = if upstream_path_and_query.starts_with('/') {
        format!("{base_path}{upstream_path_and_query}")
    } else {
        format!("{base_path}/{upstream_path_and_query}")
    };

    Ok(UpstreamTarget {
        connect_host,
        port,
        host_header,
        request_uri: req_path,
    })
}

fn strip_ws_or_http_prefix(raw: &str) -> Option<&str> {
    if raw.len() >= 7 && raw[..7].eq_ignore_ascii_case("http://") {
        Some(&raw[7..])
    } else if raw.len() >= 5 && raw[..5].eq_ignore_ascii_case("ws://") {
        Some(&raw[5..])
    } else {
        None
    }
}

fn parse_host_and_port(hostport: &str) -> Result<(String, u16, bool), WsProxyError> {
    if let Some(rest) = hostport.strip_prefix('[') {
        let Some((ipv6, tail)) = rest.split_once(']') else {
            return Err(WsProxyError::UnsupportedUpstream(
                "unclosed IPv6 literal in node URL".into(),
            ));
        };
        if ipv6.is_empty() {
            return Err(WsProxyError::UnsupportedUpstream(
                "empty IPv6 literal in node URL".into(),
            ));
        }
        let port = if tail.is_empty() {
            80
        } else if let Some(p) = tail.strip_prefix(':') {
            p.parse::<u16>().map_err(|_| {
                WsProxyError::UnsupportedUpstream(format!("invalid node port '{p}'"))
            })?
        } else {
            return Err(WsProxyError::UnsupportedUpstream(
                "unexpected trailing bytes after IPv6 host".into(),
            ));
        };
        return Ok((ipv6.to_owned(), port, true));
    }

    if let Some((host, port_str)) = hostport.split_once(':') {
        if host.is_empty() {
            return Err(WsProxyError::UnsupportedUpstream(
                "upstream node URL is missing host".into(),
            ));
        }
        let port = port_str.parse::<u16>().map_err(|_| {
            WsProxyError::UnsupportedUpstream(format!("invalid node port '{port_str}'"))
        })?;
        return Ok((host.to_owned(), port, false));
    }

    Ok((hostport.to_owned(), 80, false))
}

fn header_value_safe(headers: &HeaderMap, name: &str) -> Result<Option<String>, WsProxyError> {
    let Some(raw) = headers.get(name) else {
        return Ok(None);
    };
    let s = raw
        .to_str()
        .map_err(|_| WsProxyError::InvalidRequest(format!("header '{name}' must be valid ASCII")))?;
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if has_crlf_or_nul(trimmed) {
        return Err(WsProxyError::InvalidRequest(format!(
            "header '{name}' contains disallowed control characters"
        )));
    }
    Ok(Some(trimmed.to_owned()))
}

fn has_crlf_or_nul(s: &str) -> bool {
    s.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0)
}

fn contains_ctl_or_space(s: &str) -> bool {
    s.bytes().any(|b| b <= 0x20 || b == 0x7f)
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

const fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc6455_accept_key_matches_spec_vector() {
        assert_eq!(
            compute_ws_accept_key("dGhlIHNhbXBsZSBub25jZQ=="),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
    }

    #[test]
    fn query_token_extraction_and_stripping_preserves_other_params() {
        let uri: Uri = "/v1/sandboxes/sbx_1/terminal?cols=120&token=sbk_abc.123&rows=40"
            .parse()
            .unwrap_or_default();
        assert_eq!(extract_query_token(&uri).as_deref(), Some("sbk_abc.123"));
        assert_eq!(
            path_with_sanitized_query("/v1/sandboxes/sbx_1/terminal", &uri),
            "/v1/sandboxes/sbx_1/terminal?cols=120&rows=40"
        );

        let only_tok: Uri = "/v1/sandboxes/sbx_1/browser/cdp?token=sbcdp_v1.a.b"
            .parse()
            .unwrap_or_default();
        assert_eq!(
            path_with_sanitized_query("/v1/sandboxes/sbx_1/browser/cdp", &only_tok),
            "/v1/sandboxes/sbx_1/browser/cdp"
        );
    }

    #[test]
    fn cdp_debugger_url_rewrites_version_and_list_json() {
        let mut headers = HeaderMap::new();
        headers.insert(header::HOST, HeaderValue::from_static("cloud.smortbox.dev"));
        headers.insert(
            HeaderName::from_static("x-forwarded-proto"),
            HeaderValue::from_static("https"),
        );

        let ver = br#"{"Browser":"BloodBrowser/1.0","webSocketDebuggerUrl":"ws://127.0.0.1:9222/devtools/browser/1"}"#;
        let rewritten = rewrite_cdp_debugger_urls(ver, &headers, "sbx_42");
        assert!(rewritten.is_some());
        let parsed: Value = serde_json::from_slice(rewritten.as_deref().unwrap_or(&[]))
            .unwrap_or(Value::Null);
        assert_eq!(
            parsed["webSocketDebuggerUrl"],
            "wss://cloud.smortbox.dev/v1/sandboxes/sbx_42/browser/cdp"
        );

        let list = br#"[{"id":"t1","webSocketDebuggerUrl":"ws://127.0.0.1:9222/devtools/page/t1"}]"#;
        let rewritten_list = rewrite_cdp_debugger_urls(list, &headers, "sbx_42");
        let parsed_list: Value =
            serde_json::from_slice(rewritten_list.as_deref().unwrap_or(&[])).unwrap_or(Value::Null);
        assert_eq!(
            parsed_list[0]["webSocketDebuggerUrl"],
            "wss://cloud.smortbox.dev/v1/sandboxes/sbx_42/browser/cdp"
        );
    }
}
