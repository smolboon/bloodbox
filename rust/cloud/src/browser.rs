//! Blood Browser multi-tenant control plane helpers: job validation, SSRF protection,
//! tenant session isolation, URL audit sanitization, and ephemeral Ed25519 CDP tokens.

use std::fmt;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::str::FromStr;
use std::sync::Arc;

use aws_lc_rs::signature::{self, Ed25519KeyPair, KeyPair, UnparsedPublicKey};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::crypto::{MasterKey, format_rfc3339, generate_id, now_unix, random_bytes, sha256_hex};

/// Allowed Blood Browser operations accepted on `/v1/browser/{op}` and
/// `/v1/sandboxes/{id}/browser/{op}`.
pub const ALLOWED_BROWSER_OPS: [&str; 11] = [
    "render",
    "screenshot",
    "markdown",
    "html",
    "text",
    "links",
    "metadata",
    "tables",
    "extract",
    "evaluate",
    "pdf",
];

/// Default maximum upstream response size buffered from a shared `blood-browser` pool (32 MiB).
pub const DEFAULT_BROWSER_MAX_RESPONSE_BYTES: usize = 32 * 1024 * 1024;
/// Maximum allowed per-job browser timeout in milliseconds (60 seconds).
pub const MAX_BROWSER_TIMEOUT_MS: u64 = 60_000;
/// Maximum length in bytes of a tenant-namespaced browser session ID.
pub const MAX_SESSION_ID_BYTES: usize = 128;

/// Default lifetime (seconds) for an ephemeral Ed25519 CDP token (5 minutes).
pub const DEFAULT_CDP_TOKEN_TTL_SECS: u64 = 300;
/// Maximum allowed lifetime (seconds) for an ephemeral Ed25519 CDP token (1 hour).
pub const MAX_CDP_TOKEN_TTL_SECS: u64 = 3_600;

const CDP_TOKEN_PREFIX: &str = "sbcdp_v1";
const CDP_SIGNING_DOMAIN: &str = "smortbox-cdp-v1";
const CDP_CA_SEED_DOMAIN: &[u8] = b"smortbox-cloud-cdp-ca-v1";
const CDP_PUBKEY_PREFIX: &str = "ed25519:";

/// Returns `true` if `op` is a supported Blood Browser operation.
#[must_use]
pub fn is_allowed_browser_op(op: &str) -> bool {
    ALLOWED_BROWSER_OPS.contains(&op)
}

/// Configuration for a shared serverless `blood-browser` worker pool.
#[derive(Clone, PartialEq, Eq)]
pub struct BrowserPoolConfig {
    /// Base URL of the `blood-browser` pool (e.g. `http://127.0.0.1:9223`).
    pub url: String,
    /// Optional bearer token sent to the `blood-browser` pool.
    pub token: Option<String>,
    /// Maximum response payload buffered from the pool (defaults to 32 MiB).
    pub max_response_bytes: usize,
}

impl fmt::Debug for BrowserPoolConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BrowserPoolConfig")
            .field("url", &self.url)
            .field("token", &self.token.as_ref().map(|_| "[REDACTED]"))
            .field("max_response_bytes", &self.max_response_bytes)
            .finish()
    }
}

impl BrowserPoolConfig {
    /// Creates a new [`BrowserPoolConfig`] with the default 32 MiB response limit.
    #[must_use]
    pub fn new(url: impl Into<String>, token: Option<String>) -> Self {
        let cleaned_url = url.into().trim().trim_end_matches('/').to_owned();
        let cleaned_token = token
            .map(|t| t.trim().to_owned())
            .filter(|t| !t.is_empty());
        Self {
            url: cleaned_url,
            token: cleaned_token,
            max_response_bytes: DEFAULT_BROWSER_MAX_RESPONSE_BYTES,
        }
    }

    /// Overrides the maximum upstream response size in bytes.
    #[must_use]
    pub const fn with_max_response_bytes(mut self, max_response_bytes: usize) -> Self {
        self.max_response_bytes = max_response_bytes;
        self
    }
}

/// Validation failure returned by [`validate_and_prepare_browser_job`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BrowserValidationError {
    /// Operation name is not in [`ALLOWED_BROWSER_OPS`].
    UnsupportedOperation(String),
    /// Request body was not a valid JSON object.
    InvalidJson(String),
    /// Target `url` had an invalid syntax or disallowed scheme.
    InvalidUrl(String),
    /// Target `url` pointed to a private, loopback, link-local, or metadata host on a shared pool.
    BlockedDestination(String),
    /// `timeout_ms` was zero, non-integer, or exceeded [`MAX_BROWSER_TIMEOUT_MS`].
    InvalidTimeout(String),
    /// Another request field had an invalid type or value.
    InvalidField(String),
}

impl BrowserValidationError {
    /// Stable machine-readable error code for structured HTTP error envelopes.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::UnsupportedOperation(_) => "unsupported_browser_op",
            Self::InvalidJson(_) => "invalid_json",
            Self::InvalidUrl(_) => "invalid_browser_url",
            Self::BlockedDestination(_) => "blocked_browser_destination",
            Self::InvalidTimeout(_) => "invalid_timeout_ms",
            Self::InvalidField(_) => "invalid_field",
        }
    }
}

impl fmt::Display for BrowserValidationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedOperation(op) => write!(
                f,
                "unsupported browser operation '{op}'; allowed: {}",
                ALLOWED_BROWSER_OPS.join(", ")
            ),
            Self::InvalidJson(msg) => write!(f, "invalid browser request JSON: {msg}"),
            Self::InvalidUrl(msg) => write!(f, "invalid browser URL: {msg}"),
            Self::BlockedDestination(msg) => {
                write!(f, "blocked destination on shared browser pool: {msg}")
            }
            Self::InvalidTimeout(msg) => write!(f, "invalid timeout_ms: {msg}"),
            Self::InvalidField(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for BrowserValidationError {}

/// Validated, tenant-isolated browser job ready to forward to a shared pool or Firecracker sandbox.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedBrowserJob {
    /// Validated operation name from [`ALLOWED_BROWSER_OPS`].
    pub op: String,
    /// Required API key scope (`browser:read` or `browser:write`).
    pub required_scope: &'static str,
    /// Scheme + host + path only (userinfo, query string, and fragment stripped) for audit logging.
    pub sanitized_url: Option<String>,
    /// Optional explicit target sandbox ID extracted (and stripped) from the request payload.
    pub sandbox_id: Option<String>,
    /// Tenant-namespaced session ID when running on a shared pool with a non-empty `session`.
    pub namespaced_session: Option<String>,
    /// Sanitized JSON request body ready for upstream forwarding.
    pub forwarded_body: Vec<u8>,
}

/// Peeks an optional `sandbox_id` from a raw JSON object body without mutating it.
///
/// Returns `None` if the body is not a JSON object or does not contain a non-empty string `sandbox_id`.
#[must_use]
pub fn peek_sandbox_id(body: &[u8]) -> Option<String> {
    if body.trim_ascii_start().first() != Some(&b'{') {
        return None;
    }
    let val: Value = serde_json::from_slice(body).ok()?;
    val.as_object()?
        .get("sandbox_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

/// Computes a deterministic tenant-namespaced browser session ID (`org_<16-hex>:<sanitized>`,
/// truncated to 128 bytes) so organizations can never collide on a shared `blood-browser` pool.
#[must_use]
pub fn namespace_session_id(org_id: &str, raw_session: &str) -> String {
    let hash = sha256_hex(org_id.as_bytes());
    let prefix = &hash[..16];
    let sanitized: String = raw_session
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let mut full = format!("org_{prefix}:{sanitized}");
    if full.len() > MAX_SESSION_ID_BYTES {
        full.truncate(MAX_SESSION_ID_BYTES);
    }
    full
}

/// Validates and sanitizes a Blood Browser job payload for forwarding.
///
/// Enforces:
/// - `op` membership in [`ALLOWED_BROWSER_OPS`]
/// - Valid JSON object payload
/// - `url` scheme restriction (`http://` or `https://` only)
/// - Shared-pool SSRF destination blocking, `proxy` field stripping, and `org_<hash>:<session>` isolation
/// - `timeout_ms <= 60_000`
/// - Scope classification (`browser:write` for `evaluate` or non-empty `actions`/`script`, else `browser:read`)
/// - Safe `sanitized_url` extraction (scheme + host + path only)
/// - `sandbox_id` extraction and stripping
///
/// # Errors
/// Returns [`BrowserValidationError`] when any security or schema check fails.
pub fn validate_and_prepare_browser_job(
    body: &[u8],
    op: &str,
    org_id: &str,
    is_shared_pool: bool,
) -> Result<PreparedBrowserJob, BrowserValidationError> {
    if !is_allowed_browser_op(op) {
        return Err(BrowserValidationError::UnsupportedOperation(op.to_owned()));
    }

    if body.trim_ascii_start().first() != Some(&b'{') {
        return Err(BrowserValidationError::InvalidJson(
            "request body must be a JSON object".into(),
        ));
    }
    let parsed_value: Value = serde_json::from_slice(body)
        .map_err(|err| BrowserValidationError::InvalidJson(err.to_string()))?;
    let mut obj = parsed_value.as_object().cloned().ok_or_else(|| {
        BrowserValidationError::InvalidJson("request body must be a JSON object".into())
    })?;

    let sanitized_url = validate_optional_url(&obj, is_shared_pool)?;
    validate_optional_timeout(&obj)?;
    let sandbox_id = extract_and_strip_sandbox_id(&mut obj)?;

    let required_scope = if op == "evaluate"
        || has_non_empty_actions(&obj)
        || has_non_empty_script(&obj)
    {
        "browser:write"
    } else {
        "browser:read"
    };

    let namespaced_session = if is_shared_pool {
        obj.remove("proxy");
        namespace_optional_session(&mut obj, org_id)?
    } else {
        None
    };

    let forwarded_body = serde_json::to_vec(&Value::Object(obj))
        .map_err(|err| BrowserValidationError::InvalidJson(err.to_string()))?;

    Ok(PreparedBrowserJob {
        op: op.to_owned(),
        required_scope,
        sanitized_url,
        sandbox_id,
        namespaced_session,
        forwarded_body,
    })
}

fn validate_optional_url(
    obj: &Map<String, Value>,
    is_shared_pool: bool,
) -> Result<Option<String>, BrowserValidationError> {
    let Some(raw_val) = obj.get("url") else {
        return Ok(None);
    };
    if raw_val.is_null() {
        return Ok(None);
    }
    let Some(raw_url) = raw_val.as_str() else {
        return Err(BrowserValidationError::InvalidUrl(
            "field 'url' must be a string".into(),
        ));
    };

    let parsed = parse_http_url(raw_url)?;
    if is_shared_pool {
        validate_public_host(&parsed.host)?;
    }

    Ok(Some(parsed.sanitized_url()))
}

fn validate_optional_timeout(obj: &Map<String, Value>) -> Result<(), BrowserValidationError> {
    let Some(raw_val) = obj.get("timeout_ms") else {
        return Ok(());
    };
    if raw_val.is_null() {
        return Ok(());
    }
    let Some(ms) = raw_val.as_u64() else {
        return Err(BrowserValidationError::InvalidTimeout(format!(
            "timeout_ms must be an integer between 1 and {MAX_BROWSER_TIMEOUT_MS}"
        )));
    };
    if ms == 0 || ms > MAX_BROWSER_TIMEOUT_MS {
        return Err(BrowserValidationError::InvalidTimeout(format!(
            "timeout_ms must be between 1 and {MAX_BROWSER_TIMEOUT_MS}, got {ms}"
        )));
    }
    Ok(())
}

fn extract_and_strip_sandbox_id(
    obj: &mut Map<String, Value>,
) -> Result<Option<String>, BrowserValidationError> {
    match obj.remove("sandbox_id") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(raw)) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                Ok(None)
            } else {
                Ok(Some(trimmed.to_owned()))
            }
        }
        Some(_) => Err(BrowserValidationError::InvalidField(
            "field 'sandbox_id' must be a string".into(),
        )),
    }
}

fn namespace_optional_session(
    obj: &mut Map<String, Value>,
    org_id: &str,
) -> Result<Option<String>, BrowserValidationError> {
    let Some(raw_val) = obj.get("session") else {
        return Ok(None);
    };
    if raw_val.is_null() {
        obj.remove("session");
        return Ok(None);
    }
    let Some(raw_session) = raw_val.as_str() else {
        return Err(BrowserValidationError::InvalidField(
            "field 'session' must be a string".into(),
        ));
    };
    let trimmed = raw_session.trim();
    if trimmed.is_empty() {
        obj.remove("session");
        return Ok(None);
    }
    let namespaced = namespace_session_id(org_id, trimmed);
    obj.insert("session".into(), Value::String(namespaced.clone()));
    Ok(Some(namespaced))
}

fn has_non_empty_actions(obj: &Map<String, Value>) -> bool {
    match obj.get("actions") {
        None | Some(Value::Null) => false,
        Some(Value::Array(items)) => !items.is_empty(),
        Some(Value::String(s)) => !s.trim().is_empty(),
        Some(_) => true,
    }
}

fn has_non_empty_script(obj: &Map<String, Value>) -> bool {
    match obj.get("script") {
        None | Some(Value::Null) => false,
        Some(Value::String(s)) => !s.trim().is_empty(),
        Some(Value::Array(items)) => !items.is_empty(),
        Some(_) => true,
    }
}

struct ParsedHttpUrl {
    scheme: &'static str,
    host: String,
    port: Option<u16>,
    is_ipv6_literal: bool,
    path: String,
}

impl ParsedHttpUrl {
    fn sanitized_url(&self) -> String {
        let mut out = String::new();
        out.push_str(self.scheme);
        out.push_str("://");
        if self.is_ipv6_literal {
            out.push('[');
            out.push_str(&self.host);
            out.push(']');
        } else {
            out.push_str(&self.host);
        }
        if let Some(port) = self.port {
            out.push(':');
            out.push_str(&port.to_string());
        }
        out.push_str(&self.path);
        out
    }
}

fn parse_http_url(raw: &str) -> Result<ParsedHttpUrl, BrowserValidationError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(BrowserValidationError::InvalidUrl(
            "url must not be empty".into(),
        ));
    }
    if trimmed
        .bytes()
        .any(|b| b < 0x20 || b == 0x7f || b == b' ')
    {
        return Err(BrowserValidationError::InvalidUrl(
            "url contains disallowed control characters or spaces".into(),
        ));
    }

    let (scheme, rest) = if trimmed.len() >= 8 && trimmed[..8].eq_ignore_ascii_case("https://") {
        ("https", &trimmed[8..])
    } else if trimmed.len() >= 7 && trimmed[..7].eq_ignore_ascii_case("http://") {
        ("http", &trimmed[7..])
    } else {
        return Err(BrowserValidationError::InvalidUrl(
            "url must start with 'http://' or 'https://'".into(),
        ));
    };

    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    let tail = &rest[authority_end..];

    if authority.is_empty() {
        return Err(BrowserValidationError::InvalidUrl(
            "url is missing host".into(),
        ));
    }
    if authority.contains('\\') {
        return Err(BrowserValidationError::InvalidUrl(
            "url authority must not contain backslashes".into(),
        ));
    }

    // Use the last '@' so crafted userinfo (`example.com@127.0.0.1`) cannot disguise the real host.
    let hostport = authority.rsplit_once('@').map_or(authority, |(_, hp)| hp);
    if hostport.is_empty() {
        return Err(BrowserValidationError::InvalidUrl(
            "url is missing host after userinfo".into(),
        ));
    }

    let (host, port, is_ipv6_literal) = parse_hostport(hostport)?;

    // Keep path only; strip query ('?') and fragment ('#').
    let path_end = tail.find(['?', '#']).unwrap_or(tail.len());
    let path = tail[..path_end].to_owned();

    Ok(ParsedHttpUrl {
        scheme,
        host,
        port,
        is_ipv6_literal,
        path,
    })
}

fn parse_hostport(hostport: &str) -> Result<(String, Option<u16>, bool), BrowserValidationError> {
    if let Some(rest) = hostport.strip_prefix('[') {
        let Some((ipv6_host, after_bracket)) = rest.split_once(']') else {
            return Err(BrowserValidationError::InvalidUrl(
                "unclosed IPv6 host literal".into(),
            ));
        };
        if ipv6_host.is_empty() {
            return Err(BrowserValidationError::InvalidUrl(
                "empty IPv6 host literal".into(),
            ));
        }
        let port = if after_bracket.is_empty() {
            None
        } else if let Some(port_str) = after_bracket.strip_prefix(':') {
            Some(parse_port(port_str)?)
        } else {
            return Err(BrowserValidationError::InvalidUrl(
                "unexpected characters after IPv6 host literal".into(),
            ));
        };
        return Ok((ipv6_host.to_ascii_lowercase(), port, true));
    }

    if let Some((h, port_str)) = hostport.split_once(':') {
        if port_str.contains(':') {
            // Unbracketed IPv6 literal such as `http://::1/` — keep raw so SSRF checks catch it,
            // or reject cleanly as invalid/blocked.
            if Ipv6Addr::from_str(hostport).is_ok() {
                return Ok((hostport.to_ascii_lowercase(), None, true));
            }
            return Err(BrowserValidationError::InvalidUrl(
                "IPv6 hosts must be enclosed in square brackets".into(),
            ));
        }
        if h.is_empty() {
            return Err(BrowserValidationError::InvalidUrl(
                "url is missing host".into(),
            ));
        }
        let port = if port_str.is_empty() {
            None
        } else {
            Some(parse_port(port_str)?)
        };
        return Ok((h.to_ascii_lowercase(), port, false));
    }

    Ok((hostport.to_ascii_lowercase(), None, false))
}

fn parse_port(port_str: &str) -> Result<u16, BrowserValidationError> {
    if port_str.is_empty() || !port_str.bytes().all(|b| b.is_ascii_digit()) {
        return Err(BrowserValidationError::InvalidUrl(format!(
            "invalid port '{port_str}'"
        )));
    }
    let port = port_str
        .parse::<u16>()
        .map_err(|_| BrowserValidationError::InvalidUrl(format!("port '{port_str}' out of range")))?;
    if port == 0 {
        return Err(BrowserValidationError::InvalidUrl(
            "port 0 is not allowed".into(),
        ));
    }
    Ok(port)
}

fn validate_public_host(raw_host: &str) -> Result<(), BrowserValidationError> {
    let host = raw_host
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.')
        .to_ascii_lowercase();

    if host.is_empty() {
        return Err(BrowserValidationError::InvalidUrl("host is empty".into()));
    }

    if host.contains('%') {
        return Err(BrowserValidationError::BlockedDestination(
            "scoped IPv6 zone identifiers are forbidden".into(),
        ));
    }

    let last_label = host.rsplit('.').next().unwrap_or("");
    if matches!(last_label, "localhost" | "local" | "internal")
        || host == "metadata.google.internal"
        || host == "metadata"
    {
        return Err(BrowserValidationError::BlockedDestination(format!(
            "host '{host}' is private or internal"
        )));
    }

    if let Some(v4) = parse_ipv4_lenient(&host) {
        if is_forbidden_ipv4(v4) {
            return Err(BrowserValidationError::BlockedDestination(format!(
                "IPv4 address '{v4}' is private, loopback, link-local, or reserved"
            )));
        }
        return Ok(());
    }

    if let Ok(v6) = Ipv6Addr::from_str(&host) {
        if is_forbidden_ipv6(v6) {
            return Err(BrowserValidationError::BlockedDestination(format!(
                "IPv6 address '{v6}' is loopback, private, link-local, or reserved"
            )));
        }
        return Ok(());
    }

    Ok(())
}

const fn is_forbidden_ipv4(ip: Ipv4Addr) -> bool {
    let [a, b, _, _] = ip.octets();
    ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_unspecified()
        || ip.is_broadcast()
        || ip.is_multicast()
        || a == 0
        || (a == 100 && (b & 0xC0) == 64)
}

const fn is_forbidden_ipv6(ip: Ipv6Addr) -> bool {
    if let Some(mapped_v4) = ip.to_ipv4_mapped() {
        return is_forbidden_ipv4(mapped_v4);
    }
    let seg0 = ip.segments()[0];
    let is_unique_local = (seg0 & 0xfe00) == 0xfc00;
    let is_link_local = (seg0 & 0xffc0) == 0xfe80;
    ip.is_loopback() || ip.is_unspecified() || ip.is_multicast() || is_unique_local || is_link_local
}

/// Parses standard dotted-quad IPv4 as well as legacy `inet_aton` integer/hex/octal/short forms
/// so obfuscated loopback or metadata IPs (`2130706433`, `0x7f000001`, `127.1`, `0177.0.0.1`)
/// cannot bypass SSRF validation.
fn parse_ipv4_lenient(host: &str) -> Option<Ipv4Addr> {
    if let Ok(ip) = Ipv4Addr::from_str(host) {
        return Some(ip);
    }

    let parts: Vec<&str> = host.split('.').collect();
    if parts.is_empty() || parts.len() > 4 {
        return None;
    }

    let mut nums = Vec::with_capacity(parts.len());
    for part in parts {
        nums.push(parse_c_int_u32(part)?);
    }

    match nums.as_slice() {
        [a] => Some(Ipv4Addr::from(*a)),
        [a, b] if *a <= 0xff && *b <= 0x00ff_ffff => Some(Ipv4Addr::from((a << 24) | b)),
        [a, b, c] if *a <= 0xff && *b <= 0xff && *c <= 0xffff => {
            Some(Ipv4Addr::from((a << 24) | (b << 16) | c))
        }
        [a, b, c, d] if *a <= 0xff && *b <= 0xff && *c <= 0xff && *d <= 0xff => {
            Some(Ipv4Addr::from((a << 24) | (b << 16) | (c << 8) | d))
        }
        _ => None,
    }
}

fn parse_c_int_u32(part: &str) -> Option<u32> {
    if part.is_empty() {
        return None;
    }
    if let Some(hex) = part.strip_prefix("0x").or_else(|| part.strip_prefix("0X")) {
        if hex.is_empty() {
            return None;
        }
        return u32::from_str_radix(hex, 16).ok();
    }
    if part.len() > 1 && part.starts_with('0') && part.bytes().all(|b| (b'0'..=b'7').contains(&b)) {
        return u32::from_str_radix(part, 8).ok();
    }
    if part.bytes().all(|b| b.is_ascii_digit()) {
        return part.parse::<u32>().ok();
    }
    None
}

// ---------- Ephemeral Ed25519 CDP Token Authority (`sbcdp_v1`) ----------

/// Errors produced by ephemeral CDP token issuance or cryptographic verification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CdpTokenError {
    /// CA key material could not be initialized.
    InvalidKey(String),
    /// Requested TTL was zero or exceeded [`MAX_CDP_TOKEN_TTL_SECS`].
    InvalidTtl(String),
    /// Token string did not match `sbcdp_v1.<payload>.<signature>`.
    MalformedToken(String),
    /// Ed25519 signature did not verify against the CDP CA public key.
    InvalidSignature,
    /// Token has expired (`now >= expires_at`).
    Expired { expires_at: i64 },
    /// Underlying OS entropy failure.
    EntropyFailed(String),
}

impl fmt::Display for CdpTokenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidKey(msg) => write!(f, "invalid CDP CA key: {msg}"),
            Self::InvalidTtl(msg) => write!(f, "invalid CDP token TTL: {msg}"),
            Self::MalformedToken(msg) => write!(f, "malformed CDP token: {msg}"),
            Self::InvalidSignature => f.write_str("CDP token Ed25519 signature verification failed"),
            Self::Expired { expires_at } => {
                write!(f, "CDP token expired at {}", format_rfc3339(*expires_at))
            }
            Self::EntropyFailed(msg) => write!(f, "entropy failure: {msg}"),
        }
    }
}

impl std::error::Error for CdpTokenError {}

/// Signed claims embedded inside an ephemeral `sbcdp_v1` CDP access token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CdpTokenClaims {
    pub jti: String,
    pub org_id: String,
    pub sandbox_id: String,
    pub node_id: String,
    pub node_url: String,
    pub issued_at: i64,
    pub expires_at: i64,
}

/// Parameters for issuing a signed ephemeral `sbcdp_v1` CDP token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssueCdpTokenInput<'a> {
    pub org_id: &'a str,
    pub sandbox_id: &'a str,
    pub node_id: &'a str,
    pub node_url: &'a str,
    pub ttl_seconds: Option<u64>,
}

/// Response payload returned by `POST /v1/sandboxes/{id}/browser/cdp-token`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssuedCdpToken {
    pub token: String,
    pub ws_url: String,
    pub connect_over_cdp_url: String,
    pub expires_at: String,
    pub ca_public_key: String,
    pub signature: String,
    pub org_id: String,
    pub sandbox_id: String,
    pub node_id: String,
}

/// Ed25519 Certificate Authority used to mint and verify ephemeral `sbcdp_v1` CDP tokens.
#[derive(Clone)]
pub struct CdpTokenAuthority {
    keypair: Arc<Ed25519KeyPair>,
    public_key_bytes: [u8; 32],
    ca_public_key: String,
}

impl fmt::Debug for CdpTokenAuthority {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CdpTokenAuthority")
            .field("ca_public_key", &self.ca_public_key)
            .finish_non_exhaustive()
    }
}

impl CdpTokenAuthority {
    /// Generates a fresh random Ed25519 CDP CA keypair from the OS CSPRNG.
    ///
    /// # Errors
    /// Returns [`CdpTokenError`] if entropy generation or key construction fails.
    pub fn generate() -> Result<Self, CdpTokenError> {
        let seed =
            random_bytes::<32>().map_err(|err| CdpTokenError::EntropyFailed(err.to_string()))?;
        Self::from_seed(seed)
    }

    /// Deterministically derives an Ed25519 CDP CA keypair from `master_key` using
    /// distinct domain separation `"smortbox-cloud-cdp-ca-v1"`.
    ///
    /// # Errors
    /// Returns [`CdpTokenError::InvalidKey`] if key construction fails.
    pub fn from_master_key(master_key: &MasterKey) -> Result<Self, CdpTokenError> {
        let seed = master_key.derive_subkey(CDP_CA_SEED_DOMAIN);
        Self::from_seed(seed)
    }

    /// Constructs a [`CdpTokenAuthority`] from a raw 32-byte Ed25519 seed.
    ///
    /// # Errors
    /// Returns [`CdpTokenError::InvalidKey`] if `aws-lc-rs` rejects the seed or public key length.
    pub fn from_seed(seed: [u8; 32]) -> Result<Self, CdpTokenError> {
        let keypair = Ed25519KeyPair::from_seed_unchecked(&seed)
            .map_err(|err| CdpTokenError::InvalidKey(err.to_string()))?;
        let public_key_bytes: [u8; 32] = keypair
            .public_key()
            .as_ref()
            .try_into()
            .map_err(|_| CdpTokenError::InvalidKey("unexpected Ed25519 public key length".into()))?;
        let ca_public_key = format!("{CDP_PUBKEY_PREFIX}{}", URL_SAFE_NO_PAD.encode(public_key_bytes));
        Ok(Self {
            keypair: Arc::new(keypair),
            public_key_bytes,
            ca_public_key,
        })
    }

    /// Returns the encoded CDP CA public key (`ed25519:<base64url>`).
    #[must_use]
    pub fn ca_public_key(&self) -> &str {
        &self.ca_public_key
    }

    /// Returns the raw 32-byte Ed25519 public key.
    #[must_use]
    pub const fn public_key_bytes(&self) -> &[u8; 32] {
        &self.public_key_bytes
    }

    /// Issues a short-lived Ed25519-signed `sbcdp_v1` token bound to `(org_id, sandbox_id, node_id)`.
    ///
    /// # Errors
    /// Returns [`CdpTokenError`] if `ttl_seconds` is invalid or OS RNG fails.
    pub fn issue_token(&self, input: &IssueCdpTokenInput<'_>) -> Result<IssuedCdpToken, CdpTokenError> {
        self.issue_token_at(input, now_unix())
    }

    /// Deterministic-clock variant of [`CdpTokenAuthority::issue_token`] (useful for testing expiry).
    ///
    /// # Errors
    /// Returns [`CdpTokenError`] if `ttl_seconds` is invalid or OS RNG fails.
    pub fn issue_token_at(
        &self,
        input: &IssueCdpTokenInput<'_>,
        issued_at: i64,
    ) -> Result<IssuedCdpToken, CdpTokenError> {
        let ttl_secs = input.ttl_seconds.unwrap_or(DEFAULT_CDP_TOKEN_TTL_SECS);
        if ttl_secs == 0 || ttl_secs > MAX_CDP_TOKEN_TTL_SECS {
            return Err(CdpTokenError::InvalidTtl(format!(
                "ttl_seconds must be between 1 and {MAX_CDP_TOKEN_TTL_SECS}"
            )));
        }

        let jti = generate_id("cdp").map_err(|err| CdpTokenError::EntropyFailed(err.to_string()))?;
        let ttl_i64 = i64::try_from(ttl_secs).unwrap_or(3_600);
        let expires_at = issued_at.saturating_add(ttl_i64);

        let claims = CdpTokenClaims {
            jti,
            org_id: input.org_id.to_owned(),
            sandbox_id: input.sandbox_id.to_owned(),
            node_id: input.node_id.to_owned(),
            node_url: input.node_url.to_owned(),
            issued_at,
            expires_at,
        };

        let payload_bytes = serde_json::to_vec(&claims)
            .map_err(|err| CdpTokenError::MalformedToken(err.to_string()))?;
        let payload_b64 = URL_SAFE_NO_PAD.encode(payload_bytes);
        let signing_input = format!("{CDP_SIGNING_DOMAIN}.{payload_b64}");
        let sig = self.keypair.sign(signing_input.as_bytes());
        let signature = URL_SAFE_NO_PAD.encode(sig.as_ref());
        let token = format!("{CDP_TOKEN_PREFIX}.{payload_b64}.{signature}");

        let (ws_url, connect_over_cdp_url) =
            build_cdp_urls(input.node_url, input.sandbox_id, &token);

        Ok(IssuedCdpToken {
            token,
            ws_url,
            connect_over_cdp_url,
            expires_at: format_rfc3339(expires_at),
            ca_public_key: self.ca_public_key.clone(),
            signature,
            org_id: input.org_id.to_owned(),
            sandbox_id: input.sandbox_id.to_owned(),
            node_id: input.node_id.to_owned(),
        })
    }

    /// Cryptographically verifies a `sbcdp_v1` token's Ed25519 signature and expiry against current time.
    ///
    /// # Errors
    /// Returns [`CdpTokenError`] if the token is malformed, the signature fails, or it has expired.
    pub fn verify_token(&self, token: &str) -> Result<CdpTokenClaims, CdpTokenError> {
        self.verify_token_at(token, now_unix())
    }

    /// Cryptographically verifies a `sbcdp_v1` token's Ed25519 signature and expiry against `now`.
    ///
    /// # Errors
    /// Returns [`CdpTokenError`] if the token is malformed, the signature fails, or `now >= expires_at`.
    pub fn verify_token_at(&self, token: &str, now: i64) -> Result<CdpTokenClaims, CdpTokenError> {
        verify_cdp_token_with_raw_key(&self.public_key_bytes, token, now)
    }
}

/// Verifies a signed `sbcdp_v1` token offline using an `ed25519:<base64url>` CA public key string.
///
/// # Errors
/// Returns [`CdpTokenError`] if the public key or token is malformed, signature fails, or token expired.
pub fn verify_cdp_token_with_public_key(
    ca_public_key: &str,
    token: &str,
    now: i64,
) -> Result<CdpTokenClaims, CdpTokenError> {
    let raw_key = parse_cdp_public_key(ca_public_key)?;
    verify_cdp_token_with_raw_key(&raw_key, token, now)
}

fn parse_cdp_public_key(encoded: &str) -> Result<[u8; 32], CdpTokenError> {
    let trimmed = encoded.trim();
    let b64 = trimmed.strip_prefix(CDP_PUBKEY_PREFIX).ok_or_else(|| {
        CdpTokenError::InvalidKey(format!(
            "expected CDP public key prefixed with '{CDP_PUBKEY_PREFIX}'"
        ))
    })?;
    let decoded = URL_SAFE_NO_PAD
        .decode(b64)
        .map_err(|_| CdpTokenError::InvalidKey("invalid base64url CDP public key".into()))?;
    decoded
        .try_into()
        .map_err(|_| CdpTokenError::InvalidKey("unexpected Ed25519 public key length".into()))
}

fn verify_cdp_token_with_raw_key(
    public_key: &[u8; 32],
    token: &str,
    now: i64,
) -> Result<CdpTokenClaims, CdpTokenError> {
    let trimmed = token.trim();
    let mut parts = trimmed.split('.');
    let prefix = parts
        .next()
        .ok_or_else(|| CdpTokenError::MalformedToken("missing token prefix".into()))?;
    let payload_b64 = parts
        .next()
        .ok_or_else(|| CdpTokenError::MalformedToken("missing token payload".into()))?;
    let sig_b64 = parts
        .next()
        .ok_or_else(|| CdpTokenError::MalformedToken("missing token signature".into()))?;
    if parts.next().is_some() || prefix != CDP_TOKEN_PREFIX {
        return Err(CdpTokenError::MalformedToken(
            "expected token format 'sbcdp_v1.<payload>.<signature>'".into(),
        ));
    }

    let sig_bytes = URL_SAFE_NO_PAD
        .decode(sig_b64)
        .map_err(|_| CdpTokenError::MalformedToken("invalid base64url signature".into()))?;
    let signing_input = format!("{CDP_SIGNING_DOMAIN}.{payload_b64}");

    let verifier = UnparsedPublicKey::new(&signature::ED25519, public_key);
    verifier
        .verify(signing_input.as_bytes(), &sig_bytes)
        .map_err(|_| CdpTokenError::InvalidSignature)?;

    let payload_bytes = URL_SAFE_NO_PAD
        .decode(payload_b64)
        .map_err(|_| CdpTokenError::MalformedToken("invalid base64url payload".into()))?;
    let claims: CdpTokenClaims = serde_json::from_slice(&payload_bytes)
        .map_err(|err| CdpTokenError::MalformedToken(format!("invalid claims JSON: {err}")))?;

    if now >= claims.expires_at {
        return Err(CdpTokenError::Expired {
            expires_at: claims.expires_at,
        });
    }

    Ok(claims)
}

fn build_cdp_urls(node_url: &str, sandbox_id: &str, token: &str) -> (String, String) {
    let base = node_url.trim().trim_end_matches('/');
    let (ws_base, http_base) = if let Some(rest) = base.strip_prefix("https://") {
        (format!("wss://{rest}"), base.to_owned())
    } else if let Some(rest) = base.strip_prefix("http://") {
        (format!("ws://{rest}"), base.to_owned())
    } else {
        (format!("wss://{base}"), format!("https://{base}"))
    };
    let ws_url = format!("{ws_base}/v1/sandboxes/{sandbox_id}/browser/cdp?token={token}");
    let connect_over_cdp_url =
        format!("{http_base}/v1/sandboxes/{sandbox_id}/browser/cdp?token={token}");
    (ws_url, connect_over_cdp_url)
}
