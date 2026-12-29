//! Live HTTP client for `smortbox` microVM node servers (`ureq`).
//!
//! Talks to `SMORTBOX_URL` with optional `SMORTBOX_API_KEY` authentication to
//! provision microVMs, execute shell commands with `auto_wake`, transfer files
//! in `/work`, CoW-fork sandboxes for parallel Zerg swarms, pause/resume/delete
//! sandboxes, and capture graphical desktop screenshots.

use std::collections::BTreeMap;
use std::fmt;
use std::time::Duration;

use serde::{Deserialize, Serialize};

const DEFAULT_TIMEOUT_SECS: u64 = 120;
const MAX_SANDBOX_NAME_LEN: usize = 40;

/// Errors produced while communicating with a `smortbox` microVM server.
#[derive(Debug)]
pub enum SandboxClientError {
    /// Missing or invalid client configuration.
    InvalidConfig(String),
    /// Network or transport-level failure.
    Transport(String),
    /// Non-2xx HTTP response returned by the `smortbox` server.
    Http { status: u16, message: String },
    /// Failed to serialize a request or decode a JSON response body.
    Decode(String),
}

impl fmt::Display for SandboxClientError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidConfig(msg) => write!(f, "invalid smortbox client config: {msg}"),
            Self::Transport(msg) => write!(f, "smortbox transport error: {msg}"),
            Self::Http { status, message } => {
                write!(f, "smortbox server returned HTTP {status}: {message}")
            }
            Self::Decode(msg) => write!(f, "smortbox JSON codec error: {msg}"),
        }
    }
}

impl std::error::Error for SandboxClientError {}

/// Metadata describing a `smortbox` microVM sandbox returned by `/v1/sandboxes*`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SandboxInfo {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub expires_at: String,
    #[serde(default)]
    pub image: String,
    #[serde(default)]
    pub cpus: u32,
    #[serde(default)]
    pub memory_mb: u32,
    #[serde(default)]
    pub internet: bool,
}

/// Output returned by `POST /v1/sandboxes/{id}/exec`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ExecResult {
    #[serde(default)]
    pub stdout: String,
    #[serde(default)]
    pub stderr: String,
    pub exit_code: Option<i32>,
    #[serde(default)]
    pub timed_out: bool,
    #[serde(default)]
    pub truncated: bool,
}

/// Directory entry returned by `GET /v1/sandboxes/{id}/files/list`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SandboxFileEntry {
    pub name: String,
    #[serde(default)]
    pub is_dir: bool,
    #[serde(default)]
    pub bytes: u64,
}

/// Snapshot metadata returned by `POST /v1/sandboxes/{id}/snapshot`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SandboxSnapshotInfo {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub image: String,
    #[serde(default)]
    pub cpus: u32,
    #[serde(default)]
    pub memory_mb: u32,
    #[serde(default)]
    pub internet: bool,
}

/// Raw HTTP response returned by a Blood Browser operation (`POST /v1/sandboxes/{id}/browser/{op}`
/// or `POST {blood_browser_url}/v1/{op}`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BrowserOpResult {
    pub status: u16,
    pub content_type: String,
    pub body: Vec<u8>,
}

#[derive(Debug, Serialize)]
struct CreateSandboxBody<'a> {
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    image: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cpus: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    memory_mb: Option<u32>,
}

#[derive(Debug, Serialize)]
struct ExecBody<'a> {
    command: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    cwd: Option<&'a str>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    env: &'a BTreeMap<String, String>,
    auto_wake: bool,
}

#[derive(Debug, Serialize)]
struct ForkBody {
    count: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
}

#[derive(Debug, Serialize)]
struct SnapshotBody {
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
}

#[derive(Debug, Serialize)]
struct RestoreBody<'a> {
    snapshot: &'a str,
}

/// Synchronous HTTP client for a live `smortbox` node server backed by `ureq`.
#[derive(Clone)]
pub struct SandboxClient {
    base_url: String,
    api_key: Option<String>,
    agent: ureq::Agent,
}

impl fmt::Debug for SandboxClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SandboxClient")
            .field("base_url", &self.base_url)
            .field("has_api_key", &self.api_key.is_some())
            .finish_non_exhaustive()
    }
}

impl SandboxClient {
    /// Creates a new [`SandboxClient`] targeting `base_url` with an optional Bearer API key.
    #[must_use]
    pub fn new(base_url: impl Into<String>, api_key: Option<String>) -> Self {
        let base_url = base_url.into().trim().trim_end_matches('/').to_owned();
        let api_key = api_key
            .map(|k| k.trim().to_owned())
            .filter(|k| !k.is_empty());

        let mut cfg = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(DEFAULT_TIMEOUT_SECS)));

        if is_loopback_url(&base_url) {
            cfg = cfg.proxy(None);
        }

        Self {
            base_url,
            api_key,
            agent: ureq::Agent::new_with_config(cfg.build()),
        }
    }

    /// Builds a [`SandboxClient`] from `SMORTBOX_URL` and optional `SMORTBOX_API_KEY`.
    #[must_use]
    pub fn from_env() -> Option<Self> {
        let url = std::env::var("SMORTBOX_URL")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())?;
        let api_key = std::env::var("SMORTBOX_API_KEY")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        Some(Self::new(url, api_key))
    }

    /// Returns the normalized base URL of the remote `smortbox` server.
    #[must_use]
    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// Provisions a new microVM sandbox via `POST /v1/sandboxes`.
    ///
    /// # Errors
    /// Returns [`SandboxClientError`] if the HTTP request or JSON decoding fails.
    pub fn create_sandbox(
        &self,
        name: &str,
        image: Option<&str>,
        cpus: Option<u32>,
        memory_mb: Option<u32>,
    ) -> Result<SandboxInfo, SandboxClientError> {
        let url = format!("{}/v1/sandboxes", self.base_url);
        let payload = CreateSandboxBody {
            name: sanitize_sandbox_name(name),
            image: image.map(str::trim).filter(|s| !s.is_empty()),
            cpus,
            memory_mb,
        };
        self.post_json(&url, &payload, None)
    }

    /// Executes a shell command inside `sandbox_id` via `POST /v1/sandboxes/{id}/exec`.
    ///
    /// # Errors
    /// Returns [`SandboxClientError`] if the HTTP request or response decoding fails.
    pub fn exec(
        &self,
        sandbox_id: &str,
        command: &str,
        cwd: Option<&str>,
        auto_wake: bool,
    ) -> Result<ExecResult, SandboxClientError> {
        self.exec_with_env(sandbox_id, command, cwd, &BTreeMap::new(), auto_wake)
    }

    /// Executes a shell command with environment variables inside `sandbox_id`.
    ///
    /// # Errors
    /// Returns [`SandboxClientError`] if the HTTP request or response decoding fails.
    pub fn exec_with_env(
        &self,
        sandbox_id: &str,
        command: &str,
        cwd: Option<&str>,
        env: &BTreeMap<String, String>,
        auto_wake: bool,
    ) -> Result<ExecResult, SandboxClientError> {
        let encoded_id = percent_encode_component(sandbox_id);
        let url = format!("{}/v1/sandboxes/{encoded_id}/exec", self.base_url);
        let payload = ExecBody {
            command,
            cwd,
            env,
            auto_wake,
        };
        let extra = auto_wake.then_some(("x-auto-wake", "true"));
        self.post_json(&url, &payload, extra)
    }

    /// Writes raw file bytes into `sandbox_id` at `path` via `PUT /v1/sandboxes/{id}/files`.
    ///
    /// # Errors
    /// Returns [`SandboxClientError`] if the HTTP upload fails or returns non-2xx.
    pub fn write_file(
        &self,
        sandbox_id: &str,
        path: &str,
        bytes: &[u8],
    ) -> Result<(), SandboxClientError> {
        let encoded_id = percent_encode_component(sandbox_id);
        let encoded_path = percent_encode_component(path);
        let url = format!(
            "{}/v1/sandboxes/{encoded_id}/files?path={encoded_path}",
            self.base_url
        );
        let mut req = self
            .agent
            .put(&url)
            .header("content-type", "application/octet-stream");
        if let Some(auth) = self.bearer_header() {
            req = req.header("authorization", &auth);
        }
        let response = req
            .send(bytes)
            .map_err(|e| SandboxClientError::Transport(format!("PUT {url} failed: {e}")))?;
        let _ = check_status_and_read_bytes(response)?;
        Ok(())
    }

    /// Reads raw file bytes from `sandbox_id` at `path` via `GET /v1/sandboxes/{id}/files`.
    ///
    /// # Errors
    /// Returns [`SandboxClientError`] if the HTTP download fails or returns non-2xx.
    pub fn read_file(
        &self,
        sandbox_id: &str,
        path: &str,
    ) -> Result<Vec<u8>, SandboxClientError> {
        let encoded_id = percent_encode_component(sandbox_id);
        let encoded_path = percent_encode_component(path);
        let url = format!(
            "{}/v1/sandboxes/{encoded_id}/files?path={encoded_path}",
            self.base_url
        );
        self.get_bytes(&url)
    }

    /// Lists files inside `path` of `sandbox_id` via `GET /v1/sandboxes/{id}/files/list`.
    ///
    /// # Errors
    /// Returns [`SandboxClientError`] if the HTTP request or JSON decoding fails.
    pub fn list_files(
        &self,
        sandbox_id: &str,
        path: &str,
    ) -> Result<Vec<SandboxFileEntry>, SandboxClientError> {
        let encoded_id = percent_encode_component(sandbox_id);
        let encoded_path = percent_encode_component(path);
        let url = format!(
            "{}/v1/sandboxes/{encoded_id}/files/list?path={encoded_path}",
            self.base_url
        );
        let bytes = self.get_bytes(&url)?;
        serde_json::from_slice(&bytes).map_err(|e| {
            SandboxClientError::Decode(format!("invalid file list response from {url}: {e}"))
        })
    }

    /// Copy-on-write forks `sandbox_id` into `count` isolated child sandboxes via `POST /v1/sandboxes/{id}/fork`.
    ///
    /// # Errors
    /// Returns [`SandboxClientError`] if `count == 0`, the request fails, or decoding fails.
    pub fn fork_sandbox(
        &self,
        sandbox_id: &str,
        count: u32,
        name: Option<&str>,
    ) -> Result<Vec<SandboxInfo>, SandboxClientError> {
        if count == 0 {
            return Err(SandboxClientError::InvalidConfig(
                "fork count must be at least 1".to_owned(),
            ));
        }
        let encoded_id = percent_encode_component(sandbox_id);
        let url = format!("{}/v1/sandboxes/{encoded_id}/fork", self.base_url);
        let payload = ForkBody {
            count,
            name: name.map(sanitize_sandbox_name),
        };
        self.post_json(&url, &payload, None)
    }

    /// Pauses `sandbox_id` via `POST /v1/sandboxes/{id}/pause`.
    ///
    /// # Errors
    /// Returns [`SandboxClientError`] if the HTTP request or JSON decoding fails.
    pub fn pause_sandbox(&self, sandbox_id: &str) -> Result<SandboxInfo, SandboxClientError> {
        let encoded_id = percent_encode_component(sandbox_id);
        let url = format!("{}/v1/sandboxes/{encoded_id}/pause", self.base_url);
        self.post_empty_json(&url)
    }

    /// Resumes `sandbox_id` via `POST /v1/sandboxes/{id}/resume`.
    ///
    /// # Errors
    /// Returns [`SandboxClientError`] if the HTTP request or JSON decoding fails.
    pub fn resume_sandbox(&self, sandbox_id: &str) -> Result<SandboxInfo, SandboxClientError> {
        let encoded_id = percent_encode_component(sandbox_id);
        let url = format!("{}/v1/sandboxes/{encoded_id}/resume", self.base_url);
        self.post_empty_json(&url)
    }

    /// Captures a live microVM snapshot of `sandbox_id` via `POST /v1/sandboxes/{id}/snapshot`.
    ///
    /// # Errors
    /// Returns [`SandboxClientError`] if the HTTP request or JSON decoding fails.
    pub fn create_snapshot(
        &self,
        sandbox_id: &str,
        label: Option<&str>,
    ) -> Result<SandboxSnapshotInfo, SandboxClientError> {
        let encoded_id = percent_encode_component(sandbox_id);
        let url = format!("{}/v1/sandboxes/{encoded_id}/snapshot", self.base_url);
        let payload = SnapshotBody {
            name: label
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(sanitize_sandbox_name),
        };
        self.post_json(&url, &payload, None)
    }

    /// Restores `sandbox_id` in place from `snapshot_id` via `POST /v1/sandboxes/{id}/restore`.
    ///
    /// # Errors
    /// Returns [`SandboxClientError`] if `snapshot_id` is blank, the HTTP request fails, or decoding fails.
    pub fn restore_snapshot(
        &self,
        sandbox_id: &str,
        snapshot_id: &str,
    ) -> Result<SandboxInfo, SandboxClientError> {
        let trimmed = snapshot_id.trim();
        if trimmed.is_empty() {
            return Err(SandboxClientError::InvalidConfig(
                "snapshot id must not be empty".to_owned(),
            ));
        }
        let encoded_id = percent_encode_component(sandbox_id);
        let url = format!("{}/v1/sandboxes/{encoded_id}/restore", self.base_url);
        self.post_json(&url, &RestoreBody { snapshot: trimmed }, None)
    }

    /// Deletes `sandbox_id` via `DELETE /v1/sandboxes/{id}`.
    ///
    /// # Errors
    /// Returns [`SandboxClientError`] if the HTTP request fails or returns non-2xx.
    pub fn delete_sandbox(&self, sandbox_id: &str) -> Result<(), SandboxClientError> {
        let encoded_id = percent_encode_component(sandbox_id);
        let url = format!("{}/v1/sandboxes/{encoded_id}", self.base_url);
        let mut req = self.agent.delete(&url);
        if let Some(auth) = self.bearer_header() {
            req = req.header("authorization", &auth);
        }
        let response = req
            .call()
            .map_err(|e| SandboxClientError::Transport(format!("DELETE {url} failed: {e}")))?;
        let _ = check_status_and_read_bytes(response)?;
        Ok(())
    }

    /// Captures a PNG desktop screenshot from `sandbox_id` via `GET /v1/sandboxes/{id}/desktop/screenshot`.
    ///
    /// # Errors
    /// Returns [`SandboxClientError`] if the HTTP request fails or returns non-2xx.
    pub fn desktop_screenshot(&self, sandbox_id: &str) -> Result<Vec<u8>, SandboxClientError> {
        let encoded_id = percent_encode_component(sandbox_id);
        let url = format!(
            "{}/v1/sandboxes/{encoded_id}/desktop/screenshot",
            self.base_url
        );
        self.get_bytes(&url)
    }

    /// Executes a Blood Browser operation inside `sandbox_id` via
    /// `POST /v1/sandboxes/{id}/browser/{op}` with `X-Auto-Wake: true`.
    ///
    /// # Errors
    /// Returns [`SandboxClientError`] if serialization, transport, or upstream HTTP fails.
    pub fn browser_op(
        &self,
        sandbox_id: &str,
        op: &str,
        payload: &serde_json::Value,
    ) -> Result<BrowserOpResult, SandboxClientError> {
        let encoded_id = percent_encode_component(sandbox_id);
        let encoded_op = percent_encode_component(op);
        let url = format!(
            "{}/v1/sandboxes/{encoded_id}/browser/{encoded_op}",
            self.base_url
        );
        let encoded = serde_json::to_vec(payload).map_err(|e| {
            SandboxClientError::Decode(format!("failed to serialize browser payload: {e}"))
        })?;
        let mut req = self
            .agent
            .post(&url)
            .header("content-type", "application/json")
            .header("x-auto-wake", "true");
        if let Some(auth) = self.bearer_header() {
            req = req.header("authorization", &auth);
        }
        let response = req
            .send(&encoded[..])
            .map_err(|e| SandboxClientError::Transport(format!("POST {url} failed: {e}")))?;
        read_browser_response(response)
    }

    fn bearer_header(&self) -> Option<String> {
        self.api_key
            .as_deref()
            .map(|token| format!("Bearer {token}"))
    }

    fn get_bytes(&self, url: &str) -> Result<Vec<u8>, SandboxClientError> {
        let mut req = self.agent.get(url);
        if let Some(auth) = self.bearer_header() {
            req = req.header("authorization", &auth);
        }
        let response = req
            .call()
            .map_err(|e| SandboxClientError::Transport(format!("GET {url} failed: {e}")))?;
        check_status_and_read_bytes(response)
    }

    fn post_json<B, R>(
        &self,
        url: &str,
        body: &B,
        extra_header: Option<(&str, &str)>,
    ) -> Result<R, SandboxClientError>
    where
        B: Serialize,
        R: serde::de::DeserializeOwned,
    {
        let encoded = serde_json::to_vec(body)
            .map_err(|e| SandboxClientError::Decode(format!("failed to serialize request: {e}")))?;
        let mut req = self
            .agent
            .post(url)
            .header("content-type", "application/json");
        if let Some(auth) = self.bearer_header() {
            req = req.header("authorization", &auth);
        }
        if let Some((k, v)) = extra_header {
            req = req.header(k, v);
        }
        let response = req
            .send(&encoded[..])
            .map_err(|e| SandboxClientError::Transport(format!("POST {url} failed: {e}")))?;
        let bytes = check_status_and_read_bytes(response)?;
        serde_json::from_slice(&bytes).map_err(|e| {
            SandboxClientError::Decode(format!("invalid JSON response from {url}: {e}"))
        })
    }

    fn post_empty_json<R>(&self, url: &str) -> Result<R, SandboxClientError>
    where
        R: serde::de::DeserializeOwned,
    {
        let mut req = self.agent.post(url);
        if let Some(auth) = self.bearer_header() {
            req = req.header("authorization", &auth);
        }
        let response = req
            .send(&[][..])
            .map_err(|e| SandboxClientError::Transport(format!("POST {url} failed: {e}")))?;
        let bytes = check_status_and_read_bytes(response)?;
        serde_json::from_slice(&bytes).map_err(|e| {
            SandboxClientError::Decode(format!("invalid JSON response from {url}: {e}"))
        })
    }
}

fn check_status_and_read_bytes(
    mut response: ureq::http::Response<ureq::Body>,
) -> Result<Vec<u8>, SandboxClientError> {
    let status = response.status().as_u16();
    let bytes = response
        .body_mut()
        .read_to_vec()
        .map_err(|e| SandboxClientError::Transport(format!("failed reading response body: {e}")))?;
    if (200..300).contains(&status) {
        Ok(bytes)
    } else {
        let message = String::from_utf8_lossy(&bytes).trim().to_owned();
        Err(SandboxClientError::Http { status, message })
    }
}

fn read_browser_response(
    mut response: ureq::http::Response<ureq::Body>,
) -> Result<BrowserOpResult, SandboxClientError> {
    let status = response.status().as_u16();
    let content_type = response
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("application/octet-stream")
        .to_owned();
    let body = response
        .body_mut()
        .read_to_vec()
        .map_err(|e| SandboxClientError::Transport(format!("failed reading response body: {e}")))?;
    if (200..300).contains(&status) {
        Ok(BrowserOpResult {
            status,
            content_type,
            body,
        })
    } else {
        let message = String::from_utf8_lossy(&body).trim().to_owned();
        Err(SandboxClientError::Http { status, message })
    }
}

/// Executes a Blood Browser operation directly against a `blood-browser` pool at
/// `POST {base_url}/v1/{op}` (disabling HTTP proxies for loopback targets).
///
/// # Errors
/// Returns [`SandboxClientError`] if serialization, transport, or upstream HTTP fails.
pub fn call_blood_browser_pool(
    base_url: &str,
    token: Option<&str>,
    op: &str,
    payload: &serde_json::Value,
) -> Result<BrowserOpResult, SandboxClientError> {
    let normalized = base_url.trim().trim_end_matches('/');
    if normalized.is_empty() {
        return Err(SandboxClientError::InvalidConfig(
            "blood_browser_url must not be empty".to_owned(),
        ));
    }
    let encoded_op = percent_encode_component(op);
    let url = format!("{normalized}/v1/{encoded_op}");
    let encoded = serde_json::to_vec(payload).map_err(|e| {
        SandboxClientError::Decode(format!("failed to serialize browser payload: {e}"))
    })?;

    let mut cfg = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(DEFAULT_TIMEOUT_SECS)));
    if is_loopback_url(&url) {
        cfg = cfg.proxy(None);
    }
    let agent = ureq::Agent::new_with_config(cfg.build());

    let mut req = agent
        .post(&url)
        .header("content-type", "application/json");
    if let Some(tok) = token.map(str::trim).filter(|t| !t.is_empty()) {
        req = req.header("authorization", &format!("Bearer {tok}"));
    }
    let response = req
        .send(&encoded[..])
        .map_err(|e| SandboxClientError::Transport(format!("POST {url} failed: {e}")))?;
    read_browser_response(response)
}

/// Sanitizes an arbitrary label into a valid `smortbox` sandbox name
/// (1..=40 lowercase ASCII letters, digits, or hyphens).
#[must_use]
pub fn sanitize_sandbox_name(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(MAX_SANDBOX_NAME_LEN));
    let mut prev_hyphen = true;
    for ch in raw.chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_lowercase() || lower.is_ascii_digit() {
            out.push(lower);
            prev_hyphen = false;
        } else if !prev_hyphen {
            out.push('-');
            prev_hyphen = true;
        }
        if out.len() >= MAX_SANDBOX_NAME_LEN {
            break;
        }
    }
    let trimmed = out.trim_matches('-').to_owned();
    if trimmed.is_empty() {
        "smortbox".to_owned()
    } else {
        trimmed
    }
}

pub(crate) fn is_loopback_url(url: &str) -> bool {
    let rest = url
        .strip_prefix("http://")
        .or_else(|| url.strip_prefix("https://"))
        .unwrap_or(url);
    let authority = rest.split('/').next().unwrap_or_default();
    let host = if let Some(v6) = authority.strip_prefix('[') {
        v6.split(']').next().unwrap_or_default()
    } else {
        authority.split(':').next().unwrap_or_default()
    };
    matches!(host, "127.0.0.1" | "localhost" | "::1")
}

fn percent_encode_component(input: &str) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(input.len());
    for byte in input.as_bytes() {
        let is_unreserved =
            byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~');
        if is_unreserved {
            out.push(char::from(*byte));
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_sandbox_names_to_smortbox_constraints() {
        assert_eq!(sanitize_sandbox_name("thr_Ab12_CD"), "thr-ab12-cd");
        assert_eq!(sanitize_sandbox_name("   ---  "), "smortbox");
        let long = "a".repeat(60);
        assert_eq!(sanitize_sandbox_name(&long).len(), MAX_SANDBOX_NAME_LEN);
    }

    #[test]
    fn percent_encodes_query_paths_safely() {
        assert_eq!(
            percent_encode_component("/work/src/my file.rs"),
            "%2Fwork%2Fsrc%2Fmy%20file.rs"
        );
    }
}
