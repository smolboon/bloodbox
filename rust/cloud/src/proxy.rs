//! Live multi-node HTTP gateway proxy to fleet `smortbox-node` hosts.
//!
//! Forwards authenticated sandbox operations from `smortbox-cloud` to the owning
//! `smortbox-node` URL using `ureq`, preserving status codes, `Content-Type`, and
//! raw response payloads (JSON or binary, e.g. desktop screenshots).

use std::fmt;
use std::time::Duration;

use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde_json::{Map, Value};

/// Default maximum upstream response size buffered by the gateway proxy (64 MiB).
pub const MAX_PROXY_RESPONSE_BYTES: u64 = 64 * 1024 * 1024;
/// Default global HTTP timeout for proxied requests to `smortbox-node`.
const DEFAULT_PROXY_TIMEOUT_SECS: u64 = 30;

/// Cloud-only scheduling and template metadata fields stripped before forwarding
/// `POST /v1/sandboxes` to `smortbox-node` (whose `NewSandbox` uses `deny_unknown_fields`).
const CLOUD_ONLY_CREATE_FIELDS: &[&str] = &[
    "region",
    "strict_region",
    "disk_gb",
    "disk_mb",
    "gpu_type",
    "gpu_count",
    "fork_from_sandbox_id",
    "snapshot_id",
    "template_id",
    "template",
    "auto_suspend_seconds",
    "blood_browser",
    "env",
    "default_ports",
];

/// Supported HTTP methods for proxied node requests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProxyMethod {
    Get,
    Post,
    Put,
    Delete,
    Patch,
}

/// Outbound HTTP request forwarded to a `smortbox-node` instance.
#[derive(Debug, Clone)]
pub struct ProxyRequest {
    pub method: ProxyMethod,
    pub node_url: String,
    pub path_and_query: String,
    pub bearer_token: Option<String>,
    pub content_type: Option<String>,
    pub extra_headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

/// Raw HTTP response received from an upstream `smortbox-node`.
#[derive(Debug, Clone)]
pub struct ProxyResponse {
    pub status: u16,
    pub content_type: Option<String>,
    pub content_disposition: Option<String>,
    pub body: Vec<u8>,
}

impl ProxyResponse {
    /// Returns `true` when upstream replied with a `2xx` HTTP status code.
    #[must_use]
    pub const fn is_success(&self) -> bool {
        self.status >= 200 && self.status < 300
    }

    /// Parses the response body as JSON if valid.
    #[must_use]
    pub fn json_body(&self) -> Option<Value> {
        if self.body.is_empty() {
            return None;
        }
        serde_json::from_slice(&self.body).ok()
    }

    /// Converts this upstream response into an Axum HTTP [`Response`].
    #[must_use]
    pub fn into_axum_response(self) -> Response {
        let status = StatusCode::from_u16(self.status).unwrap_or(StatusCode::BAD_GATEWAY);
        let mut response = (status, self.body).into_response();
        if let Some(ct) = self.content_type
            && let Ok(val) = HeaderValue::from_str(&ct)
        {
            response.headers_mut().insert(header::CONTENT_TYPE, val);
        }
        if let Some(cd) = self.content_disposition
            && let Ok(val) = HeaderValue::from_str(&cd)
        {
            response
                .headers_mut()
                .insert(header::CONTENT_DISPOSITION, val);
        }
        response
    }
}

/// Transport-level error communicating with a fleet `smortbox-node`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProxyError {
    /// Target node URL was unreachable, timed out, or refused connection.
    UpstreamUnreachable(String),
    /// Reading the upstream response body failed.
    UpstreamReadFailed(String),
    /// Blocking worker task panicked or was cancelled.
    TaskFailed(String),
}

impl fmt::Display for ProxyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UpstreamUnreachable(msg) => write!(f, "upstream node unreachable: {msg}"),
            Self::UpstreamReadFailed(msg) => write!(f, "failed reading upstream node response: {msg}"),
            Self::TaskFailed(msg) => write!(f, "proxy worker task failed: {msg}"),
        }
    }
}

impl std::error::Error for ProxyError {}

/// Reusable HTTP proxy client for forwarding sandbox traffic to fleet `smortbox-node` hosts.
#[derive(Clone)]
pub struct NodeProxy {
    agent: ureq::Agent,
    max_response_bytes: u64,
}

impl Default for NodeProxy {
    fn default() -> Self {
        Self::new()
    }
}

impl NodeProxy {
    /// Creates a new [`NodeProxy`] with sensible gateway timeouts, 64 MiB response limit,
    /// and disabled automatic status errors.
    #[must_use]
    pub fn new() -> Self {
        let config = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .proxy(None)
            .timeout_global(Some(Duration::from_secs(DEFAULT_PROXY_TIMEOUT_SECS)))
            .max_redirects(0)
            .build();
        Self {
            agent: config.new_agent(),
            max_response_bytes: MAX_PROXY_RESPONSE_BYTES,
        }
    }

    /// Overrides the maximum upstream response size (in bytes) buffered by this proxy.
    #[must_use]
    pub const fn with_max_response_bytes(mut self, max_bytes: u64) -> Self {
        self.max_response_bytes = max_bytes;
        self
    }

    /// Returns the configured maximum upstream response size in bytes.
    #[must_use]
    pub const fn max_response_bytes(&self) -> u64 {
        self.max_response_bytes
    }

    /// Forwards `request` asynchronously to the target `smortbox-node` via a blocking worker thread.
    ///
    /// # Errors
    /// Returns [`ProxyError`] on network/timeout failure or response body read failure.
    pub async fn forward(&self, request: ProxyRequest) -> Result<ProxyResponse, ProxyError> {
        self.forward_with_limit(request, self.max_response_bytes)
            .await
    }

    /// Forwards `request` asynchronously using an explicit upstream response size limit in bytes.
    ///
    /// # Errors
    /// Returns [`ProxyError`] on network/timeout failure or response body read failure.
    pub async fn forward_with_limit(
        &self,
        request: ProxyRequest,
        max_response_bytes: u64,
    ) -> Result<ProxyResponse, ProxyError> {
        let agent = self.agent.clone();
        tokio::task::spawn_blocking(move || forward_blocking(&agent, &request, max_response_bytes))
            .await
            .map_err(|err| ProxyError::TaskFailed(err.to_string()))?
    }
}

fn forward_blocking(
    agent: &ureq::Agent,
    request: &ProxyRequest,
    max_response_bytes: u64,
) -> Result<ProxyResponse, ProxyError> {
    let url = join_node_url(&request.node_url, &request.path_and_query);
    let mut response = match request.method {
        ProxyMethod::Get => {
            let mut builder = agent.get(&url);
            builder = apply_headers_without_body(builder, request);
            builder
                .call()
                .map_err(|err| ProxyError::UpstreamUnreachable(err.to_string()))?
        }
        ProxyMethod::Delete => {
            let mut builder = agent.delete(&url);
            builder = apply_headers_without_body(builder, request);
            builder
                .call()
                .map_err(|err| ProxyError::UpstreamUnreachable(err.to_string()))?
        }
        ProxyMethod::Post => {
            let mut builder = agent.post(&url);
            builder = apply_headers_with_body(builder, request);
            send_with_body(builder, &request.body)?
        }
        ProxyMethod::Put => {
            let mut builder = agent.put(&url);
            builder = apply_headers_with_body(builder, request);
            send_with_body(builder, &request.body)?
        }
        ProxyMethod::Patch => {
            let mut builder = agent.patch(&url);
            builder = apply_headers_with_body(builder, request);
            send_with_body(builder, &request.body)?
        }
    };

    let status = response.status().as_u16();
    let content_type = response
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let content_disposition = response
        .headers()
        .get("content-disposition")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let body = response
        .body_mut()
        .with_config()
        .limit(max_response_bytes)
        .read_to_vec()
        .map_err(|err| ProxyError::UpstreamReadFailed(err.to_string()))?;

    Ok(ProxyResponse {
        status,
        content_type,
        content_disposition,
        body,
    })
}

fn apply_headers_without_body(
    mut builder: ureq::RequestBuilder<ureq::typestate::WithoutBody>,
    request: &ProxyRequest,
) -> ureq::RequestBuilder<ureq::typestate::WithoutBody> {
    if let Some(token) = request.bearer_token.as_deref()
        && !token.is_empty()
    {
        builder = builder.header("Authorization", &format!("Bearer {token}"));
    }
    for (name, value) in &request.extra_headers {
        builder = builder.header(name.as_str(), value.as_str());
    }
    builder
}

fn apply_headers_with_body(
    mut builder: ureq::RequestBuilder<ureq::typestate::WithBody>,
    request: &ProxyRequest,
) -> ureq::RequestBuilder<ureq::typestate::WithBody> {
    if let Some(token) = request.bearer_token.as_deref()
        && !token.is_empty()
    {
        builder = builder.header("Authorization", &format!("Bearer {token}"));
    }
    if let Some(ct) = request.content_type.as_deref() {
        builder = builder.header("Content-Type", ct);
    } else if !request.body.is_empty() {
        builder = builder.header("Content-Type", "application/json");
    }
    for (name, value) in &request.extra_headers {
        builder = builder.header(name.as_str(), value.as_str());
    }
    builder
}

fn send_with_body(
    builder: ureq::RequestBuilder<ureq::typestate::WithBody>,
    body: &[u8],
) -> Result<ureq::http::Response<ureq::Body>, ProxyError> {
    if body.is_empty() {
        builder
            .send_empty()
            .map_err(|err| ProxyError::UpstreamUnreachable(err.to_string()))
    } else {
        builder
            .send(body)
            .map_err(|err| ProxyError::UpstreamUnreachable(err.to_string()))
    }
}

/// Joins a node's base URL and a path (with optional query string) cleanly.
#[must_use]
pub fn join_node_url(node_url: &str, path_and_query: &str) -> String {
    let base = node_url.trim().trim_end_matches('/');
    if path_and_query.starts_with('/') {
        format!("{base}{path_and_query}")
    } else {
        format!("{base}/{path_and_query}")
    }
}

/// Builds the JSON payload forwarded to `POST {node_url}/v1/sandboxes` by stripping
/// cloud-only scheduling parameters and translating `snapshot_id` -> `snapshot`.
#[must_use]
pub fn build_node_create_payload(raw_obj: &Map<String, Value>) -> Value {
    let mut forwarded = Map::new();
    for (key, value) in raw_obj {
        if CLOUD_ONLY_CREATE_FIELDS.contains(&key.as_str()) {
            continue;
        }
        forwarded.insert(key.clone(), value.clone());
    }
    if !forwarded.contains_key("snapshot")
        && let Some(snap_id) = raw_obj.get("snapshot_id")
        && !snap_id.is_null()
    {
        forwarded.insert("snapshot".into(), snap_id.clone());
    }
    Value::Object(forwarded)
}
