//! Axum HTTP REST API and hosted Streamable HTTP MCP server for `smortbox-cloud`.

use std::collections::BTreeMap;
use std::convert::Infallible;
use std::fmt::Write as _;
use std::pin::Pin;
use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use axum::body::{Body as AxumBody, Bytes};
use axum::extract::rejection::{BytesRejection, PathRejection, QueryRejection};
use axum::extract::{DefaultBodyLimit, Path, Query, Request, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode, Uri, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post};
use axum::{Json, Router};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tokio::sync::{broadcast, mpsc};

use crate::billing::{
    Plan, QuotaViolation, UsageMeterInput, browser_job_cost_microdollars, usd_to_microdollars,
};
use crate::browser::{
    BrowserPoolConfig, BrowserValidationError, CdpTokenAuthority, CdpTokenError,
    IssueCdpTokenInput, IssuedCdpToken, is_allowed_browser_op, peek_sandbox_id,
    validate_and_prepare_browser_job,
};
use crate::crypto::{
    STRIPE_SIGNATURE_TOLERANCE_SECS, constant_time_eq, format_rfc3339, generate_id, now_unix,
    verify_stripe_signature,
};
use crate::proxy::{
    NodeProxy, ProxyError, ProxyMethod, ProxyRequest, ProxyResponse, build_node_create_payload,
};
use crate::ratelimit::{RateLimitDecision, RateLimiter};
use crate::scheduler::{DEFAULT_NODE_STALE_SECS, FleetNode, NodeStatus};
use crate::ssh::{IssueSshTokenInput, SshCa, SshError};
use crate::store::{
    ApiKeyInfo, AuthenticatedKey, CreateTemplateInput, HeartbeatNodeInput, IndexSandboxInput,
    MemberRole, Org, RegisterNodeInput, ResolvedOrgSecret, SandboxRoute, SandboxTemplate,
    ScheduleSandboxInput, Store, StoreError, UpdateNodeInput, UpdateTemplateInput,
    UsageExportEntry, scopes_allow, scopes_are_subset,
};
use crate::web;
use crate::webhooks::WebhookDispatcher;
use crate::ws_proxy::{
    self, WsProxyConfig, WsProxyError, extract_query_token, path_with_sanitized_query,
    rewrite_cdp_debugger_urls,
};

const MAX_JSON_BYTES: usize = 256 * 1024;
const MAX_BROWSER_REQUEST_BYTES: usize = 4 * 1024 * 1024;
const MAX_ARCHIVE_BYTES: usize = 32 * 1024 * 1024;
const MAX_FILE_CONTENT_BYTES: usize = 64 * 1024 * 1024;
const DOCS_BASE_URL: &str = "https://docs.smortbox.dev/errors";
const DEFAULT_CLAIM_TTL_SECS: i64 = 900;
const EVENTS_BROADCAST_CAPACITY: usize = 256;
const SSE_KEEPALIVE_SECS: u64 = 15;
const MCP_SUPPORTED_VERSIONS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];

/// Org-scoped real-time control-plane event streamed over `GET /v1/events` (SSE).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CloudEvent {
    pub org_id: String,
    pub event: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resource_id: Option<String>,
    pub timestamp: String,
    pub data: Value,
}

/// Shared application state for the control plane HTTP router.
#[derive(Clone)]
pub struct CloudState {
    pub store: Store,
    node_token: Option<Arc<str>>,
    stripe_webhook_secret: Option<Arc<str>>,
    pub heartbeat_ttl_secs: i64,
    pub agent_claim_ttl_secs: i64,
    pub credits_enabled: bool,
    pub proxy: NodeProxy,
    pub webhooks: WebhookDispatcher,
    pub events_tx: broadcast::Sender<CloudEvent>,
    ssh_ca: Option<SshCa>,
    pub blood_browser: Option<BrowserPoolConfig>,
    cdp_ca: Option<CdpTokenAuthority>,
    pub rate_limiter: RateLimiter,
    pub total_requests: Arc<AtomicU64>,
    pub total_browser_jobs: Arc<AtomicU64>,
    pub total_rate_limited: Arc<AtomicU64>,
    started_at: Instant,
}

impl CloudState {
    /// Creates a new [`CloudState`] backed by `store`.
    #[must_use]
    pub fn new(store: Store) -> Self {
        let ssh_ca = SshCa::from_master_key(store.master_key()).ok();
        let cdp_ca = CdpTokenAuthority::from_master_key(store.master_key()).ok();
        let (events_tx, _) = broadcast::channel(EVENTS_BROADCAST_CAPACITY);
        Self {
            store,
            node_token: None,
            stripe_webhook_secret: None,
            heartbeat_ttl_secs: DEFAULT_NODE_STALE_SECS,
            agent_claim_ttl_secs: DEFAULT_CLAIM_TTL_SECS,
            credits_enabled: true,
            proxy: NodeProxy::new(),
            webhooks: WebhookDispatcher::new(),
            events_tx,
            ssh_ca,
            blood_browser: None,
            cdp_ca,
            rate_limiter: RateLimiter::new(None),
            total_requests: Arc::new(AtomicU64::new(0)),
            total_browser_jobs: Arc::new(AtomicU64::new(0)),
            total_rate_limited: Arc::new(AtomicU64::new(0)),
            started_at: Instant::now(),
        }
    }

    /// Overrides the per-organization rate limit in requests per minute (`None` restores plan defaults).
    #[must_use]
    pub fn with_rate_limit_rpm(mut self, rpm: Option<u32>) -> Self {
        self.rate_limiter = RateLimiter::new(rpm);
        self
    }

    /// Returns elapsed uptime in whole seconds since this [`CloudState`] was created.
    #[must_use]
    pub fn uptime_seconds(&self) -> u64 {
        self.started_at.elapsed().as_secs()
    }

    /// Configures a shared serverless `blood-browser` pool URL and optional bearer token.
    #[must_use]
    pub fn with_blood_browser(mut self, url: impl Into<String>, token: Option<String>) -> Self {
        let url = url.into();
        if !url.trim().is_empty() {
            self.blood_browser = Some(BrowserPoolConfig::new(url, token));
        }
        self
    }

    /// Configures the shared serverless `blood-browser` pool with an explicit [`BrowserPoolConfig`].
    #[must_use]
    pub fn with_blood_browser_config(mut self, config: BrowserPoolConfig) -> Self {
        if !config.url.trim().is_empty() {
            self.blood_browser = Some(config);
        }
        self
    }

    /// Overrides the Ed25519 CDP token authority used to sign/verify ephemeral `sbcdp_v1` tokens.
    #[must_use]
    pub fn with_cdp_ca(mut self, ca: CdpTokenAuthority) -> Self {
        self.cdp_ca = Some(ca);
        self
    }

    /// Configures an internal shared secret token accepted from `smortbox-node` hosts
    /// and used as the fallback bearer token when proxying to fleet nodes.
    #[must_use]
    pub fn with_node_token(mut self, token: impl Into<String>) -> Self {
        let token = token.into();
        if !token.is_empty() {
            self.node_token = Some(Arc::from(token));
        }
        self
    }

    /// Configures the Stripe webhook signing secret (`whsec_...`) used to verify
    /// `POST /v1/billing/webhook/stripe` requests.
    #[must_use]
    pub fn with_stripe_webhook_secret(mut self, secret: impl Into<String>) -> Self {
        let secret = secret.into();
        if !secret.is_empty() {
            self.stripe_webhook_secret = Some(Arc::from(secret));
        }
        self
    }

    /// Overrides the node heartbeat liveness TTL (seconds; `0` disables expiry).
    #[must_use]
    pub const fn with_heartbeat_ttl_secs(mut self, secs: i64) -> Self {
        self.heartbeat_ttl_secs = if secs < 0 { 0 } else { secs };
        self
    }

    /// Configures the stale-heartbeat failover threshold in seconds (`0` disables expiry).
    #[must_use]
    pub const fn with_node_stale_secs(mut self, secs: i64) -> Self {
        self.heartbeat_ttl_secs = if secs < 0 { 0 } else { secs };
        self
    }

    /// Returns the configured stale-heartbeat threshold in seconds (`0` means disabled).
    #[must_use]
    pub const fn node_stale_secs(&self) -> i64 {
        self.heartbeat_ttl_secs
    }

    /// Overrides the agent claim code TTL (seconds).
    #[must_use]
    pub const fn with_agent_claim_ttl_secs(mut self, secs: i64) -> Self {
        self.agent_claim_ttl_secs = secs;
        self
    }

    /// Enables or disables positive credit balance enforcement on sandbox creation/fork.
    #[must_use]
    pub const fn with_credits_enabled(mut self, enabled: bool) -> Self {
        self.credits_enabled = enabled;
        self
    }

    /// Overrides the Ed25519 SSH host CA keypair used to sign/verify ephemeral SSH tokens.
    #[must_use]
    pub fn with_ssh_ca(mut self, ca: SshCa) -> Self {
        self.ssh_ca = Some(ca);
        self
    }

    fn matches_node_token(&self, candidate: &str) -> bool {
        self.node_token
            .as_deref()
            .is_some_and(|expected| constant_time_eq(expected.as_bytes(), candidate.as_bytes()))
    }

    fn resolve_node_bearer(&self, per_node: Option<String>) -> Option<String> {
        per_node.or_else(|| self.node_token.as_deref().map(str::to_owned))
    }

    fn ssh_ca(&self) -> Result<&SshCa, ApiError> {
        self.ssh_ca.as_ref().ok_or_else(|| {
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "ssh_ca_unavailable",
                "SSH certificate authority is not initialized",
                true,
            )
        })
    }

    fn cdp_ca(&self) -> Result<&CdpTokenAuthority, ApiError> {
        self.cdp_ca.as_ref().ok_or_else(|| {
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "cdp_ca_unavailable",
                "CDP token certificate authority is not initialized",
                true,
            )
        })
    }

    fn audit(
        &self,
        org_id: &str,
        actor: &str,
        action: &str,
        target_id: Option<&str>,
        metadata: &Value,
    ) {
        if let Err(err) = self
            .store
            .record_audit_log(org_id, actor, action, target_id, metadata)
        {
            eprintln!("smortbox-cloud audit log write failed ({action}): {err}");
        }
    }

    fn emit_webhook(&self, org_id: &str, event: &str, data: &Value) {
        self.webhooks.dispatch(&self.store, org_id, event, data);
    }

    /// Broadcasts an org-scoped [`CloudEvent`] to active `GET /v1/events` SSE subscribers.
    pub fn emit_event(
        &self,
        org_id: &str,
        event: &str,
        resource_id: Option<&str>,
        data: Value,
    ) {
        let _ = self.events_tx.send(CloudEvent {
            org_id: org_id.to_owned(),
            event: event.to_owned(),
            resource_id: resource_id.map(str::to_owned),
            timestamp: format_rfc3339(now_unix()),
            data,
        });
    }
}

/// Builds the full `smortbox-cloud` Axum router.
pub fn router(state: CloudState) -> Router {
    let app = Router::new()
        // Interactive Web Console, API Explorer & Agent Claim UI (unauthenticated)
        .route("/", get(web::console_page))
        .route("/app", get(web::console_page))
        .route("/docs", get(web::docs_page))
        .route("/claim", get(web::claim_page))
        .route("/claim/{code}", get(web::claim_page_with_path))
        // Discovery, health & Prometheus observability
        .route("/healthz", get(healthz))
        .route("/metrics", get(prometheus_metrics))
        .route("/llms.txt", get(llms_txt))
        .route("/v1/openapi.json", get(openapi_json))
        // Auth & Organizations
        .route("/v1/auth/signup", post(signup))
        .route("/v1/orgs", get(list_orgs).post(create_org))
        .route(
            "/v1/orgs/{org}/members",
            get(list_org_members).post(upsert_org_member),
        )
        .route("/v1/orgs/{org}/audit-logs", get(list_audit_logs))
        // Scoped API Keys
        .route("/v1/keys", get(list_keys).post(create_key))
        .route("/v1/keys/{id}", delete(revoke_key))
        .route("/v1/keys/{id}/rotate", post(rotate_key))
        // Agent Self-Signup Claim Flow
        .route("/v1/agent-auth/register", post(agent_register))
        .route("/v1/agent-auth/claim", post(agent_claim))
        .route("/v1/agent-auth/poll", get(agent_poll))
        // Organization Secrets
        .route(
            "/v1/orgs/{org}/secrets",
            get(list_secrets)
                .post(create_secret)
                .delete(delete_secret_by_query),
        )
        .route(
            "/v1/orgs/{org}/secrets/{id_or_name}",
            delete(delete_secret_by_path),
        )
        .route("/v1/orgs/{org}/secrets/resolve", post(resolve_secrets))
        // Per-Org Reusable Sandbox Templates
        .route("/v1/templates", get(list_templates).post(create_template))
        .route(
            "/v1/templates/{id}",
            get(get_template)
                .patch(update_template)
                .delete(delete_template),
        )
        // Live Org-Scoped Cloud SSE Event Stream
        .route("/v1/events", get(stream_events))
        // Fleet Nodes & Placement
        .route("/v1/nodes/register", post(register_node))
        .route("/v1/nodes/{id}/heartbeat", post(heartbeat_node))
        .route("/v1/nodes/{id}", patch(patch_node))
        .route("/v1/nodes", get(list_nodes))
        .route("/v1/schedule", post(schedule_sandbox))
        // Ephemeral Ed25519 SSH / Connect Tokens
        .route("/v1/sandboxes/{id}/ssh-token", post(issue_ssh_token))
        .route("/v1/ssh-token/verify", post(verify_ssh_token))
        // Blood Browser Control Plane (Serverless + Hybrid + CDP Verification)
        .route("/v1/browser/health", get(browser_health))
        .route("/v1/browser/cdp-token/verify", post(verify_cdp_token))
        .route("/v1/cdp-token/verify", post(verify_cdp_token))
        .route(
            "/v1/browser/{op}",
            post(serverless_browser_op).layer(DefaultBodyLimit::max(MAX_BROWSER_REQUEST_BYTES)),
        )
        // Usage & Billing
        .route("/v1/usage", get(get_usage))
        .route("/v1/usage/export", get(export_usage))
        .route("/v1/billing/credits", post(add_credits))
        .route("/v1/billing/meter", post(record_meter))
        .route("/v1/billing/webhook/stripe", post(stripe_webhook))
        // Webhooks & Delivery Receipts
        .route(
            "/v1/orgs/{org}/webhooks",
            get(list_webhooks)
                .post(create_webhook)
                .delete(delete_webhook_by_query),
        )
        .route(
            "/v1/orgs/{org}/webhooks/{id}",
            delete(delete_webhook_by_path),
        )
        .route(
            "/v1/orgs/{org}/webhooks/{id}/deliveries",
            get(list_webhook_deliveries),
        )
        // Hosted Streamable HTTP MCP
        .route("/mcp", post(mcp_handler));

    mount_sandbox_gateway_routes(app)
        .method_not_allowed_fallback(|| async {
            ApiError::new(
                StatusCode::METHOD_NOT_ALLOWED,
                "method_not_allowed",
                "this route does not support that HTTP method",
                false,
            )
        })
        .fallback(|| async {
            ApiError::new(
                StatusCode::NOT_FOUND,
                "not_found",
                "route not found",
                false,
            )
        })
        .layer(DefaultBodyLimit::max(MAX_JSON_BYTES))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            rate_limit_and_metrics_middleware,
        ))
        .with_state(state)
}

fn mount_sandbox_gateway_routes(router: Router<CloudState>) -> Router<CloudState> {
    let sandbox_files = get(get_sandbox_files)
        .put(put_sandbox_files)
        .delete(delete_sandbox_files)
        .layer(DefaultBodyLimit::max(MAX_FILE_CONTENT_BYTES));
    let sandbox_file_content = get(get_sandbox_file_content)
        .put(put_sandbox_file_content)
        .layer(DefaultBodyLimit::max(MAX_FILE_CONTENT_BYTES));
    let sandbox_archive = get(get_sandbox_archive)
        .post(post_sandbox_archive)
        .layer(DefaultBodyLimit::max(MAX_ARCHIVE_BYTES));

    let router = router
        // Fleet-Wide Snapshots
        .route("/v1/snapshots", get(list_snapshots))
        .route("/v1/snapshots/import", post(import_snapshot))
        .route("/v1/snapshots/{id}", delete(delete_snapshot))
        // Live Multi-Node Sandbox Gateway Proxy
        .route("/v1/sandboxes", get(list_sandboxes).post(create_sandbox))
        .route("/v1/sandboxes/{id}", get(get_sandbox).delete(delete_sandbox))
        .route("/v1/sandboxes/{id}/exec", post(exec_sandbox))
        .route("/v1/sandboxes/{id}/pause", post(pause_sandbox))
        .route("/v1/sandboxes/{id}/resume", post(resume_sandbox))
        .route("/v1/sandboxes/{id}/fork", post(fork_sandbox))
        .route("/v1/sandboxes/{id}/snapshot", post(snapshot_sandbox))
        .route("/v1/sandboxes/{id}/resize", post(resize_sandbox))
        .route("/v1/sandboxes/{id}/restore", post(restore_sandbox))
        .route("/v1/sandboxes/{id}/extend", post(extend_sandbox))
        .route("/v1/sandboxes/{id}/auto-suspend", post(auto_suspend_sandbox))
        .route("/v1/sandboxes/{id}/archive", sandbox_archive)
        .route("/v1/sandboxes/{id}/stats", get(get_sandbox_stats))
        .route("/v1/sandboxes/{id}/files", sandbox_files)
        .route("/v1/sandboxes/{id}/files/content", sandbox_file_content)
        .route("/v1/sandboxes/{id}/files/list", get(list_sandbox_files))
        .route(
            "/v1/sandboxes/{id}/processes",
            get(list_sandbox_processes).post(start_sandbox_process),
        )
        .route("/v1/sandboxes/{id}/processes/{pid}", get(get_sandbox_process))
        .route(
            "/v1/sandboxes/{id}/processes/{pid}/stop",
            post(stop_sandbox_process),
        )
        .route(
            "/v1/sandboxes/{id}/programs",
            get(list_sandbox_programs).post(start_sandbox_program),
        )
        .route(
            "/v1/sandboxes/{id}/programs/{pid}",
            get(get_sandbox_program).delete(delete_sandbox_program),
        )
        .route(
            "/v1/sandboxes/{id}/programs/{pid}/output",
            get(get_sandbox_program_output),
        )
        .route(
            "/v1/sandboxes/{id}/ports",
            get(list_sandbox_ports).post(share_sandbox_port),
        )
        .route(
            "/v1/sandboxes/{id}/ports/{port}",
            delete(unshare_sandbox_port),
        )
        .route(
            "/v1/sandboxes/{id}/desktop/{*rest}",
            get(proxy_desktop_get)
                .post(proxy_desktop_post)
                .delete(proxy_desktop_delete),
        )
        // Live WebSocket Interactive Terminal Gateway
        .route("/v1/sandboxes/{id}/terminal", get(sandbox_terminal_ws));
    mount_sandbox_browser_routes(router)
}

fn mount_sandbox_browser_routes(router: Router<CloudState>) -> Router<CloudState> {
    router
        // Per-Sandbox Isolated Blood Browser & Live CDP WebSocket Gateway Routes
        .route(
            "/v1/sandboxes/{id}/browser/start",
            post(start_sandbox_browser),
        )
        .route(
            "/v1/sandboxes/{id}/browser/stop",
            post(stop_sandbox_browser),
        )
        .route(
            "/v1/sandboxes/{id}/browser/status",
            get(sandbox_browser_status),
        )
        .route(
            "/v1/sandboxes/{id}/browser/cdp",
            get(sandbox_browser_cdp_ws),
        )
        .route(
            "/v1/sandboxes/{id}/browser/cdp/json/version",
            get(sandbox_browser_cdp_json_version),
        )
        .route(
            "/v1/sandboxes/{id}/browser/cdp/json/list",
            get(sandbox_browser_cdp_json_list),
        )
        .route(
            "/v1/sandboxes/{id}/browser/cdp-token",
            post(issue_cdp_token),
        )
        .route(
            "/v1/sandboxes/{id}/cdp-token",
            post(issue_cdp_token),
        )
        .route(
            "/v1/sandboxes/{id}/browser/{op}",
            post(sandbox_browser_op).layer(DefaultBodyLimit::max(MAX_BROWSER_REQUEST_BYTES)),
        )
}

type Body = Result<Bytes, BytesRejection>;
type PathStr = Result<Path<String>, PathRejection>;
type PathPair = Result<Path<(String, String)>, PathRejection>;

#[derive(Serialize)]
struct ErrorEnvelope {
    error: ErrorDetail,
}

#[derive(Serialize)]
struct ErrorDetail {
    code: &'static str,
    message: String,
    retryable: bool,
    docs_url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    details: Option<Value>,
}

/// Structured HTTP error returned across all control plane routes.
struct ApiError {
    status: StatusCode,
    code: &'static str,
    message: String,
    retryable: bool,
    details: Option<Value>,
}

impl ApiError {
    fn new(
        status: StatusCode,
        code: &'static str,
        message: impl Into<String>,
        retryable: bool,
    ) -> Self {
        Self {
            status,
            code,
            message: message.into(),
            retryable,
            details: None,
        }
    }

    fn with_details(mut self, details: Value) -> Self {
        self.details = Some(details);
        self
    }

    fn unauthorized(code: &'static str, message: impl Into<String>) -> Self {
        Self::new(StatusCode::UNAUTHORIZED, code, message, false)
    }

    fn missing_scope(required: &str) -> Self {
        Self::new(
            StatusCode::FORBIDDEN,
            "missing_scope",
            format!("API key is missing required scope '{required}'"),
            false,
        )
        .with_details(json!({ "required_scope": required }))
    }

    fn workspace_forbidden(requested_org: &str) -> Self {
        Self::new(
            StatusCode::FORBIDDEN,
            "workspace_forbidden",
            format!("API key is not authorized to access organization '{requested_org}'"),
            false,
        )
    }

    fn invalid(code: &'static str, message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, code, message, false)
    }
}

impl From<StoreError> for ApiError {
    fn from(err: StoreError) -> Self {
        match err {
            StoreError::Invalid { code, message } => Self::invalid(code, message),
            StoreError::Unauthorized { code, message } => Self::unauthorized(code, message),
            StoreError::Forbidden { code, message } => {
                Self::new(StatusCode::FORBIDDEN, code, message, false)
            }
            StoreError::NotFound(message) => {
                Self::new(StatusCode::NOT_FOUND, "not_found", message, false)
            }
            StoreError::Conflict { code, message } => {
                Self::new(StatusCode::CONFLICT, code, message, false)
            }
            StoreError::Quota(violation) => match &violation {
                QuotaViolation::InsufficientCredits {
                    balance_microdollars,
                } => Self::new(
                    StatusCode::PAYMENT_REQUIRED,
                    "insufficient_credits",
                    violation.to_string(),
                    false,
                )
                .with_details(json!({ "balance_microdollars": balance_microdollars })),
                QuotaViolation::GpuNotAllowed { plan } => Self::new(
                    StatusCode::FORBIDDEN,
                    "plan_feature_unavailable",
                    violation.to_string(),
                    false,
                )
                .with_details(json!({ "plan": plan.as_str() })),
                QuotaViolation::LimitExceeded {
                    resource,
                    requested,
                    limit,
                    plan,
                } => Self::new(
                    StatusCode::CONFLICT,
                    "quota_exceeded",
                    violation.to_string(),
                    false,
                )
                .with_details(json!({
                    "resource": resource,
                    "requested": requested,
                    "limit": limit,
                    "plan": plan.as_str(),
                })),
            },
            StoreError::NoCapacity(err) => Self::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "no_capacity",
                err.to_string(),
                true,
            )
            .with_details(json!({ "checked_nodes": err.checked_nodes })),
            StoreError::Crypto(err) => {
                eprintln!("smortbox-cloud crypto error: {err}");
                Self::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "internal_error",
                    "an internal cryptographic error occurred",
                    true,
                )
            }
            StoreError::Sqlite(err) => {
                eprintln!("smortbox-cloud sqlite error: {err}");
                Self::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "internal_error",
                    "an internal storage error occurred",
                    true,
                )
            }
        }
    }
}

impl From<BytesRejection> for ApiError {
    fn from(rejection: BytesRejection) -> Self {
        Self::new(
            rejection.status(),
            "invalid_body",
            "request body could not be read",
            false,
        )
    }
}

impl From<PathRejection> for ApiError {
    fn from(_: PathRejection) -> Self {
        Self::invalid("invalid_path", "invalid path parameter")
    }
}

impl From<QueryRejection> for ApiError {
    fn from(rejection: QueryRejection) -> Self {
        Self::invalid("invalid_query", rejection.body_text())
    }
}

impl From<ProxyError> for ApiError {
    fn from(err: ProxyError) -> Self {
        Self::new(
            StatusCode::BAD_GATEWAY,
            "node_proxy_error",
            err.to_string(),
            true,
        )
    }
}

impl From<BrowserValidationError> for ApiError {
    fn from(err: BrowserValidationError) -> Self {
        Self::invalid(err.code(), err.to_string())
    }
}

impl From<WsProxyError> for ApiError {
    fn from(err: WsProxyError) -> Self {
        Self::new(err.status_code(), err.code(), err.to_string(), err.retryable())
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let body = ErrorEnvelope {
            error: ErrorDetail {
                code: self.code,
                message: self.message,
                retryable: self.retryable,
                docs_url: format!("{DOCS_BASE_URL}/{}", self.code),
                details: self.details,
            },
        };
        let response = (self.status, Json(body)).into_response();
        if self.status == StatusCode::UNAUTHORIZED {
            ([(header::WWW_AUTHENTICATE, "Bearer")], response).into_response()
        } else if self.status == StatusCode::UPGRADE_REQUIRED {
            (
                [
                    (header::UPGRADE, "websocket"),
                    (header::CONNECTION, "Upgrade"),
                ],
                response,
            )
                .into_response()
        } else {
            response
        }
    }
}

async fn rate_limit_and_metrics_middleware(
    State(state): State<CloudState>,
    req: Request,
    next: Next,
) -> Response {
    state.total_requests.fetch_add(1, Ordering::Relaxed);

    let decision = evaluate_request_rate_limit(&state, req.headers(), req.uri());
    if let Some(dec) = decision {
        if !dec.allowed {
            state.total_rate_limited.fetch_add(1, Ordering::Relaxed);
            let mut resp = ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                "rate_limit_exceeded",
                format!(
                    "organization rate limit of {} requests/minute exceeded; retry after {}s",
                    dec.limit, dec.retry_after_secs
                ),
                true,
            )
            .with_details(json!({
                "limit_rpm": dec.limit,
                "retry_after_secs": dec.retry_after_secs,
                "reset_unix": dec.reset_unix,
            }))
            .into_response();
            apply_rate_limit_headers(&mut resp, dec);
            if let Ok(val) = HeaderValue::from_str(&dec.retry_after_secs.to_string()) {
                resp.headers_mut().insert(header::RETRY_AFTER, val);
            }
            return resp;
        }
        let mut resp = next.run(req).await;
        apply_rate_limit_headers(&mut resp, dec);
        return resp;
    }

    next.run(req).await
}

fn evaluate_request_rate_limit(
    state: &CloudState,
    headers: &HeaderMap,
    uri: &Uri,
) -> Option<RateLimitDecision> {
    if extract_node_token(headers).is_some_and(|tok| state.matches_node_token(tok)) {
        return None;
    }

    let cdp_header = headers
        .get("x-cdp-token")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let query_tok = extract_query_token(uri);
    let candidate = cdp_header
        .or_else(|| extract_header_token(headers))
        .or(query_tok.as_deref())?;

    if candidate.starts_with("sbcdp_v1.") {
        let claims = state.cdp_ca.as_ref()?.verify_token(candidate).ok()?;
        let plan = state.store.get_org_plan(&claims.org_id).unwrap_or(Plan::Free);
        return Some(state.rate_limiter.check_org(&claims.org_id, plan));
    }

    let (org_id, plan) = state.store.lookup_org_plan_for_api_key(candidate)?;
    Some(state.rate_limiter.check_org(&org_id, plan))
}

fn apply_rate_limit_headers(response: &mut Response, decision: RateLimitDecision) {
    let headers = response.headers_mut();
    if let Ok(val) = HeaderValue::from_str(&decision.limit.to_string()) {
        headers.insert(HeaderName::from_static("x-ratelimit-limit"), val);
    }
    if let Ok(val) = HeaderValue::from_str(&decision.remaining.to_string()) {
        headers.insert(HeaderName::from_static("x-ratelimit-remaining"), val);
    }
    if let Ok(val) = HeaderValue::from_str(&decision.reset_unix.to_string()) {
        headers.insert(HeaderName::from_static("x-ratelimit-reset"), val);
    }
}

enum Caller {
    InternalNode,
    ApiKey(AuthenticatedKey),
}

fn extract_header_token(headers: &HeaderMap) -> Option<&str> {
    if let Some(raw) = headers.get("x-api-key").and_then(|v| v.to_str().ok()) {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return Some(trimmed);
        }
    }
    extract_bearer(headers)
}

fn extract_bearer(headers: &HeaderMap) -> Option<&str> {
    let value = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = value.split_once(' ')?;
    if scheme.eq_ignore_ascii_case("bearer") {
        let trimmed = token.trim();
        if !trimmed.is_empty() {
            return Some(trimmed);
        }
    }
    None
}

fn extract_node_token(headers: &HeaderMap) -> Option<&str> {
    if let Some(raw) = headers.get("x-node-token").and_then(|v| v.to_str().ok()) {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return Some(trimmed);
        }
    }
    extract_bearer(headers)
}

fn authenticate_key(state: &CloudState, headers: &HeaderMap) -> Result<AuthenticatedKey, ApiError> {
    let Some(token) = extract_header_token(headers) else {
        return Err(ApiError::unauthorized(
            "unauthorized",
            "provide an API key via 'X-API-Key' or 'Authorization: Bearer <sbk_...>'",
        ));
    };
    Ok(state.store.authenticate_api_key(token)?)
}

fn authenticate_node_or_key(
    state: &CloudState,
    headers: &HeaderMap,
    required_scope: &str,
) -> Result<Caller, ApiError> {
    authenticate_node_or_any_scope(state, headers, &[required_scope])
}

fn authenticate_node_or_any_scope(
    state: &CloudState,
    headers: &HeaderMap,
    allowed_scopes: &[&str],
) -> Result<Caller, ApiError> {
    if let Some(candidate) = extract_node_token(headers)
        && state.matches_node_token(candidate)
    {
        return Ok(Caller::InternalNode);
    }
    let key = authenticate_key(state, headers)?;
    require_any_scope(&key, allowed_scopes)?;
    Ok(Caller::ApiKey(key))
}

fn require_scope(auth: &AuthenticatedKey, required: &str) -> Result<(), ApiError> {
    if scopes_allow(&auth.scopes, required) {
        Ok(())
    } else {
        Err(ApiError::missing_scope(required))
    }
}

fn require_any_scope(auth: &AuthenticatedKey, allowed: &[&str]) -> Result<(), ApiError> {
    if allowed.iter().any(|req| scopes_allow(&auth.scopes, req)) {
        Ok(())
    } else {
        let primary = allowed.first().copied().unwrap_or("*");
        Err(ApiError::missing_scope(primary))
    }
}

fn resolve_and_verify_org(
    state: &CloudState,
    auth: &AuthenticatedKey,
    org_param: &str,
) -> Result<Org, ApiError> {
    let org = state.store.resolve_org(org_param)?;
    if org.id != auth.org_id {
        return Err(ApiError::workspace_forbidden(org_param));
    }
    Ok(org)
}

fn parse_json<T: DeserializeOwned>(body: &[u8]) -> Result<T, ApiError> {
    if body.trim_ascii_start().first() != Some(&b'{') {
        return Err(ApiError::invalid(
            "invalid_json",
            "request body must be a JSON object",
        ));
    }
    serde_json::from_slice(body).map_err(|err| ApiError::invalid("invalid_json", err.to_string()))
}

fn parse_optional_json<T: DeserializeOwned + Default>(body: &[u8]) -> Result<T, ApiError> {
    if body.trim_ascii().is_empty() {
        Ok(T::default())
    } else {
        parse_json(body)
    }
}

// ---------- Discovery & Health ----------

async fn healthz() -> Json<Value> {
    Json(json!({
        "status": "ok",
        "service": "smortbox-cloud",
        "version": env!("CARGO_PKG_VERSION"),
    }))
}

async fn prometheus_metrics(
    State(state): State<CloudState>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let _caller = authenticate_node_or_key(&state, &headers, "orgs:read")?;
    let snap = state.store.metrics_snapshot(state.heartbeat_ttl_secs)?;
    let total_requests = state.total_requests.load(Ordering::Relaxed);
    let total_browser_jobs = state.total_browser_jobs.load(Ordering::Relaxed);
    let total_rate_limited = state.total_rate_limited.load(Ordering::Relaxed);
    let uptime_seconds = state.uptime_seconds();

    let mut out = String::with_capacity(1024);
    let _ = writeln!(out, "# HELP smortbox_cloud_orgs_total Total registered organizations.");
    let _ = writeln!(out, "# TYPE smortbox_cloud_orgs_total gauge");
    let _ = writeln!(out, "smortbox_cloud_orgs_total {}", snap.orgs_total);

    let _ = writeln!(out, "# HELP smortbox_cloud_nodes_total Fleet compute nodes grouped by status.");
    let _ = writeln!(out, "# TYPE smortbox_cloud_nodes_total gauge");
    for (status, count) in &snap.nodes_by_status {
        let escaped = escape_prom_label(status);
        let _ = writeln!(out, "smortbox_cloud_nodes_total{{status=\"{escaped}\"}} {count}");
    }

    let _ = writeln!(
        out,
        "# HELP smortbox_cloud_sandboxes_total Indexed sandboxes grouped by lifecycle state."
    );
    let _ = writeln!(out, "# TYPE smortbox_cloud_sandboxes_total gauge");
    for (sbx_state, count) in &snap.sandboxes_by_state {
        let escaped = escape_prom_label(sbx_state);
        let _ = writeln!(
            out,
            "smortbox_cloud_sandboxes_total{{state=\"{escaped}\"}} {count}"
        );
    }

    let _ = writeln!(
        out,
        "# HELP smortbox_cloud_requests_total Total HTTP requests handled by smortbox-cloud."
    );
    let _ = writeln!(out, "# TYPE smortbox_cloud_requests_total counter");
    let _ = writeln!(out, "smortbox_cloud_requests_total {total_requests}");

    let _ = writeln!(
        out,
        "# HELP smortbox_cloud_browser_jobs_total Total Blood Browser jobs processed."
    );
    let _ = writeln!(out, "# TYPE smortbox_cloud_browser_jobs_total counter");
    let _ = writeln!(out, "smortbox_cloud_browser_jobs_total {total_browser_jobs}");

    let _ = writeln!(
        out,
        "# HELP smortbox_cloud_rate_limited_total Total requests rejected with HTTP 429 rate limiting."
    );
    let _ = writeln!(out, "# TYPE smortbox_cloud_rate_limited_total counter");
    let _ = writeln!(out, "smortbox_cloud_rate_limited_total {total_rate_limited}");

    let _ = writeln!(
        out,
        "# HELP smortbox_cloud_uptime_seconds Control plane process uptime in seconds."
    );
    let _ = writeln!(out, "# TYPE smortbox_cloud_uptime_seconds gauge");
    let _ = writeln!(out, "smortbox_cloud_uptime_seconds {uptime_seconds}");

    Ok((
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "text/plain; version=0.0.4; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        out,
    )
        .into_response())
}

fn escape_prom_label(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            other => out.push(other),
        }
    }
    out
}

async fn llms_txt() -> Response {
    const BODY: &str = "\
# Smortbox Cloud Control Plane (v0.2.0)

Multi-tenant control plane for Firecracker microVM sandboxes, fleet placement,
zero-secret outbound proxies, usage metering, and agent self-signup.

## Authentication
Send a scoped org API key (`sbk_...`) using either:
- `X-API-Key: sbk_...`
- `Authorization: Bearer sbk_...`

## Quick Start for AI Agents (Zero-Touch Self-Signup)
1. `POST /v1/agent-auth/register` (no auth): pass `agent_name` and `requested_scopes`.
   Receives a human claim code (`XXXX-YYYY`), `claim_url`, and secret `poll_token`.
2. Ask the human to approve the code via `POST /v1/agent-auth/claim` (may narrow scopes).
3. Poll `GET /v1/agent-auth/poll?poll_token=...` until `status == \"approved\"`.
   The issued `sbk_...` API key is delivered once and cleared from storage.

## Core Endpoints
- `GET  /` / `GET /app`                   Interactive Smortbox Cloud Web Console
- `GET  /docs`                            Interactive Smortbox Cloud OpenAPI Explorer
- `GET  /claim` / `GET /claim?code=...`   Human Agent Self-Signup Approval UI
- `GET  /healthz`                         Service health check
- `GET  /metrics`                         Prometheus metrics (`X-Node-Token` or `orgs:read`)
- `GET  /llms.txt`                        This agent guide
- `GET  /v1/openapi.json`                 OpenAPI 3.1.0 specification
- `POST /v1/auth/signup`                  Create user, personal org, initial credits & admin key
- `GET  /v1/orgs`                         List organizations (`orgs:read`)
- `POST /v1/orgs`                         Create organization (`orgs:write`)
- `GET  /v1/keys`                         List org API keys (`keys:read`)
- `POST /v1/keys`                         Create scoped `sbk_...` key (`keys:write`)
- `DELETE /v1/keys/{id}`                  Revoke org API key (`keys:write`)
- `POST /v1/keys/{id}/rotate`             Atomically revoke active key & mint fresh `sbk_...` inheriting scopes (`keys:write` or `orgs:write`)
- `POST /v1/agent-auth/register`          Start agent self-signup claim (public)
- `POST /v1/agent-auth/claim`             Approve/deny claim code (`agents:approve`)
- `GET  /v1/agent-auth/poll`              Poll claim status & one-time key (poll_token)
- `GET/POST /v1/templates`                List or create per-org reusable sandbox templates (`machines:read`/`machines:write`)
- `GET/PATCH/DELETE /v1/templates/{id}`   Inspect, update, or delete an org sandbox template (`machines:read`/`machines:write`)
- `GET  /v1/events`                       Org-scoped live SSE activity stream (`machines:read` or `orgs:read`, optional `?kind=` prefix filter)
- `GET/POST/DELETE /v1/orgs/{org}/secrets` Manage AES-256-GCM encrypted host-bound secrets (`secrets:read`/`secrets:write`)
- `POST /v1/orgs/{org}/secrets/resolve`   Internal node lookup for decrypted host-bound secrets (`secrets:resolve` or node token)
- `POST /v1/nodes/register`               Register fleet compute node (`nodes:write` or node token)
- `POST /v1/nodes/{id}/heartbeat`         Update node capacity/snapshots/status (`nodes:write` or node token)
- `PATCH /v1/nodes/{id}`                  Operator node controls: status (`healthy|draining|offline`), region, gpu_available, tags (`X-Node-Token` or `orgs:write`/`fleet:write`)
- `GET  /v1/nodes`                        List fleet nodes with `effective_status` and stale-heartbeat detection (`nodes:read`)
- `POST /v1/schedule`                     Quota-checked fleet placement with fork & snapshot locality (`sandboxes:write`)
- `GET  /v1/snapshots`                    Aggregate cached snapshots across online fleet nodes (`machines:read`)
- `POST /v1/snapshots/import`             Import snapshot onto a healthy fleet node (`machines:write`)
- `DELETE /v1/snapshots/{id}`             Delete snapshot across holding nodes (`machines:delete`)
- `POST /v1/sandboxes`                    Schedule & proxy live sandbox creation to target `smortbox-node` (supports optional `template_id`/`template` defaults + overrides; `machines:write`)
- `GET  /v1/sandboxes`                    List org-scoped indexed sandboxes (`machines:read`)
- `GET/DELETE /v1/sandboxes/{id}`         Inspect or delete sandbox via owning node (`machines:read`/`machines:delete`, supports `X-Confirm-Delete`)
- `POST /v1/sandboxes/{id}/exec|pause|resume|fork|snapshot|resize|restore|extend|auto-suspend` Live node proxy (`machines:write`)
- `GET/POST /v1/sandboxes/{id}/archive`   Upload/download tar or JSON directory archive via owning node (`machines:read`/`machines:write`, 32 MiB limit)
- `GET  /v1/sandboxes/{id}/stats`         Inspect live sandbox resource usage stats via owning node (`machines:read`)
- `GET/PUT/DELETE /v1/sandboxes/{id}/files` & `GET/PUT /files/content` File & binary content proxy (`machines:read`/`machines:write`, 64 MiB limit)
- `GET/POST /v1/sandboxes/{id}/programs`, `GET/DELETE /programs/{pid}`, `GET /programs/{pid}/output` Background program proxy (`machines:read`/`machines:write`)
- `GET/POST/DELETE /v1/sandboxes/{id}/ports` & `/desktop/*` Live node proxy (`machines:read`/`machines:write`)
- `GET  /v1/sandboxes/{id}/terminal`      Live bidirectional WebSocket PTY terminal tunnel (`machines:write`; supports `X-API-Key`, `Authorization: Bearer`, or `?token=sbk_...`)
- `POST /v1/sandboxes/{id}/ssh-token`     Issue Ed25519-signed ephemeral SSH/Connect access token (`machines:write`)
- `POST /v1/ssh-token/verify`             Verify Ed25519 signature and expiry of an ephemeral SSH/Connect token
- `GET  /v1/browser/health`               Probe Blood Browser engine pool or report sandbox-only mode (`browser:read`)
- `POST /v1/browser/{op}`                 Serverless/hybrid Blood Browser job (`render|screenshot|markdown|html|text|links|metadata|tables|extract|evaluate|pdf`; `browser:read` or `browser:write` for `evaluate`/`actions`/`script`; optional `sandbox_id` routes to isolated microVM)
- `POST /v1/sandboxes/{id}/browser/start|stop` Start or stop per-sandbox isolated Blood Browser daemon (`browser:write` or `machines:write`)
- `GET  /v1/sandboxes/{id}/browser/status` Inspect per-sandbox Blood Browser status (`browser:read` or `machines:read`)
- `GET  /v1/sandboxes/{id}/browser/cdp`   Live bidirectional WebSocket CDP tunnel (`sbk_...` with `browser:write`/`machines:write` or ephemeral `sbcdp_v1...` token)
- `GET  /v1/sandboxes/{id}/browser/cdp/json/version|list` CDP discovery endpoints with rewritten cloud `webSocketDebuggerUrl` (`browser:read`/`machines:read` or `sbcdp_v1...`)
- `POST /v1/sandboxes/{id}/browser/{op}`  Run Blood Browser operation inside an isolated Firecracker sandbox (`browser:read`/`browser:write` or `machines:write`)
- `POST /v1/sandboxes/{id}/browser/cdp-token` Issue ephemeral Ed25519 `sbcdp_v1` CDP access token (`browser:write` or `machines:write`)
- `POST /v1/browser/cdp-token/verify`     Verify Ed25519 signature, binding, and expiry of an ephemeral `sbcdp_v1` CDP token
- `GET/POST /v1/orgs/{org}/members`       List or manage org team memberships (`owner`/`admin` required for mutations)
- `GET  /v1/orgs/{org}/audit-logs`        Read immutable org audit log (`audit:read` or `orgs:read`)
- `GET  /v1/usage`                        Org plan limits, credits, and metered usage (`billing:read`)
- `GET  /v1/usage/export`                 Export metered org usage as RFC 4180 CSV (`?format=csv`) or JSON (`?format=json`) (`billing:read` or `orgs:read`)
- `POST /v1/billing/credits`              Add credit top-up (`billing:write`)
- `POST /v1/billing/meter`                Record per-second usage and debit credits (`billing:write` or node token)
- `POST /v1/billing/webhook/stripe`       Stripe Checkout/PaymentIntent webhook (`Stripe-Signature` HMAC-SHA256 verified, idempotent)
- `GET/POST/DELETE /v1/orgs/{org}/webhooks` Manage HMAC-SHA256 signed webhooks (`webhooks:read`/`webhooks:write`)
- `GET  /v1/orgs/{org}/webhooks/{id}/deliveries` Inspect async HMAC webhook delivery receipts (`webhooks:read`)
- `POST /mcp`                             Hosted Streamable HTTP MCP (JSON-RPC 2.0)

## Hosted MCP Tools (`POST /mcp`)
- `get_usage` (`billing:read`)
- `list_nodes` (`nodes:read`)
- `schedule_sandbox` (`sandboxes:write`)
- `list_secrets` (`secrets:read`)
- `list_webhooks` (`webhooks:read`)
- `browser_render` (`browser:read`, or `browser:write` with `actions`/`script`)
- `browser_markdown` (`browser:read`, or `browser:write` with `actions`/`script`)
- `browser_screenshot` (`browser:read`, or `browser:write` with `actions`/`script`)
- `browser_extract` (`browser:read`, or `browser:write` with `actions`/`script`)
- `browser_evaluate` (`browser:write`)
- `browser_pdf` (`browser:read`, or `browser:write` with `actions`/`script`)
- `browser_cdp_token` (`browser:write` or `machines:write`)
";
    ([(header::CONTENT_TYPE, "text/plain; charset=utf-8")], BODY).into_response()
}

async fn openapi_json() -> Json<Value> {
    Json(build_openapi_spec())
}

fn openapi_paths() -> Map<String, Value> {
    let mut paths = Map::new();
    let entries: [(&str, Value); 31] = [
        ("/healthz", json!({ "get": { "summary": "Service health check" } })),
        ("/llms.txt", json!({ "get": { "summary": "Agent-readable API overview" } })),
        ("/v1/openapi.json", json!({ "get": { "summary": "OpenAPI 3.1.0 specification" } })),
        ("/v1/auth/signup", json!({ "post": { "summary": "Create user, personal org, and initial admin API key" } })),
        ("/v1/orgs", json!({
            "get": { "summary": "List accessible organizations" },
            "post": { "summary": "Create an organization" }
        })),
        ("/v1/orgs/{org}/members", json!({
            "get": { "summary": "List organization team members" },
            "post": { "summary": "Add or update an organization member role (owner/admin only)" }
        })),
        ("/v1/orgs/{org}/audit-logs", json!({ "get": { "summary": "Read immutable organization audit logs" } })),
        ("/v1/keys", json!({
            "get": { "summary": "List organization API keys" },
            "post": { "summary": "Create a scoped sbk_... API key" }
        })),
        ("/v1/keys/{id}", json!({ "delete": { "summary": "Revoke an organization API key" } })),
        ("/v1/agent-auth/register", json!({ "post": { "summary": "Register an unauthenticated agent claim code" } })),
        ("/v1/agent-auth/claim", json!({ "post": { "summary": "Approve or deny an agent claim code" } })),
        ("/v1/agent-auth/poll", json!({ "get": { "summary": "Poll agent claim status and retrieve one-time API key" } })),
        ("/v1/orgs/{org}/secrets", json!({
            "get": { "summary": "List encrypted org secret metadata" },
            "post": { "summary": "Upsert an AES-256-GCM encrypted host-bound secret" },
            "delete": { "summary": "Delete an org secret by query (?name= or ?id=)" }
        })),
        ("/v1/orgs/{org}/secrets/{id_or_name}", json!({ "delete": { "summary": "Delete an org secret by id or name" } })),
        ("/v1/orgs/{org}/secrets/resolve", json!({ "post": { "summary": "Resolve decrypted host-bound secrets for an internal node" } })),
        ("/v1/nodes/register", json!({ "post": { "summary": "Register a fleet smortbox-node host" } })),
        ("/v1/nodes/{id}/heartbeat", json!({ "post": { "summary": "Report node resource utilization, snapshots, and status" } })),
        ("/v1/nodes", json!({ "get": { "summary": "List registered fleet compute nodes" } })),
        ("/v1/schedule", json!({ "post": { "summary": "Select the best online node and reserve sandbox capacity" } })),
        ("/v1/sandboxes", json!({
            "get": { "summary": "List organization-scoped sandboxes" },
            "post": { "summary": "Schedule and proxy live sandbox creation to a fleet node" }
        })),
        ("/v1/sandboxes/{id}", json!({
            "get": { "summary": "Inspect a sandbox via its owning fleet node" },
            "delete": { "summary": "Delete a sandbox via its owning fleet node and meter usage" }
        })),
        ("/v1/sandboxes/{id}/exec", json!({ "post": { "summary": "Execute a command inside a sandbox via its owning node" } })),
        ("/v1/sandboxes/{id}/pause", json!({ "post": { "summary": "Pause a sandbox and meter active usage" } })),
        ("/v1/sandboxes/{id}/resume", json!({ "post": { "summary": "Resume a paused sandbox" } })),
        ("/v1/sandboxes/{id}/fork", json!({ "post": { "summary": "Fork a sandbox on the exact same host (same-host fork affinity)" } })),
        ("/v1/sandboxes/{id}/snapshot", json!({ "post": { "summary": "Snapshot a sandbox via its owning node" } })),
        ("/v1/sandboxes/{id}/resize", json!({ "post": { "summary": "Resize sandbox CPU/RAM via its owning node" } })),
        ("/v1/sandboxes/{id}/restore", json!({ "post": { "summary": "Restore a sandbox from a snapshot via its owning node" } })),
        ("/v1/sandboxes/{id}/ssh-token", json!({ "post": { "summary": "Issue an ephemeral Ed25519-signed SSH/Connect access token" } })),
        ("/v1/ssh-token/verify", json!({ "post": { "summary": "Cryptographically verify an ephemeral Ed25519 SSH/Connect token" } })),
        ("/v1/orgs/{org}/webhooks/{id}/deliveries", json!({ "get": { "summary": "List webhook delivery receipts" } })),
    ];
    for (path, spec) in entries {
        paths.insert(path.to_owned(), spec);
    }
    insert_extra_openapi_paths(&mut paths);
    paths
}

fn insert_extra_openapi_paths(paths: &mut Map<String, Value>) {
    for (path, spec) in [
        ("/", json!({ "get": { "summary": "Interactive Smortbox Cloud Web Console" } })),
        ("/app", json!({ "get": { "summary": "Interactive Smortbox Cloud Web Console" } })),
        ("/docs", json!({ "get": { "summary": "Interactive Smortbox Cloud OpenAPI Explorer" } })),
        ("/claim", json!({ "get": { "summary": "Human Agent Self-Signup Approval UI" } })),
        ("/metrics", json!({ "get": { "summary": "Prometheus text exposition metrics (X-Node-Token or orgs:read)" } })),
        ("/v1/snapshots", json!({ "get": { "summary": "Aggregate cached snapshots across online fleet nodes" } })),
        ("/v1/snapshots/import", json!({ "post": { "summary": "Import a snapshot onto a healthy online fleet node" } })),
        ("/v1/snapshots/{id}", json!({ "delete": { "summary": "Delete a snapshot from fleet nodes and inventory" } })),
        ("/v1/sandboxes/{id}/files", json!({
            "get": { "summary": "Read sandbox file metadata or text via owning node" },
            "put": { "summary": "Write sandbox file via owning node" },
            "delete": { "summary": "Delete sandbox file via owning node" }
        })),
        ("/v1/sandboxes/{id}/files/content", json!({
            "get": { "summary": "Download raw binary file content via owning node" },
            "put": { "summary": "Upload raw binary file content (up to 64 MiB) via owning node" }
        })),
        ("/v1/sandboxes/{id}/programs", json!({
            "get": { "summary": "List background programs in a sandbox via owning node" },
            "post": { "summary": "Start a background program in a sandbox via owning node" }
        })),
        ("/v1/sandboxes/{id}/programs/{pid}", json!({
            "get": { "summary": "Inspect a sandbox background program via owning node" },
            "delete": { "summary": "Stop a sandbox background program via owning node" }
        })),
        ("/v1/sandboxes/{id}/programs/{pid}/output", json!({
            "get": { "summary": "Read output of a sandbox background program via owning node" }
        })),
        ("/v1/sandboxes/{id}/auto-suspend", json!({
            "post": { "summary": "Configure sandbox auto-suspend policy via owning node" }
        })),
        ("/v1/sandboxes/{id}/ports", json!({
            "get": { "summary": "List shared sandbox ports via its owning node" },
            "post": { "summary": "Expose a sandbox port via its owning node" }
        })),
        ("/v1/sandboxes/{id}/desktop/{rest}", json!({
            "get": { "summary": "Proxy GET desktop operations to owning node" },
            "post": { "summary": "Proxy POST desktop operations to owning node" }
        })),
        ("/v1/usage", json!({ "get": { "summary": "Get organization plan limits, credit balance, and metered usage" } })),
        ("/v1/billing/credits", json!({ "post": { "summary": "Add prepaid credits to an organization" } })),
        ("/v1/billing/meter", json!({ "post": { "summary": "Record per-second usage and debit org credits" } })),
        ("/v1/billing/webhook/stripe", json!({ "post": { "summary": "Process signed Stripe Checkout / PaymentIntent credit webhook idempotently" } })),
        ("/v1/orgs/{org}/webhooks", json!({
            "get": { "summary": "List organization webhooks" },
            "post": { "summary": "Create an HMAC-SHA256 signed webhook" },
            "delete": { "summary": "Delete a webhook by query (?id=)" }
        })),
        ("/v1/orgs/{org}/webhooks/{id}", json!({ "delete": { "summary": "Delete a webhook by id" } })),
        ("/v1/browser/health", json!({ "get": { "summary": "Probe Blood Browser worker pool or report sandbox-only mode (scope: browser:read)" } })),
        ("/v1/browser/{op}", json!({ "post": { "summary": "Execute serverless or hybrid Blood Browser operation (scopes: browser:read / browser:write)" } })),
        ("/v1/browser/cdp-token/verify", json!({ "post": { "summary": "Cryptographically verify an ephemeral Ed25519 sbcdp_v1 CDP token" } })),
        ("/v1/sandboxes/{id}/terminal", json!({ "get": { "summary": "Live bidirectional WebSocket PTY terminal tunnel to owning node (scope: machines:write)" } })),
        ("/v1/sandboxes/{id}/browser/start", json!({ "post": { "summary": "Start per-sandbox isolated Blood Browser via owning node (scopes: browser:write / machines:write)" } })),
        ("/v1/sandboxes/{id}/browser/stop", json!({ "post": { "summary": "Stop per-sandbox isolated Blood Browser via owning node (scopes: browser:write / machines:write)" } })),
        ("/v1/sandboxes/{id}/browser/status", json!({ "get": { "summary": "Inspect per-sandbox Blood Browser status via owning node (scopes: browser:read / machines:read)" } })),
        ("/v1/sandboxes/{id}/browser/cdp", json!({ "get": { "summary": "Live bidirectional WebSocket CDP tunnel to owning node (sbk_... or ephemeral sbcdp_v1... token)" } })),
        ("/v1/sandboxes/{id}/browser/cdp/json/version", json!({ "get": { "summary": "Proxy CDP /json/version with rewritten cloud webSocketDebuggerUrl (browser:read or sbcdp_v1...)" } })),
        ("/v1/sandboxes/{id}/browser/cdp/json/list", json!({ "get": { "summary": "Proxy CDP /json/list with rewritten cloud webSocketDebuggerUrl (browser:read or sbcdp_v1...)" } })),
        ("/v1/sandboxes/{id}/browser/{op}", json!({ "post": { "summary": "Execute Blood Browser operation inside an isolated Firecracker sandbox (scopes: browser:read / browser:write / machines:write)" } })),
        ("/v1/sandboxes/{id}/browser/cdp-token", json!({ "post": { "summary": "Issue an ephemeral Ed25519 sbcdp_v1 CDP access token for a sandbox (scopes: browser:write / machines:write)" } })),
        ("/v1/templates", json!({
            "get": { "summary": "List per-org reusable sandbox templates (scope: machines:read)" },
            "post": { "summary": "Create a per-org reusable sandbox template (scope: machines:write)" }
        })),
        ("/v1/templates/{id}", json!({
            "get": { "summary": "Get an org sandbox template by id (scope: machines:read)" },
            "patch": { "summary": "Update an org sandbox template (scope: machines:write)" },
            "delete": { "summary": "Delete an org sandbox template (scope: machines:write)" }
        })),
        ("/v1/nodes/{id}", json!({
            "patch": { "summary": "Operator update of node status (healthy/draining/offline), region, gpu_available, and tags" }
        })),
        ("/v1/events", json!({
            "get": { "summary": "Stream org-scoped real-time control-plane SSE events (optional ?kind= prefix filter)" }
        })),
        ("/v1/keys/{id}/rotate", json!({
            "post": { "summary": "Atomically revoke an active API key and mint a replacement inheriting name, scopes, and workspace" }
        })),
        ("/v1/usage/export", json!({
            "get": { "summary": "Export organization metered usage as RFC 4180 CSV (?format=csv) or JSON (?format=json)" }
        })),
        ("/v1/sandboxes/{id}/archive", json!({
            "get": { "summary": "Download sandbox archive (tar or JSON) via owning node (scope: machines:read)" },
            "post": { "summary": "Upload tar or JSON archive into a sandbox (up to 32 MiB) via owning node (scope: machines:write)" }
        })),
        ("/v1/sandboxes/{id}/stats", json!({
            "get": { "summary": "Inspect live sandbox CPU, memory, and disk stats via owning node (scope: machines:read)" }
        })),
        ("/mcp", json!({ "post": { "summary": "Hosted Streamable HTTP MCP endpoint (JSON-RPC 2.0)" } })),
    ] {
        paths.insert(path.to_owned(), spec);
    }
}

fn build_openapi_spec() -> Value {
    json!({
        "openapi": "3.1.0",
        "info": {
            "title": "Smortbox Cloud Control Plane API",
            "version": env!("CARGO_PKG_VERSION"),
            "description": "Multi-tenant control plane and live multi-node gateway for Smortbox Cloud microVM sandboxes."
        },
        "components": {
            "securitySchemes": {
                "ApiKeyAuth": {
                    "type": "apiKey",
                    "in": "header",
                    "name": "X-API-Key"
                },
                "BearerAuth": {
                    "type": "http",
                    "scheme": "bearer"
                },
                "NodeTokenAuth": {
                    "type": "apiKey",
                    "in": "header",
                    "name": "X-Node-Token"
                }
            },
            "schemas": {
                "ErrorEnvelope": {
                    "type": "object",
                    "required": ["error"],
                    "properties": {
                        "error": {
                            "type": "object",
                            "required": ["code", "message", "retryable", "docs_url"],
                            "properties": {
                                "code": { "type": "string" },
                                "message": { "type": "string" },
                                "retryable": { "type": "boolean" },
                                "docs_url": { "type": "string" },
                                "details": { "type": "object" }
                            }
                        }
                    }
                }
            }
        },
        "paths": Value::Object(openapi_paths())
    })
}

// ---------- Auth & Orgs ----------

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SignupRequest {
    email: String,
    name: String,
    #[serde(default)]
    org_name: Option<String>,
    #[serde(default)]
    org_slug: Option<String>,
    #[serde(default)]
    plan: Plan,
}

async fn signup(
    State(state): State<CloudState>,
    body: Body,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let req: SignupRequest = parse_json(&body?)?;
    let res = state.store.signup(
        &req.email,
        &req.name,
        req.org_name.as_deref(),
        req.org_slug.as_deref(),
        req.plan,
    )?;
    Ok((StatusCode::CREATED, Json(json!(res))))
}

async fn list_orgs(
    State(state): State<CloudState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let auth = authenticate_key(&state, &headers)?;
    require_scope(&auth, "orgs:read")?;
    let orgs = state.store.list_orgs(auth.user_id.as_deref(), &auth.org_id)?;
    Ok(Json(json!({ "orgs": orgs })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateOrgRequest {
    name: String,
    #[serde(default)]
    slug: Option<String>,
    #[serde(default)]
    plan: Plan,
}

async fn create_org(
    State(state): State<CloudState>,
    headers: HeaderMap,
    body: Body,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let auth = authenticate_key(&state, &headers)?;
    require_scope(&auth, "orgs:write")?;
    let req: CreateOrgRequest = parse_json(&body?)?;
    let res = state.store.create_org(
        auth.user_id.as_deref(),
        &req.name,
        req.slug.as_deref(),
        req.plan,
    )?;
    Ok((StatusCode::CREATED, Json(json!(res))))
}

// ---------- Scoped API Keys ----------

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateKeyRequest {
    name: String,
    scopes: Vec<String>,
    #[serde(default)]
    expires_in_seconds: Option<u64>,
}

async fn create_key(
    State(state): State<CloudState>,
    headers: HeaderMap,
    body: Body,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let auth = authenticate_key(&state, &headers)?;
    require_scope(&auth, "keys:write")?;
    let req: CreateKeyRequest = parse_json(&body?)?;
    if !scopes_are_subset(&auth.scopes, &req.scopes) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "scope_escalation",
            "cannot create an API key with scopes exceeding the caller's own scopes",
            false,
        ));
    }
    let created = state.store.create_api_key(
        &auth.org_id,
        auth.user_id.as_deref(),
        &req.name,
        &req.scopes,
        req.expires_in_seconds,
    )?;
    state.audit(
        &auth.org_id,
        auth.actor(),
        "key.created",
        Some(&created.key.id),
        &json!({
            "name": created.key.name,
            "prefix": created.key.prefix,
            "scopes": created.key.scopes,
        }),
    );
    Ok((StatusCode::CREATED, Json(json!(created))))
}

async fn list_keys(
    State(state): State<CloudState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let auth = authenticate_key(&state, &headers)?;
    require_scope(&auth, "keys:read")?;
    let keys: Vec<ApiKeyInfo> = state.store.list_api_keys(&auth.org_id)?;
    Ok(Json(json!({ "keys": keys })))
}

async fn revoke_key(
    State(state): State<CloudState>,
    headers: HeaderMap,
    id: PathStr,
) -> Result<Json<Value>, ApiError> {
    let auth = authenticate_key(&state, &headers)?;
    require_scope(&auth, "keys:write")?;
    let Path(key_id) = id?;
    let key = state.store.revoke_api_key(&auth.org_id, &key_id)?;
    state.audit(
        &auth.org_id,
        auth.actor(),
        "key.revoked",
        Some(&key.id),
        &json!({ "name": key.name, "prefix": key.prefix }),
    );
    Ok(Json(json!({ "revoked": true, "key": key })))
}

async fn rotate_key(
    State(state): State<CloudState>,
    headers: HeaderMap,
    id: PathStr,
) -> Result<Json<Value>, ApiError> {
    let auth = authenticate_key(&state, &headers)?;
    require_any_scope(&auth, &["keys:write", "orgs:write"])?;
    let Path(key_id) = id?;
    let rotated = state
        .store
        .rotate_api_key(&auth.org_id, &key_id, &auth.scopes)?;
    let meta = json!({
        "rotated_from": rotated.rotated_from,
        "new_key_id": rotated.key.id,
        "name": rotated.key.name,
        "prefix": rotated.key.prefix,
        "scopes": rotated.key.scopes,
    });
    state.audit(
        &auth.org_id,
        auth.actor(),
        "api_key.rotated",
        Some(&rotated.key.id),
        &meta,
    );
    state.emit_event(&auth.org_id, "api_key.rotated", Some(&rotated.key.id), meta);
    Ok(Json(json!({
        "rotated_from": rotated.rotated_from,
        "key": rotated.key,
        "plaintext": rotated.plaintext,
        "api_key": rotated.plaintext,
    })))
}

// ---------- Per-Org Reusable Sandbox Templates ----------

async fn list_templates(
    State(state): State<CloudState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let auth = authenticate_key(&state, &headers)?;
    require_scope(&auth, "machines:read")?;
    let templates = state.store.list_templates(&auth.org_id)?;
    Ok(Json(json!({ "templates": templates })))
}

async fn create_template(
    State(state): State<CloudState>,
    headers: HeaderMap,
    body: Body,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let auth = authenticate_key(&state, &headers)?;
    require_scope(&auth, "machines:write")?;
    let req: CreateTemplateInput = parse_json(&body?)?;
    let tpl = state.store.create_template(&auth.org_id, &req)?;
    let meta = json!({
        "template_id": tpl.id,
        "name": tpl.name,
        "image": tpl.image,
        "cpus": tpl.cpus,
        "memory_mb": tpl.memory_mb,
        "disk_mb": tpl.disk_mb,
    });
    state.audit(
        &auth.org_id,
        auth.actor(),
        "template.created",
        Some(&tpl.id),
        &meta,
    );
    state.emit_event(&auth.org_id, "template.created", Some(&tpl.id), meta);
    Ok((StatusCode::CREATED, Json(json!(tpl))))
}

async fn get_template(
    State(state): State<CloudState>,
    headers: HeaderMap,
    id: PathStr,
) -> Result<Json<Value>, ApiError> {
    let auth = authenticate_key(&state, &headers)?;
    require_scope(&auth, "machines:read")?;
    let Path(template_id) = id?;
    let tpl = state.store.get_template(&auth.org_id, &template_id)?;
    Ok(Json(json!(tpl)))
}

async fn update_template(
    State(state): State<CloudState>,
    headers: HeaderMap,
    id: PathStr,
    body: Body,
) -> Result<Json<Value>, ApiError> {
    let auth = authenticate_key(&state, &headers)?;
    require_scope(&auth, "machines:write")?;
    let Path(template_id) = id?;
    let req: UpdateTemplateInput = parse_json(&body?)?;
    let tpl = state
        .store
        .update_template(&auth.org_id, &template_id, &req)?;
    let meta = json!({
        "template_id": tpl.id,
        "name": tpl.name,
        "image": tpl.image,
        "cpus": tpl.cpus,
        "memory_mb": tpl.memory_mb,
        "disk_mb": tpl.disk_mb,
    });
    state.audit(
        &auth.org_id,
        auth.actor(),
        "template.updated",
        Some(&tpl.id),
        &meta,
    );
    state.emit_event(&auth.org_id, "template.updated", Some(&tpl.id), meta);
    Ok(Json(json!(tpl)))
}

async fn delete_template(
    State(state): State<CloudState>,
    headers: HeaderMap,
    id: PathStr,
) -> Result<Json<Value>, ApiError> {
    let auth = authenticate_key(&state, &headers)?;
    require_scope(&auth, "machines:write")?;
    let Path(template_id) = id?;
    let deleted = state.store.delete_template(&auth.org_id, &template_id)?;
    let meta = json!({
        "template_id": deleted.id,
        "name": deleted.name,
    });
    state.audit(
        &auth.org_id,
        auth.actor(),
        "template.deleted",
        Some(&deleted.id),
        &meta,
    );
    state.emit_event(&auth.org_id, "template.deleted", Some(&deleted.id), meta);
    Ok(Json(json!({ "id": deleted.id, "deleted": true })))
}

// ---------- Live Org-Scoped Cloud SSE Event Stream ----------

struct SseBody {
    rx: mpsc::Receiver<Bytes>,
}

impl hyper::body::Body for SseBody {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<hyper::body::Frame<Self::Data>, Self::Error>>> {
        match self.rx.poll_recv(cx) {
            Poll::Ready(Some(chunk)) => Poll::Ready(Some(Ok(hyper::body::Frame::data(chunk)))),
            Poll::Ready(None) => Poll::Ready(None),
            Poll::Pending => Poll::Pending,
        }
    }
}

#[derive(Default, Deserialize)]
struct EventsQuery {
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    #[allow(dead_code)]
    token: Option<String>,
}

async fn stream_events(
    State(state): State<CloudState>,
    headers: HeaderMap,
    uri: Uri,
    query: Result<Query<EventsQuery>, QueryRejection>,
) -> Result<Response, ApiError> {
    let Some(raw_token) = extract_key_or_query_token(&headers, &uri) else {
        return Err(ApiError::unauthorized(
            "unauthorized",
            "provide an API key via 'X-API-Key', 'Authorization: Bearer <sbk_...>', or '?token=<sbk_...>'",
        ));
    };
    let auth = state.store.authenticate_api_key(&raw_token)?;
    require_any_scope(&auth, &["machines:read", "orgs:read"])?;
    let Query(q) = query?;
    let kind_prefix = q
        .kind
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let mut events_rx = state.events_tx.subscribe();
    let org_id = auth.org_id;
    let (tx, body_rx) = mpsc::channel::<Bytes>(64);
    let _ = tx.try_send(Bytes::from_static(b": connected\n\n"));

    tokio::spawn(async move {
        let mut keepalive = tokio::time::interval(Duration::from_secs(SSE_KEEPALIVE_SECS));
        keepalive.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        // Consume immediate initial tick since `: connected` was just queued.
        keepalive.tick().await;

        loop {
            tokio::select! {
                recv = events_rx.recv() => {
                    match recv {
                        Ok(ev) => {
                            if ev.org_id != org_id {
                                continue;
                            }
                            if let Some(prefix) = kind_prefix.as_deref()
                                && !ev.event.starts_with(prefix)
                            {
                                continue;
                            }
                            let Ok(payload) = serde_json::to_string(&ev) else {
                                continue;
                            };
                            let frame = format!("event: {}\ndata: {payload}\n\n", ev.event);
                            if tx.send(Bytes::from(frame)).await.is_err() {
                                break;
                            }
                        }
                        Err(broadcast::error::RecvError::Lagged(_)) => {
                            if tx.send(Bytes::from_static(b": lagged\n\n")).await.is_err() {
                                break;
                            }
                        }
                        Err(broadcast::error::RecvError::Closed) => break,
                    }
                }
                _ = keepalive.tick() => {
                    if tx.send(Bytes::from_static(b": keepalive\n\n")).await.is_err() {
                        break;
                    }
                }
            }
        }
    });

    let mut response = Response::new(AxumBody::new(SseBody { rx: body_rx }));
    *response.status_mut() = StatusCode::OK;
    let resp_headers = response.headers_mut();
    resp_headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream; charset=utf-8"),
    );
    resp_headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-cache, no-store"),
    );
    resp_headers.insert(
        HeaderName::from_static("x-accel-buffering"),
        HeaderValue::from_static("no"),
    );
    Ok(response)
}

// ---------- Agent Self-Signup Claim Flow ----------

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AgentRegisterRequest {
    agent_name: String,
    requested_scopes: Vec<String>,
}

async fn agent_register(
    State(state): State<CloudState>,
    body: Body,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let req: AgentRegisterRequest = parse_json(&body?)?;
    let res = state.store.register_agent_claim(
        &req.agent_name,
        &req.requested_scopes,
        state.agent_claim_ttl_secs,
    )?;
    Ok((StatusCode::CREATED, Json(json!(res))))
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum ClaimDecision {
    Approve,
    Deny,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AgentClaimRequest {
    code: String,
    decision: ClaimDecision,
    #[serde(default)]
    scopes: Option<Vec<String>>,
}

async fn agent_claim(
    State(state): State<CloudState>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<Value>, ApiError> {
    let auth = authenticate_key(&state, &headers)?;
    require_scope(&auth, "agents:approve")?;
    let req: AgentClaimRequest = parse_json(&body?)?;
    let approve = matches!(req.decision, ClaimDecision::Approve);

    if approve
        && let Some(narrowed) = req.scopes.as_deref()
        && !scopes_are_subset(&auth.scopes, narrowed)
    {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "scope_escalation",
            "cannot grant scopes exceeding the approver's own scopes",
            false,
        ));
    }

    let resolved = state.store.resolve_agent_claim(
        &req.code,
        &auth.org_id,
        auth.user_id.as_deref(),
        approve,
        req.scopes.as_deref(),
    )?;
    let action = if approve {
        "agent_claim.approved"
    } else {
        "agent_claim.denied"
    };
    let claim_meta = json!({
        "agent_name": resolved.agent_name,
        "code": resolved.code,
        "granted_scopes": resolved.granted_scopes,
    });
    state.audit(
        &auth.org_id,
        auth.actor(),
        action,
        Some(&resolved.claim_id),
        &claim_meta,
    );
    if approve {
        state.emit_event(
            &auth.org_id,
            "claim.approved",
            Some(&resolved.claim_id),
            claim_meta,
        );
    }
    Ok(Json(json!(resolved)))
}

#[derive(Default, Deserialize)]
struct PollQuery {
    #[serde(default)]
    poll_token: Option<String>,
}

async fn agent_poll(
    State(state): State<CloudState>,
    headers: HeaderMap,
    query: Result<Query<PollQuery>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let Query(q) = query?;
    let token = q
        .poll_token
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            headers
                .get("x-poll-token")
                .and_then(|v| v.to_str().ok())
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .or_else(|| extract_bearer(&headers));

    let Some(poll_token) = token else {
        return Err(ApiError::unauthorized(
            "missing_poll_token",
            "provide poll_token via query '?poll_token=...' or 'X-Poll-Token' header",
        ));
    };

    let result = state.store.poll_agent_claim(poll_token)?;
    Ok(Json(json!(result)))
}

// ---------- Org Secrets ----------

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateSecretRequest {
    name: String,
    value: String,
    allowed_hosts: Vec<String>,
}

async fn list_secrets(
    State(state): State<CloudState>,
    headers: HeaderMap,
    org_param: PathStr,
) -> Result<Json<Value>, ApiError> {
    let auth = authenticate_key(&state, &headers)?;
    require_scope(&auth, "secrets:read")?;
    let Path(org_ref) = org_param?;
    let org = resolve_and_verify_org(&state, &auth, &org_ref)?;
    let secrets = state.store.list_org_secrets(&org.id)?;
    Ok(Json(json!({ "org_id": org.id, "secrets": secrets })))
}

async fn create_secret(
    State(state): State<CloudState>,
    headers: HeaderMap,
    org_param: PathStr,
    body: Body,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let auth = authenticate_key(&state, &headers)?;
    require_scope(&auth, "secrets:write")?;
    let Path(org_ref) = org_param?;
    let org = resolve_and_verify_org(&state, &auth, &org_ref)?;
    let req: CreateSecretRequest = parse_json(&body?)?;
    let meta = state
        .store
        .create_org_secret(&org.id, &req.name, &req.value, &req.allowed_hosts)?;
    state.audit(
        &org.id,
        auth.actor(),
        "secret.upserted",
        Some(&meta.id),
        &json!({
            "name": meta.name,
            "allowed_hosts": meta.allowed_hosts,
            "placeholder": meta.placeholder,
        }),
    );
    Ok((StatusCode::CREATED, Json(json!(meta))))
}

#[derive(Default, Deserialize)]
struct DeleteSecretQuery {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    id: Option<String>,
}

async fn delete_secret_by_query(
    State(state): State<CloudState>,
    headers: HeaderMap,
    org_param: PathStr,
    query: Result<Query<DeleteSecretQuery>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let auth = authenticate_key(&state, &headers)?;
    require_scope(&auth, "secrets:write")?;
    let Path(org_ref) = org_param?;
    let org = resolve_and_verify_org(&state, &auth, &org_ref)?;
    let Query(q) = query?;
    let target = q.id.or(q.name).ok_or_else(|| {
        ApiError::invalid(
            "missing_secret_selector",
            "specify '?name=...' or '?id=...' or DELETE /v1/orgs/{org}/secrets/{id_or_name}",
        )
    })?;
    let deleted_id = state.store.delete_org_secret(&org.id, &target)?;
    Ok(Json(json!({ "id": deleted_id, "deleted": true })))
}

async fn delete_secret_by_path(
    State(state): State<CloudState>,
    headers: HeaderMap,
    params: PathPair,
) -> Result<Json<Value>, ApiError> {
    let auth = authenticate_key(&state, &headers)?;
    require_scope(&auth, "secrets:write")?;
    let Path((org_ref, id_or_name)) = params?;
    let org = resolve_and_verify_org(&state, &auth, &org_ref)?;
    let deleted_id = state.store.delete_org_secret(&org.id, &id_or_name)?;
    Ok(Json(json!({ "id": deleted_id, "deleted": true })))
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct ResolveSecretsRequest {
    #[serde(default)]
    placeholders: Option<Vec<String>>,
    #[serde(default)]
    names: Option<Vec<String>>,
}

async fn resolve_secrets(
    State(state): State<CloudState>,
    headers: HeaderMap,
    org_param: PathStr,
    body: Body,
) -> Result<Json<Value>, ApiError> {
    let caller = authenticate_node_or_key(&state, &headers, "secrets:resolve")?;
    let Path(org_ref) = org_param?;
    let org = match caller {
        Caller::InternalNode => state.store.resolve_org(&org_ref)?,
        Caller::ApiKey(auth) => resolve_and_verify_org(&state, &auth, &org_ref)?,
    };
    let req: ResolveSecretsRequest = parse_optional_json(&body?)?;
    let secrets: Vec<ResolvedOrgSecret> = state.store.resolve_org_secrets(
        &org.id,
        req.placeholders.as_deref(),
        req.names.as_deref(),
    )?;
    let by_placeholder: BTreeMap<&str, Value> = secrets
        .iter()
        .map(|s| {
            (
                s.placeholder.as_str(),
                json!({
                    "name": s.name,
                    "allowed_hosts": s.allowed_hosts,
                    "value": s.value,
                }),
            )
        })
        .collect();
    Ok(Json(json!({
        "org_id": org.id,
        "secrets": secrets,
        "by_placeholder": by_placeholder,
    })))
}

// ---------- Fleet Nodes & Placement ----------

fn serialize_node_view(node: &FleetNode, now: i64, stale_secs: i64) -> Value {
    let mut val = json!(node);
    if let Some(obj) = val.as_object_mut() {
        obj.insert(
            "last_heartbeat_at".into(),
            Value::String(format_rfc3339(node.last_heartbeat)),
        );
        obj.insert(
            "effective_status".into(),
            Value::String(node.effective_status(now, stale_secs).to_owned()),
        );
        obj.insert("stale".into(), Value::Bool(node.is_stale(now, stale_secs)));
    }
    val
}

async fn register_node(
    State(state): State<CloudState>,
    headers: HeaderMap,
    body: Body,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let _caller = authenticate_node_or_key(&state, &headers, "nodes:write")?;
    let req: RegisterNodeInput = parse_json(&body?)?;
    let node = state.store.register_node(&req)?;
    Ok((
        StatusCode::CREATED,
        Json(serialize_node_view(&node, now_unix(), state.heartbeat_ttl_secs)),
    ))
}

async fn heartbeat_node(
    State(state): State<CloudState>,
    headers: HeaderMap,
    id: PathStr,
    body: Body,
) -> Result<Json<Value>, ApiError> {
    let _caller = authenticate_node_or_key(&state, &headers, "nodes:write")?;
    let Path(node_id) = id?;
    let req: HeartbeatNodeInput = parse_optional_json(&body?)?;
    let node = state.store.heartbeat_node(&node_id, &req)?;
    Ok(Json(serialize_node_view(
        &node,
        now_unix(),
        state.heartbeat_ttl_secs,
    )))
}

async fn patch_node(
    State(state): State<CloudState>,
    headers: HeaderMap,
    id: PathStr,
    body: Body,
) -> Result<Json<Value>, ApiError> {
    let caller = authenticate_node_or_any_scope(&state, &headers, &["orgs:write", "fleet:write"])?;
    let Path(node_id) = id?;
    let req: UpdateNodeInput = parse_json(&body?)?;
    let node = state.store.update_node(&node_id, &req)?;
    let now = now_unix();
    let effective_status = node.effective_status(now, state.heartbeat_ttl_secs);
    let meta = json!({
        "node_id": node.id,
        "status": node.status.as_str(),
        "effective_status": effective_status,
        "region": node.region,
        "gpu_available": node.gpu_available,
        "tags": node.tags,
    });

    match caller {
        Caller::ApiKey(auth) => {
            state.audit(&auth.org_id, auth.actor(), "node.updated", Some(&node.id), &meta);
            state.emit_event(&auth.org_id, "node.updated", Some(&node.id), meta);
        }
        Caller::InternalNode => {
            if let Some(org_ref) = req.org_id.as_deref()
                && let Ok(org) = state.store.resolve_org(org_ref)
            {
                state.audit(&org.id, "node-operator", "node.updated", Some(&node.id), &meta);
                state.emit_event(&org.id, "node.updated", Some(&node.id), meta);
            }
        }
    }

    Ok(Json(serialize_node_view(
        &node,
        now,
        state.heartbeat_ttl_secs,
    )))
}

#[derive(Default, Deserialize)]
struct ListNodesQuery {
    #[serde(default)]
    region: Option<String>,
    #[serde(default)]
    status: Option<String>,
}

async fn list_nodes(
    State(state): State<CloudState>,
    headers: HeaderMap,
    query: Result<Query<ListNodesQuery>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let _caller = authenticate_node_or_key(&state, &headers, "nodes:read")?;
    let Query(q) = query?;
    let now = now_unix();
    let stale_secs = state.heartbeat_ttl_secs;

    let raw_status = q
        .status
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());

    let (store_status, effective_filter) = match raw_status.as_deref() {
        None => (None, None),
        Some("degraded") => (Some(NodeStatus::Online), Some("degraded")),
        Some("healthy") => (Some(NodeStatus::Online), Some("healthy")),
        Some(other) => {
            let parsed = NodeStatus::from_str(other)
                .map_err(|err| ApiError::invalid("invalid_node_status", err.to_string()))?;
            (Some(parsed), None)
        }
    };

    let nodes: Vec<Value> = state
        .store
        .list_nodes(q.region.as_deref(), store_status)?
        .into_iter()
        .filter(|n| {
            effective_filter
                .is_none_or(|wanted| n.effective_status(now, stale_secs) == wanted)
        })
        .map(|n| serialize_node_view(&n, now, stale_secs))
        .collect();
    Ok(Json(json!({ "nodes": nodes })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ScheduleRequest {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    region: Option<String>,
    #[serde(default)]
    strict_region: bool,
    #[serde(default = "default_cpus")]
    cpus: u32,
    #[serde(default = "default_memory_mb")]
    memory_mb: u32,
    #[serde(default = "default_disk_gb")]
    disk_gb: u32,
    #[serde(default)]
    gpu_type: Option<String>,
    #[serde(default)]
    gpu_count: u32,
    #[serde(default)]
    snapshot_id: Option<String>,
    #[serde(default)]
    fork_from_sandbox_id: Option<String>,
    #[serde(default)]
    dry_run: bool,
}

const fn default_cpus() -> u32 {
    1
}

const fn default_memory_mb() -> u32 {
    512
}

const fn default_disk_gb() -> u32 {
    4
}

async fn schedule_sandbox(
    State(state): State<CloudState>,
    headers: HeaderMap,
    body: Body,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let auth = authenticate_key(&state, &headers)?;
    require_scope(&auth, "sandboxes:write")?;
    let req: ScheduleRequest = parse_optional_json_or_schedule(&body?)?;
    let input = ScheduleSandboxInput {
        name: req.name,
        region: req.region,
        strict_region: req.strict_region,
        cpus: req.cpus,
        memory_mb: req.memory_mb,
        disk_gb: req.disk_gb,
        gpu_type: req.gpu_type,
        gpu_count: req.gpu_count,
        snapshot_id: req.snapshot_id,
        fork_from_sandbox_id: req.fork_from_sandbox_id,
        dry_run: req.dry_run,
        heartbeat_ttl_secs: state.heartbeat_ttl_secs,
    };
    let placed = state.store.schedule_sandbox(&auth.org_id, &input)?;
    let status = if placed.reserved {
        state.emit_event(
            &auth.org_id,
            "sandbox.created",
            Some(&placed.sandbox_id),
            json!({
                "sandbox_id": placed.sandbox_id,
                "node_id": placed.node_id,
                "region": placed.region,
                "name": placed.name,
            }),
        );
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };
    Ok((status, Json(json!(placed))))
}

fn parse_optional_json_or_schedule(body: &[u8]) -> Result<ScheduleRequest, ApiError> {
    if body.trim_ascii().is_empty() {
        Ok(ScheduleRequest {
            name: None,
            region: None,
            strict_region: false,
            cpus: default_cpus(),
            memory_mb: default_memory_mb(),
            disk_gb: default_disk_gb(),
            gpu_type: None,
            gpu_count: 0,
            snapshot_id: None,
            fork_from_sandbox_id: None,
            dry_run: false,
        })
    } else {
        parse_json(body)
    }
}

// ---------- Usage & Billing ----------

async fn get_usage(
    State(state): State<CloudState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let auth = authenticate_key(&state, &headers)?;
    require_scope(&auth, "billing:read")?;
    let summary = state.store.get_org_usage(&auth.org_id)?;
    Ok(Json(json!(summary)))
}

#[derive(Default, Deserialize)]
struct UsageExportQuery {
    #[serde(default)]
    format: Option<String>,
}

async fn export_usage(
    State(state): State<CloudState>,
    headers: HeaderMap,
    query: Result<Query<UsageExportQuery>, QueryRejection>,
) -> Result<Response, ApiError> {
    let auth = authenticate_key(&state, &headers)?;
    require_any_scope(&auth, &["billing:read", "orgs:read"])?;
    let Query(q) = query?;
    let fmt = q
        .format
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("csv")
        .to_ascii_lowercase();

    let export = state.store.export_org_usage(&auth.org_id)?;
    match fmt.as_str() {
        "csv" => {
            let csv = render_usage_csv(&export.entries);
            Ok((
                StatusCode::OK,
                [
                    (header::CONTENT_TYPE, "text/csv; charset=utf-8"),
                    (
                        header::CONTENT_DISPOSITION,
                        "attachment; filename=\"smortbox-usage.csv\"",
                    ),
                    (header::CACHE_CONTROL, "no-store"),
                ],
                csv,
            )
                .into_response())
        }
        "json" => Ok((StatusCode::OK, Json(json!(export))).into_response()),
        other => Err(ApiError::invalid(
            "invalid_format",
            format!("unsupported export format '{other}'; expected 'csv' or 'json'"),
        )),
    }
}

fn render_usage_csv(entries: &[UsageExportEntry]) -> String {
    let mut out = String::from(
        "id,sandbox_id,metric,quantity,unit_microdollars,cost_microdollars,created_at\r\n",
    );
    for entry in entries {
        let id = csv_escape_field(&entry.id);
        let sandbox_id = csv_escape_field(entry.sandbox_id.as_deref().unwrap_or(""));
        let metric = csv_escape_field(&entry.metric);
        let created_at = csv_escape_field(&entry.created_at);
        let _ = write!(
            out,
            "{id},{sandbox_id},{metric},{},{},{},{created_at}\r\n",
            entry.quantity, entry.unit_microdollars, entry.cost_microdollars
        );
    }
    out
}

fn csv_escape_field(field: &str) -> String {
    if field.contains([',', '"', '\r', '\n']) {
        let mut out = String::with_capacity(field.len() + 2);
        out.push('"');
        for ch in field.chars() {
            if ch == '"' {
                out.push_str("\"\"");
            } else {
                out.push(ch);
            }
        }
        out.push('"');
        out
    } else {
        field.to_owned()
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AddCreditsRequest {
    #[serde(default)]
    amount_microdollars: Option<i64>,
    #[serde(default)]
    amount_usd: Option<f64>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    reference_id: Option<String>,
}

async fn add_credits(
    State(state): State<CloudState>,
    headers: HeaderMap,
    body: Body,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let auth = authenticate_key(&state, &headers)?;
    require_scope(&auth, "billing:write")?;
    let req: AddCreditsRequest = parse_json(&body?)?;
    let amount = match (req.amount_microdollars, req.amount_usd) {
        (Some(micro), None) => micro,
        (None, Some(usd)) => usd_to_microdollars(usd)
            .map_err(|msg| ApiError::invalid("invalid_credit_amount", msg))?,
        (Some(_), Some(_)) => {
            return Err(ApiError::invalid(
                "invalid_credit_amount",
                "provide either amount_microdollars or amount_usd, not both",
            ));
        }
        (None, None) => {
            return Err(ApiError::invalid(
                "invalid_credit_amount",
                "provide amount_microdollars or amount_usd",
            ));
        }
    };
    let result = state.store.add_credits(
        &auth.org_id,
        amount,
        req.description.as_deref().unwrap_or("Credit top-up"),
        req.reference_id.as_deref(),
    )?;
    state.emit_event(
        &auth.org_id,
        "billing.topup",
        Some(&result.entry.id),
        json!({
            "entry_id": result.entry.id,
            "amount_microdollars": amount,
            "balance_microdollars": result.balance_microdollars,
            "description": result.entry.description,
        }),
    );
    Ok((StatusCode::CREATED, Json(json!(result))))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MeterUsageRequest {
    #[serde(default)]
    org_id: Option<String>,
    #[serde(default)]
    sandbox_id: Option<String>,
    #[serde(default)]
    cpus: u32,
    #[serde(default)]
    memory_mb: u32,
    #[serde(default)]
    disk_gb: u32,
    #[serde(default)]
    gpu_type: Option<String>,
    #[serde(default)]
    gpu_count: u32,
    #[serde(default)]
    egress_mb: u64,
    #[serde(default)]
    duration_secs: u64,
}

async fn record_meter(
    State(state): State<CloudState>,
    headers: HeaderMap,
    body: Body,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let caller = authenticate_node_or_key(&state, &headers, "billing:write")?;
    let req: MeterUsageRequest = parse_json(&body?)?;

    let target_org = match caller {
        Caller::InternalNode => req.org_id.ok_or_else(|| {
            ApiError::invalid(
                "missing_org_id",
                "internal node metering requests must specify org_id",
            )
        })?,
        Caller::ApiKey(auth) => {
            if let Some(requested_org) = req.org_id.as_deref() {
                let org = resolve_and_verify_org(&state, &auth, requested_org)?;
                org.id
            } else {
                auth.org_id
            }
        }
    };

    let input = UsageMeterInput {
        cpus: req.cpus,
        memory_mb: req.memory_mb,
        disk_gb: req.disk_gb,
        gpu_type: req.gpu_type,
        gpu_count: req.gpu_count,
        egress_mb: req.egress_mb,
        duration_secs: req.duration_secs,
    };
    let recorded = state
        .store
        .record_usage_meter(&target_org, req.sandbox_id.as_deref(), &input)?;
    Ok((StatusCode::CREATED, Json(json!(recorded))))
}

async fn stripe_webhook(
    State(state): State<CloudState>,
    headers: HeaderMap,
    body: Body,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let raw_body = body?;
    let (event_id, event_type, event) =
        verify_and_parse_stripe_event(&state, &headers, &raw_body)?;

    if !matches!(
        event_type.as_str(),
        "checkout.session.completed" | "payment_intent.succeeded"
    ) {
        return Ok((
            StatusCode::OK,
            Json(json!({
                "received": true,
                "ignored": true,
                "event_id": event_id,
                "event_type": event_type,
            })),
        ));
    }

    let (org_id, amount_cents, amount_microdollars) = parse_stripe_credit_payload(&event)?;
    let description = format!("Stripe {event_type} ({event_id})");
    let res = state.store.add_credits_idempotent(
        &org_id,
        amount_microdollars,
        "stripe_topup",
        &description,
        &event_id,
    )?;

    if res.duplicate {
        return Ok((
            StatusCode::OK,
            Json(json!({
                "received": true,
                "duplicate": true,
                "event_id": event_id,
                "org_id": res.org_id,
                "balance_microdollars": res.balance_microdollars,
                "balance_usd": res.balance_usd,
                "entry": res.entry,
            })),
        ));
    }

    let stripe_meta = json!({
        "event_id": event_id,
        "event_type": event_type,
        "amount_cents": amount_cents,
        "amount_microdollars": amount_microdollars,
        "balance_microdollars": res.balance_microdollars,
        "ledger_entry_id": res.entry.id,
    });
    state.audit(
        &res.org_id,
        "stripe",
        "billing.stripe_credited",
        Some(&event_id),
        &stripe_meta,
    );
    state.emit_event(
        &res.org_id,
        "billing.topup",
        Some(&res.entry.id),
        stripe_meta,
    );

    Ok((
        StatusCode::OK,
        Json(json!({
            "received": true,
            "duplicate": false,
            "event_id": event_id,
            "org_id": res.org_id,
            "amount_cents": amount_cents,
            "amount_microdollars": amount_microdollars,
            "balance_microdollars": res.balance_microdollars,
            "balance_usd": res.balance_usd,
            "entry": res.entry,
        })),
    ))
}

fn verify_and_parse_stripe_event(
    state: &CloudState,
    headers: &HeaderMap,
    raw_body: &[u8],
) -> Result<(String, String, Value), ApiError> {
    let Some(secret) = state.stripe_webhook_secret.as_deref() else {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "stripe_webhook_unconfigured",
            "Stripe webhook signing secret is not configured",
            false,
        ));
    };

    let Some(sig_header) = extract_header_str(headers, "stripe-signature") else {
        return Err(ApiError::unauthorized(
            "missing_stripe_signature",
            "missing Stripe-Signature header",
        ));
    };
    if !verify_stripe_signature(
        secret,
        raw_body,
        &sig_header,
        now_unix(),
        STRIPE_SIGNATURE_TOLERANCE_SECS,
    ) {
        return Err(ApiError::unauthorized(
            "invalid_stripe_signature",
            "Stripe-Signature verification failed or timestamp outside 5-minute tolerance",
        ));
    }

    let event: Value = parse_json(raw_body)?;
    let event_id = event
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ApiError::invalid("invalid_stripe_event", "missing Stripe event id"))?
        .to_owned();
    let event_type = event
        .get("type")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ApiError::invalid("invalid_stripe_event", "missing Stripe event type"))?
        .to_owned();

    Ok((event_id, event_type, event))
}

fn parse_stripe_credit_payload(event: &Value) -> Result<(String, i64, i64), ApiError> {
    let obj = event
        .get("data")
        .and_then(|d| d.get("object"))
        .and_then(Value::as_object)
        .ok_or_else(|| ApiError::invalid("invalid_stripe_event", "missing data.object"))?;

    let org_id = obj
        .get("metadata")
        .and_then(Value::as_object)
        .and_then(|m| m.get("org_id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            obj.get("client_reference_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .ok_or_else(|| {
            ApiError::invalid(
                "missing_org_id",
                "Stripe event must include data.object.metadata.org_id or data.object.client_reference_id",
            )
        })?
        .to_owned();

    let amount_cents = obj
        .get("amount_total")
        .and_then(Value::as_i64)
        .or_else(|| obj.get("amount_received").and_then(Value::as_i64))
        .or_else(|| obj.get("amount").and_then(Value::as_i64))
        .ok_or_else(|| {
            ApiError::invalid(
                "invalid_stripe_amount",
                "Stripe event is missing a positive integer amount in cents",
            )
        })?;
    if amount_cents <= 0 {
        return Err(ApiError::invalid(
            "invalid_stripe_amount",
            "Stripe payment amount in cents must be positive",
        ));
    }
    let amount_microdollars = amount_cents.checked_mul(10_000).ok_or_else(|| {
        ApiError::invalid(
            "invalid_stripe_amount",
            "Stripe payment amount overflows integer microdollars",
        )
    })?;
    Ok((org_id, amount_cents, amount_microdollars))
}

// ---------- Webhooks ----------

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateWebhookRequest {
    url: String,
    events: Vec<String>,
}

async fn list_webhooks(
    State(state): State<CloudState>,
    headers: HeaderMap,
    org_param: PathStr,
) -> Result<Json<Value>, ApiError> {
    let auth = authenticate_key(&state, &headers)?;
    require_scope(&auth, "webhooks:read")?;
    let Path(org_ref) = org_param?;
    let org = resolve_and_verify_org(&state, &auth, &org_ref)?;
    let webhooks = state.store.list_webhooks(&org.id)?;
    Ok(Json(json!({ "org_id": org.id, "webhooks": webhooks })))
}

async fn create_webhook(
    State(state): State<CloudState>,
    headers: HeaderMap,
    org_param: PathStr,
    body: Body,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let auth = authenticate_key(&state, &headers)?;
    require_scope(&auth, "webhooks:write")?;
    let Path(org_ref) = org_param?;
    let org = resolve_and_verify_org(&state, &auth, &org_ref)?;
    let req: CreateWebhookRequest = parse_json(&body?)?;
    let created = state.store.create_webhook(&org.id, &req.url, &req.events)?;
    Ok((StatusCode::CREATED, Json(json!(created))))
}

#[derive(Default, Deserialize)]
struct DeleteWebhookQuery {
    #[serde(default)]
    id: Option<String>,
}

async fn delete_webhook_by_query(
    State(state): State<CloudState>,
    headers: HeaderMap,
    org_param: PathStr,
    query: Result<Query<DeleteWebhookQuery>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let auth = authenticate_key(&state, &headers)?;
    require_scope(&auth, "webhooks:write")?;
    let Path(org_ref) = org_param?;
    let org = resolve_and_verify_org(&state, &auth, &org_ref)?;
    let Query(q) = query?;
    let webhook_id = q.id.ok_or_else(|| {
        ApiError::invalid(
            "missing_webhook_id",
            "specify '?id=...' or DELETE /v1/orgs/{org}/webhooks/{id}",
        )
    })?;
    let deleted = state.store.delete_webhook(&org.id, &webhook_id)?;
    Ok(Json(json!({ "id": deleted, "deleted": true })))
}

async fn delete_webhook_by_path(
    State(state): State<CloudState>,
    headers: HeaderMap,
    params: PathPair,
) -> Result<Json<Value>, ApiError> {
    let auth = authenticate_key(&state, &headers)?;
    require_scope(&auth, "webhooks:write")?;
    let Path((org_ref, webhook_id)) = params?;
    let org = resolve_and_verify_org(&state, &auth, &org_ref)?;
    let deleted = state.store.delete_webhook(&org.id, &webhook_id)?;
    Ok(Json(json!({ "id": deleted, "deleted": true })))
}

#[derive(Default, Deserialize)]
struct LimitQuery {
    #[serde(default)]
    limit: Option<u32>,
}

async fn list_webhook_deliveries(
    State(state): State<CloudState>,
    headers: HeaderMap,
    params: PathPair,
    query: Result<Query<LimitQuery>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let auth = authenticate_key(&state, &headers)?;
    require_scope(&auth, "webhooks:read")?;
    let Path((org_ref, webhook_id)) = params?;
    let org = resolve_and_verify_org(&state, &auth, &org_ref)?;
    let Query(q) = query?;
    let deliveries =
        state
            .store
            .list_webhook_deliveries(&org.id, &webhook_id, q.limit.unwrap_or(100))?;
    Ok(Json(json!({
        "org_id": org.id,
        "webhook_id": webhook_id,
        "deliveries": deliveries,
    })))
}

// ---------- Team Memberships & Immutable Audit Log ----------

async fn list_org_members(
    State(state): State<CloudState>,
    headers: HeaderMap,
    org_param: PathStr,
) -> Result<Json<Value>, ApiError> {
    let auth = authenticate_key(&state, &headers)?;
    require_any_scope(&auth, &["orgs:read", "members:read"])?;
    let Path(org_ref) = org_param?;
    let org = resolve_and_verify_org(&state, &auth, &org_ref)?;
    let members = state.store.list_org_members(&org.id)?;
    Ok(Json(json!({ "org_id": org.id, "members": members })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UpsertMemberRequest {
    #[serde(default)]
    user_id: Option<String>,
    #[serde(default)]
    email: Option<String>,
    #[serde(default)]
    name: Option<String>,
    role: MemberRole,
}

async fn upsert_org_member(
    State(state): State<CloudState>,
    headers: HeaderMap,
    org_param: PathStr,
    body: Body,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let auth = authenticate_key(&state, &headers)?;
    require_any_scope(&auth, &["orgs:write", "members:write"])?;
    let Path(org_ref) = org_param?;
    let org = resolve_and_verify_org(&state, &auth, &org_ref)?;

    let caller_role = match auth.user_id.as_deref() {
        Some(uid) => state.store.get_member_role(&org.id, uid)?,
        None => None,
    };
    if !matches!(caller_role, Some(MemberRole::Owner | MemberRole::Admin)) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "insufficient_role",
            "only organization owners and admins can add or update members",
            false,
        ));
    }

    let req: UpsertMemberRequest = parse_json(&body?)?;
    if caller_role == Some(MemberRole::Admin) && req.role == MemberRole::Owner {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "insufficient_role",
            "only organization owners can assign the owner role",
            false,
        ));
    }

    let upserted = state.store.upsert_org_member(
        &org.id,
        req.user_id.as_deref(),
        req.email.as_deref(),
        req.name.as_deref(),
        req.role,
    )?;

    state.audit(
        &org.id,
        auth.actor(),
        "member.updated",
        Some(&upserted.member.user_id),
        &json!({
            "email": upserted.member.email,
            "role": upserted.member.role.as_str(),
            "previous_role": upserted.previous_role.map(MemberRole::as_str),
            "created": upserted.created,
        }),
    );

    let status = if upserted.created {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };
    Ok((status, Json(json!(upserted.member))))
}

#[derive(Default, Deserialize)]
struct AuditLogsQuery {
    #[serde(default)]
    action: Option<String>,
    #[serde(default)]
    limit: Option<u32>,
}

async fn list_audit_logs(
    State(state): State<CloudState>,
    headers: HeaderMap,
    org_param: PathStr,
    query: Result<Query<AuditLogsQuery>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let auth = authenticate_key(&state, &headers)?;
    require_any_scope(&auth, &["audit:read", "orgs:read"])?;
    let Path(org_ref) = org_param?;
    let org = resolve_and_verify_org(&state, &auth, &org_ref)?;
    let Query(q) = query?;
    let logs = state.store.list_audit_logs(
        &org.id,
        q.action.as_deref(),
        q.limit.unwrap_or(100),
    )?;
    Ok(Json(json!({ "org_id": org.id, "audit_logs": logs })))
}

// ---------- Live Multi-Node Sandbox Gateway Proxy ----------

fn parse_optional_json_object(body: &[u8]) -> Result<Map<String, Value>, ApiError> {
    if body.trim_ascii().is_empty() {
        return Ok(Map::new());
    }
    let parsed: Value = parse_json(body)?;
    parsed.as_object().cloned().ok_or_else(|| {
        ApiError::invalid("invalid_json", "request body must be a JSON object")
    })
}

fn optional_u32_field(obj: &Map<String, Value>, key: &str) -> Result<Option<u32>, ApiError> {
    let Some(val) = obj.get(key) else {
        return Ok(None);
    };
    if val.is_null() {
        return Ok(None);
    }
    let raw = val.as_u64().ok_or_else(|| {
        ApiError::invalid("invalid_field", format!("field '{key}' must be a non-negative integer"))
    })?;
    let parsed = u32::try_from(raw).map_err(|_| {
        ApiError::invalid("invalid_field", format!("field '{key}' exceeds u32 range"))
    })?;
    Ok(Some(parsed))
}

fn optional_string_field(obj: &Map<String, Value>, key: &str) -> Result<Option<String>, ApiError> {
    let Some(val) = obj.get(key) else {
        return Ok(None);
    };
    if val.is_null() {
        return Ok(None);
    }
    val.as_str()
        .map(str::to_owned)
        .ok_or_else(|| ApiError::invalid("invalid_field", format!("field '{key}' must be a string")))
        .map(Some)
}

fn extract_header_str(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn path_with_query(path: &str, uri: &Uri) -> String {
    match uri.query() {
        Some(q) if !q.is_empty() => format!("{path}?{q}"),
        _ => path.to_owned(),
    }
}

fn enrich_sandbox_json(value: &mut Value, node_id: &str, region: &str, org_id: &str) {
    if let Some(obj) = value.as_object_mut() {
        obj.entry("node_id".to_owned())
            .or_insert_with(|| Value::String(node_id.to_owned()));
        obj.entry("region".to_owned())
            .or_insert_with(|| Value::String(region.to_owned()));
        obj.entry("org_id".to_owned())
            .or_insert_with(|| Value::String(org_id.to_owned()));
    }
}

fn parse_create_schedule_input(
    obj: &Map<String, Value>,
    heartbeat_ttl_secs: i64,
) -> Result<ScheduleSandboxInput, ApiError> {
    let strict_region = match obj.get("strict_region") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => {
            return Err(ApiError::invalid(
                "invalid_field",
                "field 'strict_region' must be a boolean",
            ));
        }
    };
    let snapshot_id = match optional_string_field(obj, "snapshot")? {
        Some(s) => Some(s),
        None => optional_string_field(obj, "snapshot_id")?,
    };
    let disk_gb = match optional_u32_field(obj, "disk_gb")? {
        Some(gb) => gb,
        None => match optional_u32_field(obj, "disk_mb")? {
            Some(mb) => mb.div_ceil(1_024).max(1),
            None => default_disk_gb(),
        },
    };
    Ok(ScheduleSandboxInput {
        name: optional_string_field(obj, "name")?,
        region: optional_string_field(obj, "region")?,
        strict_region,
        cpus: optional_u32_field(obj, "cpus")?.unwrap_or_else(default_cpus),
        memory_mb: optional_u32_field(obj, "memory_mb")?.unwrap_or_else(default_memory_mb),
        disk_gb,
        gpu_type: optional_string_field(obj, "gpu_type")?,
        gpu_count: optional_u32_field(obj, "gpu_count")?.unwrap_or(0),
        snapshot_id,
        fork_from_sandbox_id: optional_string_field(obj, "fork_from_sandbox_id")?,
        dry_run: false,
        heartbeat_ttl_secs,
    })
}

fn resolve_sandbox_template(
    state: &CloudState,
    org_id: &str,
    raw_obj: &Map<String, Value>,
) -> Result<Option<SandboxTemplate>, ApiError> {
    let template_id = optional_string_field(raw_obj, "template_id")?
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let template_name = optional_string_field(raw_obj, "template")?
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());

    match (template_id, template_name) {
        (Some(id), Some(name)) => {
            let tpl = state.store.get_template(org_id, &id)?;
            if tpl.name != name && tpl.id != name {
                return Err(ApiError::invalid(
                    "conflicting_template_selector",
                    format!(
                        "template_id '{id}' refers to '{}', which does not match template '{name}'",
                        tpl.name
                    ),
                ));
            }
            Ok(Some(tpl))
        }
        (Some(id), None) => Ok(Some(state.store.get_template(org_id, &id)?)),
        (None, Some(name)) => Ok(Some(state.store.get_template_by_name_or_id(org_id, &name)?)),
        (None, None) => Ok(None),
    }
}

fn merge_template_defaults(
    raw_obj: &Map<String, Value>,
    tpl: &SandboxTemplate,
) -> Result<Map<String, Value>, ApiError> {
    let mut merged = raw_obj.clone();
    let is_unset = |map: &Map<String, Value>, key: &str| {
        map.get(key).is_none_or(Value::is_null)
    };

    if is_unset(&merged, "image")
        && let Some(ref img) = tpl.image
    {
        merged.insert("image".into(), Value::String(img.clone()));
    }
    if is_unset(&merged, "cpus") {
        merged.insert("cpus".into(), json!(tpl.cpus));
    }
    if is_unset(&merged, "memory_mb") {
        merged.insert("memory_mb".into(), json!(tpl.memory_mb));
    }
    if is_unset(&merged, "disk_mb") {
        merged.insert("disk_mb".into(), json!(tpl.disk_mb));
    }
    if is_unset(&merged, "timeout_minutes")
        && let Some(mins) = tpl.timeout_minutes
    {
        merged.insert("timeout_minutes".into(), json!(mins));
    }
    if is_unset(&merged, "auto_suspend_seconds")
        && let Some(secs) = tpl.auto_suspend_seconds
    {
        merged.insert("auto_suspend_seconds".into(), json!(secs));
    }
    if is_unset(&merged, "internet") {
        merged.insert("internet".into(), Value::Bool(tpl.internet));
    }
    let internet_enabled = merged
        .get("internet")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if is_unset(&merged, "allow_hosts") && !internet_enabled && !tpl.allow_hosts.is_empty() {
        merged.insert("allow_hosts".into(), json!(tpl.allow_hosts));
    }
    if is_unset(&merged, "blood_browser") {
        merged.insert("blood_browser".into(), Value::Bool(tpl.blood_browser));
    }

    match raw_obj.get("env") {
        None | Some(Value::Null) => {
            if !tpl.env.is_empty() {
                merged.insert("env".into(), json!(tpl.env));
            }
        }
        Some(Value::Object(req_env)) => {
            let mut combined = Map::new();
            for (k, v) in &tpl.env {
                combined.insert(k.clone(), Value::String(v.clone()));
            }
            for (k, v) in req_env {
                combined.insert(k.clone(), v.clone());
            }
            merged.insert("env".into(), Value::Object(combined));
        }
        Some(_) => {
            return Err(ApiError::invalid(
                "invalid_field",
                "field 'env' must be a JSON object",
            ));
        }
    }

    Ok(merged)
}

fn index_input_from_created(
    response_json: &Value,
    org_id: &str,
    node_id: &str,
    sched: &ScheduleSandboxInput,
) -> Result<IndexSandboxInput, ApiError> {
    let sandbox_id = response_json
        .get("id")
        .or_else(|| response_json.get("sandbox_id"))
        .and_then(Value::as_str)
        .map_or_else(
            || generate_id("sbx").map_err(StoreError::from),
            |s| Ok(s.to_owned()),
        )?;
    let name = response_json
        .get("name")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| sched.name.clone())
        .unwrap_or_else(|| sandbox_id.clone());
    let state = response_json
        .get("state")
        .and_then(Value::as_str)
        .unwrap_or("running")
        .to_owned();
    let cpus = response_json
        .get("cpus")
        .and_then(Value::as_u64)
        .and_then(|v| u32::try_from(v).ok())
        .unwrap_or(sched.cpus);
    let memory_mb = response_json
        .get("memory_mb")
        .and_then(Value::as_u64)
        .and_then(|v| u32::try_from(v).ok())
        .unwrap_or(sched.memory_mb);
    let disk_gb = response_json
        .get("disk_gb")
        .and_then(Value::as_u64)
        .and_then(|v| u32::try_from(v).ok())
        .unwrap_or(sched.disk_gb);
    let gpu_count = if sched.gpu_type.is_some() && sched.gpu_count == 0 {
        1
    } else {
        sched.gpu_count
    };
    Ok(IndexSandboxInput {
        sandbox_id,
        org_id: org_id.to_owned(),
        node_id: node_id.to_owned(),
        name,
        state,
        cpus,
        memory_mb,
        disk_gb,
        gpu_type: sched.gpu_type.clone(),
        gpu_count,
    })
}

async fn create_sandbox(
    State(state): State<CloudState>,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, ApiError> {
    let auth = authenticate_key(&state, &headers)?;
    require_scope(&auth, "machines:write")?;

    let raw_bytes = body?;
    let raw_obj = parse_optional_json_object(&raw_bytes)?;
    let template = resolve_sandbox_template(&state, &auth.org_id, &raw_obj)?;
    let effective_obj = match template.as_ref() {
        Some(tpl) => merge_template_defaults(&raw_obj, tpl)?,
        None => raw_obj,
    };
    let sched_input = parse_create_schedule_input(&effective_obj, state.heartbeat_ttl_secs)?;
    let (decision, per_node_token) =
        state
            .store
            .select_node_for_sandbox(&auth.org_id, &sched_input, state.credits_enabled)?;

    let forwarded_bytes = serde_json::to_vec(&build_node_create_payload(&effective_obj))
        .map_err(|err| ApiError::invalid("invalid_json", err.to_string()))?;

    let mut extra_headers = Vec::new();
    if let Some(idem) = extract_header_str(&headers, "idempotency-key") {
        extra_headers.push(("Idempotency-Key".into(), idem));
    }

    let upstream = state
        .proxy
        .forward(ProxyRequest {
            method: ProxyMethod::Post,
            node_url: decision.node_url.clone(),
            path_and_query: "/v1/sandboxes".into(),
            bearer_token: state.resolve_node_bearer(per_node_token),
            content_type: Some("application/json".into()),
            extra_headers,
            body: forwarded_bytes,
        })
        .await?;

    if !upstream.is_success() {
        return Ok(upstream.into_axum_response());
    }

    let mut response_json = upstream.json_body().unwrap_or_else(|| json!({}));
    let idx = index_input_from_created(
        &response_json,
        &auth.org_id,
        &decision.node_id,
        &sched_input,
    )?;
    state.store.index_sandbox(&idx)?;
    enrich_sandbox_json(&mut response_json, &decision.node_id, &decision.region, &auth.org_id);
    if let Some(obj) = response_json.as_object_mut() {
        if let Some(tpl) = template.as_ref() {
            obj.entry("template_id".to_owned())
                .or_insert_with(|| Value::String(tpl.id.clone()));
        }
        for key in ["disk_mb", "auto_suspend_seconds", "blood_browser", "env"] {
            if let Some(val) = effective_obj.get(key)
                && !val.is_null()
            {
                obj.entry(key.to_owned()).or_insert_with(|| val.clone());
            }
        }
    }

    let created_meta = json!({
        "node_id": decision.node_id,
        "region": decision.region,
        "name": idx.name,
        "cpus": idx.cpus,
        "memory_mb": idx.memory_mb,
        "disk_gb": idx.disk_gb,
        "template_id": template.as_ref().map(|t| t.id.as_str()),
    });
    state.audit(
        &auth.org_id,
        auth.actor(),
        "sandbox.created",
        Some(&idx.sandbox_id),
        &created_meta,
    );

    state.emit_event(
        &auth.org_id,
        "sandbox.created",
        Some(&idx.sandbox_id),
        created_meta,
    );

    state.emit_webhook(
        &auth.org_id,
        "sandbox.created",
        &json!({
            "sandbox_id": idx.sandbox_id,
            "node_id": decision.node_id,
            "region": decision.region,
            "name": idx.name,
            "state": idx.state,
            "sandbox": response_json,
        }),
    );

    Ok((StatusCode::CREATED, Json(response_json)).into_response())
}

async fn list_sandboxes(
    State(state): State<CloudState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let auth = authenticate_key(&state, &headers)?;
    require_scope(&auth, "machines:read")?;
    let sandboxes = state.store.list_sandboxes(&auth.org_id)?;
    Ok(Json(json!({ "sandboxes": sandboxes })))
}

async fn get_sandbox(
    State(state): State<CloudState>,
    headers: HeaderMap,
    id: PathStr,
    uri: Uri,
) -> Result<Response, ApiError> {
    let auth = authenticate_key(&state, &headers)?;
    require_scope(&auth, "machines:read")?;
    let Path(sandbox_id) = id?;
    let route = state.store.get_sandbox_route(&auth.org_id, &sandbox_id)?;

    let upstream = state
        .proxy
        .forward(ProxyRequest {
            method: ProxyMethod::Get,
            node_url: route.node.url.clone(),
            path_and_query: path_with_query(&format!("/v1/sandboxes/{sandbox_id}"), &uri),
            bearer_token: state.resolve_node_bearer(route.node_bearer_token),
            content_type: None,
            extra_headers: Vec::new(),
            body: Vec::new(),
        })
        .await?;

    if upstream.is_success()
        && let Some(mut json_val) = upstream.json_body()
    {
        if let Some(live_state) = json_val.get("state").and_then(Value::as_str)
            && live_state != route.sandbox.state
        {
            let _ = state.store.transition_sandbox_state(
                &auth.org_id,
                &sandbox_id,
                live_state,
                false,
            );
        }
        enrich_sandbox_json(&mut json_val, &route.node.id, &route.node.region, &auth.org_id);
        let status = StatusCode::from_u16(upstream.status).unwrap_or(StatusCode::OK);
        return Ok((status, Json(json_val)).into_response());
    }

    Ok(upstream.into_axum_response())
}

async fn delete_sandbox(
    State(state): State<CloudState>,
    headers: HeaderMap,
    id: PathStr,
    uri: Uri,
) -> Result<Response, ApiError> {
    let auth = authenticate_key(&state, &headers)?;
    require_scope(&auth, "machines:delete")?;
    let Path(sandbox_id) = id?;
    let route = state.store.get_sandbox_route(&auth.org_id, &sandbox_id)?;

    let mut extra_headers = Vec::new();
    if let Some(confirm) = extract_header_str(&headers, "x-confirm-delete") {
        let matches = confirm == route.sandbox.sandbox_id
            || (!route.sandbox.name.is_empty() && confirm == route.sandbox.name);
        if !matches {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "delete_confirmation_required",
                "X-Confirm-Delete must match the sandbox ID or exact name",
                false,
            ));
        }
        extra_headers.push(("X-Confirm-Delete".into(), confirm));
    }

    let upstream = state
        .proxy
        .forward(ProxyRequest {
            method: ProxyMethod::Delete,
            node_url: route.node.url.clone(),
            path_and_query: path_with_query(&format!("/v1/sandboxes/{sandbox_id}"), &uri),
            bearer_token: state.resolve_node_bearer(route.node_bearer_token),
            content_type: None,
            extra_headers,
            body: Vec::new(),
        })
        .await?;

    if upstream.is_success() {
        let metered = state.store.transition_sandbox_state(
            &auth.org_id,
            &sandbox_id,
            "deleted",
            true,
        )?;
        let deleted_meta = json!({
            "node_id": route.node.id,
            "name": route.sandbox.name,
            "metered_cost_microdollars": metered.as_ref().map(|m| m.breakdown.total_microdollars),
        });
        state.audit(
            &auth.org_id,
            auth.actor(),
            "sandbox.deleted",
            Some(&sandbox_id),
            &deleted_meta,
        );
        state.emit_event(
            &auth.org_id,
            "sandbox.deleted",
            Some(&sandbox_id),
            deleted_meta,
        );
        state.emit_webhook(
            &auth.org_id,
            "sandbox.deleted",
            &json!({
                "sandbox_id": sandbox_id,
                "node_id": route.node.id,
                "name": route.sandbox.name,
            }),
        );
    }

    Ok(upstream.into_axum_response())
}

async fn exec_sandbox(
    State(state): State<CloudState>,
    headers: HeaderMap,
    id: PathStr,
    uri: Uri,
    body: Body,
) -> Result<Response, ApiError> {
    proxy_sandbox_subroute(
        &state,
        &headers,
        id,
        "machines:write",
        ProxyMethod::Post,
        "exec",
        &uri,
        body?,
    )
    .await
    .map(ProxyResponse::into_axum_response)
}

async fn pause_sandbox(
    State(state): State<CloudState>,
    headers: HeaderMap,
    id: PathStr,
    uri: Uri,
    body: Body,
) -> Result<Response, ApiError> {
    let auth = authenticate_key(&state, &headers)?;
    require_scope(&auth, "machines:write")?;
    let Path(sandbox_id) = id?;
    let route = state.store.get_sandbox_route(&auth.org_id, &sandbox_id)?;
    let raw = body?;

    let upstream = state
        .proxy
        .forward(ProxyRequest {
            method: ProxyMethod::Post,
            node_url: route.node.url.clone(),
            path_and_query: path_with_query(&format!("/v1/sandboxes/{sandbox_id}/pause"), &uri),
            bearer_token: state.resolve_node_bearer(route.node_bearer_token),
            content_type: extract_header_str(&headers, "content-type"),
            extra_headers: Vec::new(),
            body: raw.to_vec(),
        })
        .await?;

    if upstream.is_success() {
        let _ = state.store.transition_sandbox_state(
            &auth.org_id,
            &sandbox_id,
            "paused",
            true,
        )?;
        state.emit_webhook(
            &auth.org_id,
            "sandbox.paused",
            &json!({
                "sandbox_id": sandbox_id,
                "node_id": route.node.id,
            }),
        );
    }

    Ok(upstream.into_axum_response())
}

async fn resume_sandbox(
    State(state): State<CloudState>,
    headers: HeaderMap,
    id: PathStr,
    uri: Uri,
    body: Body,
) -> Result<Response, ApiError> {
    let auth = authenticate_key(&state, &headers)?;
    require_scope(&auth, "machines:write")?;
    let Path(sandbox_id) = id?;
    let route = state.store.get_sandbox_route(&auth.org_id, &sandbox_id)?;
    let raw = body?;

    let upstream = state
        .proxy
        .forward(ProxyRequest {
            method: ProxyMethod::Post,
            node_url: route.node.url.clone(),
            path_and_query: path_with_query(&format!("/v1/sandboxes/{sandbox_id}/resume"), &uri),
            bearer_token: state.resolve_node_bearer(route.node_bearer_token),
            content_type: extract_header_str(&headers, "content-type"),
            extra_headers: Vec::new(),
            body: raw.to_vec(),
        })
        .await?;

    if upstream.is_success() {
        let _ = state.store.transition_sandbox_state(
            &auth.org_id,
            &sandbox_id,
            "running",
            false,
        )?;
        state.emit_webhook(
            &auth.org_id,
            "sandbox.resumed",
            &json!({
                "sandbox_id": sandbox_id,
                "node_id": route.node.id,
            }),
        );
    }

    Ok(upstream.into_axum_response())
}

async fn fork_sandbox(
    State(state): State<CloudState>,
    headers: HeaderMap,
    id: PathStr,
    uri: Uri,
    body: Body,
) -> Result<Response, ApiError> {
    let auth = authenticate_key(&state, &headers)?;
    require_scope(&auth, "machines:write")?;
    let Path(sandbox_id) = id?;
    // Same-host fork affinity: always route directly to the parent sandbox's owning node.
    let route = state.store.get_sandbox_route(&auth.org_id, &sandbox_id)?;

    let raw = body?;
    let req_obj = parse_optional_json_object(&raw)?;
    let fork_count = optional_u32_field(&req_obj, "count")?.unwrap_or(1).max(1);
    state.store.check_fork_quota(
        &auth.org_id,
        &route.sandbox,
        fork_count,
        state.credits_enabled,
    )?;

    let upstream = state
        .proxy
        .forward(ProxyRequest {
            method: ProxyMethod::Post,
            node_url: route.node.url.clone(),
            path_and_query: path_with_query(&format!("/v1/sandboxes/{sandbox_id}/fork"), &uri),
            bearer_token: state.resolve_node_bearer(route.node_bearer_token),
            content_type: extract_header_str(&headers, "content-type")
                .or_else(|| Some("application/json".into())),
            extra_headers: Vec::new(),
            body: raw.to_vec(),
        })
        .await?;

    if !upstream.is_success() {
        return Ok(upstream.into_axum_response());
    }

    let status = StatusCode::from_u16(upstream.status).unwrap_or(StatusCode::CREATED);
    let Some(mut response_json) = upstream.json_body() else {
        return Ok(upstream.into_axum_response());
    };

    let forked_ids = index_forked_children(
        &state.store,
        &mut response_json,
        &auth.org_id,
        &route.node.id,
        &route.node.region,
        &route.sandbox,
    )?;

    let fork_meta = json!({
        "parent_sandbox_id": sandbox_id,
        "node_id": route.node.id,
        "region": route.node.region,
        "forked_ids": forked_ids,
    });
    state.audit(
        &auth.org_id,
        auth.actor(),
        "sandbox.forked",
        Some(&sandbox_id),
        &fork_meta,
    );
    state.emit_event(&auth.org_id, "sandbox.forked", Some(&sandbox_id), fork_meta.clone());
    state.emit_webhook(&auth.org_id, "sandbox.forked", &fork_meta);

    Ok((status, Json(response_json)).into_response())
}

fn index_forked_children(
    store: &Store,
    response_json: &mut Value,
    org_id: &str,
    node_id: &str,
    region: &str,
    parent: &crate::store::IndexedSandbox,
) -> Result<Vec<String>, ApiError> {
    let mut forked_ids = Vec::new();
    let mut index_one = |item: &mut Value| -> Result<(), ApiError> {
        let child_id = item
            .get("id")
            .or_else(|| item.get("sandbox_id"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        let Some(child_id) = child_id else {
            return Ok(());
        };
        let child_name = item
            .get("name")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(&child_id)
            .to_owned();
        let child_state = item
            .get("state")
            .and_then(Value::as_str)
            .unwrap_or("running")
            .to_owned();
        let child_cpus = item
            .get("cpus")
            .and_then(Value::as_u64)
            .and_then(|v| u32::try_from(v).ok())
            .unwrap_or(parent.cpus);
        let child_mem = item
            .get("memory_mb")
            .and_then(Value::as_u64)
            .and_then(|v| u32::try_from(v).ok())
            .unwrap_or(parent.memory_mb);

        store.index_sandbox(&IndexSandboxInput {
            sandbox_id: child_id.clone(),
            org_id: org_id.to_owned(),
            node_id: node_id.to_owned(),
            name: child_name,
            state: child_state,
            cpus: child_cpus,
            memory_mb: child_mem,
            disk_gb: parent.disk_gb,
            gpu_type: parent.gpu_type.clone(),
            gpu_count: parent.gpu_count,
        })?;
        enrich_sandbox_json(item, node_id, region, org_id);
        forked_ids.push(child_id);
        Ok(())
    };

    if let Some(arr) = response_json.as_array_mut() {
        for item in arr {
            index_one(item)?;
        }
    } else if let Some(arr) = response_json.get_mut("forks").and_then(Value::as_array_mut) {
        for item in arr {
            index_one(item)?;
        }
    } else if let Some(arr) = response_json
        .get_mut("sandboxes")
        .and_then(Value::as_array_mut)
    {
        for item in arr {
            index_one(item)?;
        }
    } else {
        index_one(response_json)?;
    }

    Ok(forked_ids)
}

async fn snapshot_sandbox(
    State(state): State<CloudState>,
    headers: HeaderMap,
    id: PathStr,
    uri: Uri,
    body: Body,
) -> Result<Response, ApiError> {
    let auth = authenticate_key(&state, &headers)?;
    require_scope(&auth, "machines:write")?;
    let Path(sandbox_id) = id?;
    let route = state.store.get_sandbox_route(&auth.org_id, &sandbox_id)?;
    let raw = body?;

    let upstream = state
        .proxy
        .forward(ProxyRequest {
            method: ProxyMethod::Post,
            node_url: route.node.url.clone(),
            path_and_query: path_with_query(&format!("/v1/sandboxes/{sandbox_id}/snapshot"), &uri),
            bearer_token: state.resolve_node_bearer(route.node_bearer_token),
            content_type: extract_header_str(&headers, "content-type"),
            extra_headers: Vec::new(),
            body: raw.to_vec(),
        })
        .await?;

    if upstream.is_success()
        && let Some(snap_json) = upstream.json_body()
        && let Some(snap_id) = snap_json.get("id").and_then(Value::as_str)
    {
        let _ = state.store.add_node_snapshot(&route.node.id, snap_id);
        state.emit_webhook(
            &auth.org_id,
            "sandbox.snapshot_created",
            &json!({
                "sandbox_id": sandbox_id,
                "snapshot_id": snap_id,
                "node_id": route.node.id,
            }),
        );
    }

    Ok(upstream.into_axum_response())
}

async fn resize_sandbox(
    State(state): State<CloudState>,
    headers: HeaderMap,
    id: PathStr,
    uri: Uri,
    body: Body,
) -> Result<Response, ApiError> {
    let auth = authenticate_key(&state, &headers)?;
    require_scope(&auth, "machines:write")?;
    let Path(sandbox_id) = id?;
    let route = state.store.get_sandbox_route(&auth.org_id, &sandbox_id)?;
    let raw = body?;

    let req_obj = parse_optional_json_object(&raw)?;
    let req_cpus = optional_u32_field(&req_obj, "cpus")?;
    let req_mem = optional_u32_field(&req_obj, "memory_mb")?;
    state
        .store
        .check_resize_quota(&auth.org_id, req_cpus, req_mem)?;

    let upstream = state
        .proxy
        .forward(ProxyRequest {
            method: ProxyMethod::Post,
            node_url: route.node.url.clone(),
            path_and_query: path_with_query(&format!("/v1/sandboxes/{sandbox_id}/resize"), &uri),
            bearer_token: state.resolve_node_bearer(route.node_bearer_token),
            content_type: extract_header_str(&headers, "content-type")
                .or_else(|| Some("application/json".into())),
            extra_headers: Vec::new(),
            body: raw.to_vec(),
        })
        .await?;

    if upstream.is_success() {
        let json_val = upstream.json_body();
        let new_cpus = json_val
            .as_ref()
            .and_then(|v| v.get("cpus"))
            .and_then(Value::as_u64)
            .and_then(|v| u32::try_from(v).ok())
            .or(req_cpus)
            .unwrap_or(route.sandbox.cpus);
        let new_mem = json_val
            .as_ref()
            .and_then(|v| v.get("memory_mb"))
            .and_then(Value::as_u64)
            .and_then(|v| u32::try_from(v).ok())
            .or(req_mem)
            .unwrap_or(route.sandbox.memory_mb);
        let _ = state
            .store
            .update_sandbox_resources(&auth.org_id, &sandbox_id, new_cpus, new_mem);
        state.emit_webhook(
            &auth.org_id,
            "sandbox.resized",
            &json!({
                "sandbox_id": sandbox_id,
                "node_id": route.node.id,
                "cpus": new_cpus,
                "memory_mb": new_mem,
            }),
        );
    }

    Ok(upstream.into_axum_response())
}

async fn restore_sandbox(
    State(state): State<CloudState>,
    headers: HeaderMap,
    id: PathStr,
    uri: Uri,
    body: Body,
) -> Result<Response, ApiError> {
    let auth = authenticate_key(&state, &headers)?;
    require_scope(&auth, "machines:write")?;
    let Path(sandbox_id) = id?;
    let route = state.store.get_sandbox_route(&auth.org_id, &sandbox_id)?;
    let raw = body?;

    let upstream = state
        .proxy
        .forward(ProxyRequest {
            method: ProxyMethod::Post,
            node_url: route.node.url.clone(),
            path_and_query: path_with_query(&format!("/v1/sandboxes/{sandbox_id}/restore"), &uri),
            bearer_token: state.resolve_node_bearer(route.node_bearer_token),
            content_type: extract_header_str(&headers, "content-type")
                .or_else(|| Some("application/json".into())),
            extra_headers: Vec::new(),
            body: raw.to_vec(),
        })
        .await?;

    if upstream.is_success() {
        let next_state = upstream
            .json_body()
            .and_then(|v| v.get("state").and_then(Value::as_str).map(str::to_owned))
            .unwrap_or_else(|| "running".into());
        let _ = state.store.transition_sandbox_state(
            &auth.org_id,
            &sandbox_id,
            &next_state,
            false,
        );
        state.emit_webhook(
            &auth.org_id,
            "sandbox.restored",
            &json!({
                "sandbox_id": sandbox_id,
                "node_id": route.node.id,
                "state": next_state,
            }),
        );
    }

    Ok(upstream.into_axum_response())
}

async fn extend_sandbox(
    State(state): State<CloudState>,
    headers: HeaderMap,
    id: PathStr,
    uri: Uri,
    body: Body,
) -> Result<Response, ApiError> {
    proxy_sandbox_subroute(
        &state,
        &headers,
        id,
        "machines:write",
        ProxyMethod::Post,
        "extend",
        &uri,
        body?,
    )
    .await
    .map(ProxyResponse::into_axum_response)
}

async fn auto_suspend_sandbox(
    State(state): State<CloudState>,
    headers: HeaderMap,
    id: PathStr,
    uri: Uri,
    body: Body,
) -> Result<Response, ApiError> {
    proxy_sandbox_subroute(
        &state,
        &headers,
        id,
        "machines:write",
        ProxyMethod::Post,
        "auto-suspend",
        &uri,
        body?,
    )
    .await
    .map(ProxyResponse::into_axum_response)
}

async fn post_sandbox_archive(
    State(state): State<CloudState>,
    headers: HeaderMap,
    id: PathStr,
    uri: Uri,
    body: Body,
) -> Result<Response, ApiError> {
    let auth = authenticate_key(&state, &headers)?;
    require_scope(&auth, "machines:write")?;
    let Path(sandbox_id) = id?;
    let route = state.store.get_sandbox_route(&auth.org_id, &sandbox_id)?;
    let raw = body?;
    let mut extra_headers = Vec::new();
    if let Some(accept) = extract_header_str(&headers, "accept") {
        extra_headers.push(("Accept".into(), accept));
    }
    let upstream = state
        .proxy
        .forward(ProxyRequest {
            method: ProxyMethod::Post,
            node_url: route.node.url,
            path_and_query: path_with_query(&format!("/v1/sandboxes/{sandbox_id}/archive"), &uri),
            bearer_token: state.resolve_node_bearer(route.node_bearer_token),
            content_type: extract_header_str(&headers, "content-type"),
            extra_headers,
            body: raw.to_vec(),
        })
        .await?;
    Ok(upstream.into_axum_response())
}

async fn get_sandbox_archive(
    State(state): State<CloudState>,
    headers: HeaderMap,
    id: PathStr,
    uri: Uri,
) -> Result<Response, ApiError> {
    let auth = authenticate_key(&state, &headers)?;
    require_scope(&auth, "machines:read")?;
    let Path(sandbox_id) = id?;
    let route = state.store.get_sandbox_route(&auth.org_id, &sandbox_id)?;
    let mut extra_headers = Vec::new();
    if let Some(accept) = extract_header_str(&headers, "accept") {
        extra_headers.push(("Accept".into(), accept));
    }
    let upstream = state
        .proxy
        .forward(ProxyRequest {
            method: ProxyMethod::Get,
            node_url: route.node.url,
            path_and_query: path_with_query(&format!("/v1/sandboxes/{sandbox_id}/archive"), &uri),
            bearer_token: state.resolve_node_bearer(route.node_bearer_token),
            content_type: None,
            extra_headers,
            body: Vec::new(),
        })
        .await?;
    Ok(upstream.into_axum_response())
}

async fn get_sandbox_stats(
    State(state): State<CloudState>,
    headers: HeaderMap,
    id: PathStr,
    uri: Uri,
) -> Result<Response, ApiError> {
    proxy_sandbox_subroute(
        &state,
        &headers,
        id,
        "machines:read",
        ProxyMethod::Get,
        "stats",
        &uri,
        Bytes::new(),
    )
    .await
    .map(ProxyResponse::into_axum_response)
}

async fn get_sandbox_files(
    State(state): State<CloudState>,
    headers: HeaderMap,
    id: PathStr,
    uri: Uri,
) -> Result<Response, ApiError> {
    proxy_sandbox_subroute(
        &state,
        &headers,
        id,
        "machines:read",
        ProxyMethod::Get,
        "files",
        &uri,
        Bytes::new(),
    )
    .await
    .map(ProxyResponse::into_axum_response)
}

async fn put_sandbox_files(
    State(state): State<CloudState>,
    headers: HeaderMap,
    id: PathStr,
    uri: Uri,
    body: Body,
) -> Result<Response, ApiError> {
    proxy_sandbox_subroute(
        &state,
        &headers,
        id,
        "machines:write",
        ProxyMethod::Put,
        "files",
        &uri,
        body?,
    )
    .await
    .map(ProxyResponse::into_axum_response)
}

async fn delete_sandbox_files(
    State(state): State<CloudState>,
    headers: HeaderMap,
    id: PathStr,
    uri: Uri,
) -> Result<Response, ApiError> {
    proxy_sandbox_subroute(
        &state,
        &headers,
        id,
        "machines:write",
        ProxyMethod::Delete,
        "files",
        &uri,
        Bytes::new(),
    )
    .await
    .map(ProxyResponse::into_axum_response)
}

async fn get_sandbox_file_content(
    State(state): State<CloudState>,
    headers: HeaderMap,
    id: PathStr,
    uri: Uri,
) -> Result<Response, ApiError> {
    proxy_sandbox_subroute(
        &state,
        &headers,
        id,
        "machines:read",
        ProxyMethod::Get,
        "files/content",
        &uri,
        Bytes::new(),
    )
    .await
    .map(ProxyResponse::into_axum_response)
}

async fn put_sandbox_file_content(
    State(state): State<CloudState>,
    headers: HeaderMap,
    id: PathStr,
    uri: Uri,
    body: Body,
) -> Result<Response, ApiError> {
    let auth = authenticate_key(&state, &headers)?;
    require_scope(&auth, "machines:write")?;
    let Path(sandbox_id) = id?;
    let route = state.store.get_sandbox_route(&auth.org_id, &sandbox_id)?;
    let raw = body?;
    let content_type = extract_header_str(&headers, "content-type")
        .or_else(|| Some("application/octet-stream".into()));
    let upstream = state
        .proxy
        .forward(ProxyRequest {
            method: ProxyMethod::Put,
            node_url: route.node.url,
            path_and_query: path_with_query(
                &format!("/v1/sandboxes/{sandbox_id}/files/content"),
                &uri,
            ),
            bearer_token: state.resolve_node_bearer(route.node_bearer_token),
            content_type,
            extra_headers: Vec::new(),
            body: raw.to_vec(),
        })
        .await?;
    Ok(upstream.into_axum_response())
}

async fn list_sandbox_files(
    State(state): State<CloudState>,
    headers: HeaderMap,
    id: PathStr,
    uri: Uri,
) -> Result<Response, ApiError> {
    proxy_sandbox_subroute(
        &state,
        &headers,
        id,
        "machines:read",
        ProxyMethod::Get,
        "files/list",
        &uri,
        Bytes::new(),
    )
    .await
    .map(ProxyResponse::into_axum_response)
}

async fn list_sandbox_processes(
    State(state): State<CloudState>,
    headers: HeaderMap,
    id: PathStr,
    uri: Uri,
) -> Result<Response, ApiError> {
    proxy_sandbox_subroute(
        &state,
        &headers,
        id,
        "machines:read",
        ProxyMethod::Get,
        "processes",
        &uri,
        Bytes::new(),
    )
    .await
    .map(ProxyResponse::into_axum_response)
}

async fn start_sandbox_process(
    State(state): State<CloudState>,
    headers: HeaderMap,
    id: PathStr,
    uri: Uri,
    body: Body,
) -> Result<Response, ApiError> {
    proxy_sandbox_subroute(
        &state,
        &headers,
        id,
        "machines:write",
        ProxyMethod::Post,
        "processes",
        &uri,
        body?,
    )
    .await
    .map(ProxyResponse::into_axum_response)
}

async fn get_sandbox_process(
    State(state): State<CloudState>,
    headers: HeaderMap,
    params: PathPair,
    uri: Uri,
) -> Result<Response, ApiError> {
    let auth = authenticate_key(&state, &headers)?;
    require_scope(&auth, "machines:read")?;
    let Path((sandbox_id, pid)) = params?;
    let route = state.store.get_sandbox_route(&auth.org_id, &sandbox_id)?;
    let upstream = state
        .proxy
        .forward(ProxyRequest {
            method: ProxyMethod::Get,
            node_url: route.node.url,
            path_and_query: path_with_query(
                &format!("/v1/sandboxes/{sandbox_id}/processes/{pid}"),
                &uri,
            ),
            bearer_token: state.resolve_node_bearer(route.node_bearer_token),
            content_type: None,
            extra_headers: Vec::new(),
            body: Vec::new(),
        })
        .await?;
    Ok(upstream.into_axum_response())
}

async fn stop_sandbox_process(
    State(state): State<CloudState>,
    headers: HeaderMap,
    params: PathPair,
    uri: Uri,
) -> Result<Response, ApiError> {
    let auth = authenticate_key(&state, &headers)?;
    require_scope(&auth, "machines:write")?;
    let Path((sandbox_id, pid)) = params?;
    let route = state.store.get_sandbox_route(&auth.org_id, &sandbox_id)?;
    let upstream = state
        .proxy
        .forward(ProxyRequest {
            method: ProxyMethod::Post,
            node_url: route.node.url,
            path_and_query: path_with_query(
                &format!("/v1/sandboxes/{sandbox_id}/processes/{pid}/stop"),
                &uri,
            ),
            bearer_token: state.resolve_node_bearer(route.node_bearer_token),
            content_type: None,
            extra_headers: Vec::new(),
            body: Vec::new(),
        })
        .await?;
    Ok(upstream.into_axum_response())
}

async fn list_sandbox_programs(
    State(state): State<CloudState>,
    headers: HeaderMap,
    id: PathStr,
    uri: Uri,
) -> Result<Response, ApiError> {
    proxy_sandbox_subroute(
        &state,
        &headers,
        id,
        "machines:read",
        ProxyMethod::Get,
        "programs",
        &uri,
        Bytes::new(),
    )
    .await
    .map(ProxyResponse::into_axum_response)
}

async fn start_sandbox_program(
    State(state): State<CloudState>,
    headers: HeaderMap,
    id: PathStr,
    uri: Uri,
    body: Body,
) -> Result<Response, ApiError> {
    proxy_sandbox_subroute(
        &state,
        &headers,
        id,
        "machines:write",
        ProxyMethod::Post,
        "programs",
        &uri,
        body?,
    )
    .await
    .map(ProxyResponse::into_axum_response)
}

async fn get_sandbox_program(
    State(state): State<CloudState>,
    headers: HeaderMap,
    params: PathPair,
    uri: Uri,
) -> Result<Response, ApiError> {
    proxy_sandbox_program_subroute(
        &state,
        &headers,
        params,
        "machines:read",
        ProxyMethod::Get,
        None,
        &uri,
    )
    .await
}

async fn delete_sandbox_program(
    State(state): State<CloudState>,
    headers: HeaderMap,
    params: PathPair,
    uri: Uri,
) -> Result<Response, ApiError> {
    proxy_sandbox_program_subroute(
        &state,
        &headers,
        params,
        "machines:write",
        ProxyMethod::Delete,
        None,
        &uri,
    )
    .await
}

async fn get_sandbox_program_output(
    State(state): State<CloudState>,
    headers: HeaderMap,
    params: PathPair,
    uri: Uri,
) -> Result<Response, ApiError> {
    proxy_sandbox_program_subroute(
        &state,
        &headers,
        params,
        "machines:read",
        ProxyMethod::Get,
        Some("output"),
        &uri,
    )
    .await
}

async fn proxy_sandbox_program_subroute(
    state: &CloudState,
    headers: &HeaderMap,
    params: PathPair,
    required_scope: &str,
    method: ProxyMethod,
    suffix: Option<&str>,
    uri: &Uri,
) -> Result<Response, ApiError> {
    let auth = authenticate_key(state, headers)?;
    require_scope(&auth, required_scope)?;
    let Path((sandbox_id, pid)) = params?;
    let route = state.store.get_sandbox_route(&auth.org_id, &sandbox_id)?;
    let base_path = match suffix {
        Some(tail) => format!("/v1/sandboxes/{sandbox_id}/programs/{pid}/{tail}"),
        None => format!("/v1/sandboxes/{sandbox_id}/programs/{pid}"),
    };
    let upstream = state
        .proxy
        .forward(ProxyRequest {
            method,
            node_url: route.node.url,
            path_and_query: path_with_query(&base_path, uri),
            bearer_token: state.resolve_node_bearer(route.node_bearer_token),
            content_type: None,
            extra_headers: Vec::new(),
            body: Vec::new(),
        })
        .await?;
    Ok(upstream.into_axum_response())
}

// ---------- Fleet-Wide Snapshots ----------

async fn list_snapshots(
    State(state): State<CloudState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let auth = authenticate_key(&state, &headers)?;
    require_scope(&auth, "machines:read")?;
    let snapshots = state.store.list_fleet_snapshots(state.heartbeat_ttl_secs)?;
    Ok(Json(json!({ "snapshots": snapshots })))
}

async fn import_snapshot(
    State(state): State<CloudState>,
    headers: HeaderMap,
    uri: Uri,
    body: Body,
) -> Result<Response, ApiError> {
    let auth = authenticate_key(&state, &headers)?;
    require_scope(&auth, "machines:write")?;
    let raw_bytes = body?;
    let raw_obj = parse_optional_json_object(&raw_bytes)?;
    let region = optional_string_field(&raw_obj, "region")?;
    let strict_region = match raw_obj.get("strict_region") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => {
            return Err(ApiError::invalid(
                "invalid_field",
                "field 'strict_region' must be a boolean",
            ));
        }
    };

    let (node, per_node_token) = state.store.select_node_for_snapshot_import(
        region.as_deref(),
        strict_region,
        state.heartbeat_ttl_secs,
    )?;

    let mut forwarded = raw_obj;
    forwarded.remove("region");
    forwarded.remove("strict_region");
    let forwarded_bytes = serde_json::to_vec(&Value::Object(forwarded))
        .map_err(|err| ApiError::invalid("invalid_json", err.to_string()))?;

    let upstream = state
        .proxy
        .forward(ProxyRequest {
            method: ProxyMethod::Post,
            node_url: node.url.clone(),
            path_and_query: path_with_query("/v1/snapshots/import", &uri),
            bearer_token: state.resolve_node_bearer(per_node_token),
            content_type: Some("application/json".into()),
            extra_headers: Vec::new(),
            body: forwarded_bytes,
        })
        .await?;

    if upstream.is_success()
        && let Some(mut snap_json) = upstream.json_body()
    {
        if let Some(snap_id) = snap_json
            .get("id")
            .or_else(|| snap_json.get("snapshot_id"))
            .and_then(Value::as_str)
            .map(str::to_owned)
        {
            let _ = state.store.add_node_snapshot(&node.id, &snap_id);
            state.audit(
                &auth.org_id,
                auth.actor(),
                "snapshot.imported",
                Some(&snap_id),
                &json!({ "node_id": node.id, "region": node.region }),
            );
        }
        if let Some(obj) = snap_json.as_object_mut() {
            obj.entry("node_id".to_owned())
                .or_insert_with(|| Value::String(node.id));
            obj.entry("region".to_owned())
                .or_insert_with(|| Value::String(node.region));
        }
        let status = StatusCode::from_u16(upstream.status).unwrap_or(StatusCode::CREATED);
        return Ok((status, Json(snap_json)).into_response());
    }

    Ok(upstream.into_axum_response())
}

async fn delete_snapshot(
    State(state): State<CloudState>,
    headers: HeaderMap,
    id: PathStr,
    uri: Uri,
) -> Result<Response, ApiError> {
    let auth = authenticate_key(&state, &headers)?;
    require_scope(&auth, "machines:delete")?;
    let Path(snapshot_id) = id?;

    let targets = state
        .store
        .find_nodes_for_snapshot_delete(&snapshot_id, state.heartbeat_ttl_secs)?;

    let mut extra_headers = Vec::new();
    if let Some(confirm) = extract_header_str(&headers, "x-confirm-delete") {
        extra_headers.push(("X-Confirm-Delete".into(), confirm));
    }

    let mut last_success: Option<ProxyResponse> = None;
    let mut last_error: Option<ProxyResponse> = None;
    let mut deleted_nodes: Vec<String> = Vec::new();

    for (node, per_node_token) in targets {
        let upstream = state
            .proxy
            .forward(ProxyRequest {
                method: ProxyMethod::Delete,
                node_url: node.url.clone(),
                path_and_query: path_with_query(&format!("/v1/snapshots/{snapshot_id}"), &uri),
                bearer_token: state.resolve_node_bearer(per_node_token),
                content_type: None,
                extra_headers: extra_headers.clone(),
                body: Vec::new(),
            })
            .await?;

        if upstream.is_success() {
            let _ = state.store.remove_node_snapshot(&node.id, &snapshot_id);
            deleted_nodes.push(node.id);
            last_success = Some(upstream);
        } else {
            if upstream.status == StatusCode::NOT_FOUND.as_u16() {
                let _ = state.store.remove_node_snapshot(&node.id, &snapshot_id);
            }
            last_error = Some(upstream);
        }
    }

    if let Some(ok_resp) = last_success {
        state.audit(
            &auth.org_id,
            auth.actor(),
            "snapshot.deleted",
            Some(&snapshot_id),
            &json!({ "node_ids": deleted_nodes }),
        );
        return Ok(ok_resp.into_axum_response());
    }

    if let Some(err_resp) = last_error {
        return Ok(err_resp.into_axum_response());
    }

    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn list_sandbox_ports(
    State(state): State<CloudState>,
    headers: HeaderMap,
    id: PathStr,
    uri: Uri,
) -> Result<Response, ApiError> {
    proxy_sandbox_subroute(
        &state,
        &headers,
        id,
        "machines:read",
        ProxyMethod::Get,
        "ports",
        &uri,
        Bytes::new(),
    )
    .await
    .map(ProxyResponse::into_axum_response)
}

async fn share_sandbox_port(
    State(state): State<CloudState>,
    headers: HeaderMap,
    id: PathStr,
    uri: Uri,
    body: Body,
) -> Result<Response, ApiError> {
    proxy_sandbox_subroute(
        &state,
        &headers,
        id,
        "machines:write",
        ProxyMethod::Post,
        "ports",
        &uri,
        body?,
    )
    .await
    .map(ProxyResponse::into_axum_response)
}

async fn unshare_sandbox_port(
    State(state): State<CloudState>,
    headers: HeaderMap,
    params: PathPair,
    uri: Uri,
) -> Result<Response, ApiError> {
    let auth = authenticate_key(&state, &headers)?;
    require_scope(&auth, "machines:write")?;
    let Path((sandbox_id, port)) = params?;
    let route = state.store.get_sandbox_route(&auth.org_id, &sandbox_id)?;
    let upstream = state
        .proxy
        .forward(ProxyRequest {
            method: ProxyMethod::Delete,
            node_url: route.node.url,
            path_and_query: path_with_query(&format!("/v1/sandboxes/{sandbox_id}/ports/{port}"), &uri),
            bearer_token: state.resolve_node_bearer(route.node_bearer_token),
            content_type: None,
            extra_headers: Vec::new(),
            body: Vec::new(),
        })
        .await?;
    Ok(upstream.into_axum_response())
}

async fn proxy_desktop_get(
    State(state): State<CloudState>,
    headers: HeaderMap,
    params: PathPair,
    uri: Uri,
) -> Result<Response, ApiError> {
    proxy_desktop_request(&state, &headers, params, "machines:read", ProxyMethod::Get, &uri, Bytes::new()).await
}

async fn proxy_desktop_post(
    State(state): State<CloudState>,
    headers: HeaderMap,
    params: PathPair,
    uri: Uri,
    body: Body,
) -> Result<Response, ApiError> {
    proxy_desktop_request(&state, &headers, params, "machines:write", ProxyMethod::Post, &uri, body?).await
}

async fn proxy_desktop_delete(
    State(state): State<CloudState>,
    headers: HeaderMap,
    params: PathPair,
    uri: Uri,
) -> Result<Response, ApiError> {
    proxy_desktop_request(&state, &headers, params, "machines:write", ProxyMethod::Delete, &uri, Bytes::new()).await
}

async fn proxy_desktop_request(
    state: &CloudState,
    headers: &HeaderMap,
    params: PathPair,
    required_scope: &str,
    method: ProxyMethod,
    uri: &Uri,
    body: Bytes,
) -> Result<Response, ApiError> {
    let auth = authenticate_key(state, headers)?;
    require_scope(&auth, required_scope)?;
    let Path((sandbox_id, rest)) = params?;
    let route = state.store.get_sandbox_route(&auth.org_id, &sandbox_id)?;
    let trimmed_rest = rest.trim_start_matches('/');
    let upstream = state
        .proxy
        .forward(ProxyRequest {
            method,
            node_url: route.node.url,
            path_and_query: path_with_query(
                &format!("/v1/sandboxes/{sandbox_id}/desktop/{trimmed_rest}"),
                uri,
            ),
            bearer_token: state.resolve_node_bearer(route.node_bearer_token),
            content_type: extract_header_str(headers, "content-type"),
            extra_headers: Vec::new(),
            body: body.to_vec(),
        })
        .await?;
    Ok(upstream.into_axum_response())
}

#[allow(clippy::too_many_arguments)]
async fn proxy_sandbox_subroute(
    state: &CloudState,
    headers: &HeaderMap,
    id: PathStr,
    required_scope: &str,
    method: ProxyMethod,
    subpath: &str,
    uri: &Uri,
    body: Bytes,
) -> Result<ProxyResponse, ApiError> {
    let auth = authenticate_key(state, headers)?;
    require_scope(&auth, required_scope)?;
    let Path(sandbox_id) = id?;
    let route = state.store.get_sandbox_route(&auth.org_id, &sandbox_id)?;
    let upstream = state
        .proxy
        .forward(ProxyRequest {
            method,
            node_url: route.node.url,
            path_and_query: path_with_query(&format!("/v1/sandboxes/{sandbox_id}/{subpath}"), uri),
            bearer_token: state.resolve_node_bearer(route.node_bearer_token),
            content_type: extract_header_str(headers, "content-type"),
            extra_headers: Vec::new(),
            body: body.to_vec(),
        })
        .await?;
    Ok(upstream)
}

// ---------- Ephemeral Ed25519 SSH / Connect Tokens ----------

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct IssueSshTokenRequest {
    #[serde(default)]
    ttl_seconds: Option<u64>,
    #[serde(default)]
    principal: Option<String>,
}

async fn issue_ssh_token(
    State(state): State<CloudState>,
    headers: HeaderMap,
    id: PathStr,
    body: Body,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let auth = authenticate_key(&state, &headers)?;
    require_scope(&auth, "machines:write")?;
    let Path(sandbox_id) = id?;
    let route = state.store.get_sandbox_route(&auth.org_id, &sandbox_id)?;
    let req: IssueSshTokenRequest = parse_optional_json(&body?)?;

    let issued = state
        .ssh_ca()?
        .issue_token(&IssueSshTokenInput {
            org_id: &auth.org_id,
            sandbox_id: &sandbox_id,
            node_id: &route.node.id,
            node_url: &route.node.url,
            principal: req.principal.as_deref(),
            ttl_seconds: req.ttl_seconds,
        })
        .map_err(|err| match err {
            SshError::InvalidTtl(msg) => ApiError::invalid("invalid_ttl", msg),
            SshError::InvalidPrincipal(msg) => ApiError::invalid("invalid_principal", msg),
            other => ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "ssh_token_error",
                other.to_string(),
                true,
            ),
        })?;

    state.audit(
        &auth.org_id,
        auth.actor(),
        "ssh_token.issued",
        Some(&sandbox_id),
        &json!({
            "node_id": route.node.id,
            "principal": issued.principal,
            "expires_at": issued.expires_at,
        }),
    );

    Ok((StatusCode::CREATED, Json(json!(issued))))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct VerifySshTokenRequest {
    token: String,
    #[serde(default)]
    expected_org_id: Option<String>,
    #[serde(default)]
    expected_sandbox_id: Option<String>,
    #[serde(default)]
    expected_node_id: Option<String>,
}

async fn verify_ssh_token(
    State(state): State<CloudState>,
    body: Body,
) -> Result<Response, ApiError> {
    let req: VerifySshTokenRequest = parse_json(&body?)?;
    let ca = state.ssh_ca()?;

    match ca.verify_token(&req.token) {
        Ok(claims) => {
            if req
                .expected_org_id
                .as_deref()
                .is_some_and(|exp| exp != claims.org_id)
                || req
                    .expected_sandbox_id
                    .as_deref()
                    .is_some_and(|exp| exp != claims.sandbox_id)
                || req
                    .expected_node_id
                    .as_deref()
                    .is_some_and(|exp| exp != claims.node_id)
            {
                let code = "ssh_token_binding_mismatch";
                return Ok((
                    StatusCode::UNAUTHORIZED,
                    Json(json!({
                        "valid": false,
                        "error": {
                            "code": code,
                            "message": "SSH token claims do not match expected org/sandbox/node binding",
                            "retryable": false,
                            "docs_url": format!("{DOCS_BASE_URL}/{code}"),
                        }
                    })),
                )
                    .into_response());
            }

            Ok((
                StatusCode::OK,
                Json(json!({
                    "valid": true,
                    "org_id": claims.org_id,
                    "sandbox_id": claims.sandbox_id,
                    "node_id": claims.node_id,
                    "principal": claims.principal,
                    "expires_at": format_rfc3339(claims.expires_at),
                    "ca_public_key": ca.ca_public_key(),
                    "claims": claims,
                })),
            )
                .into_response())
        }
        Err(err) => {
            let code = match err {
                SshError::Expired { .. } => "ssh_token_expired",
                SshError::InvalidSignature => "invalid_ssh_signature",
                _ => "invalid_ssh_token",
            };
            Ok((
                StatusCode::UNAUTHORIZED,
                Json(json!({
                    "valid": false,
                    "error": {
                        "code": code,
                        "message": err.to_string(),
                        "retryable": false,
                        "docs_url": format!("{DOCS_BASE_URL}/{code}"),
                    }
                })),
            )
                .into_response())
        }
    }
}

// ---------- Blood Browser Control Plane ----------

fn with_browser_engine_header(mut response: Response) -> Response {
    response.headers_mut().insert(
        HeaderName::from_static("x-smortbox-engine"),
        HeaderValue::from_static("blood-browser"),
    );
    response
}

async fn browser_health(
    State(state): State<CloudState>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let auth = authenticate_key(&state, &headers)?;
    require_scope(&auth, "browser:read")?;

    let Some(pool) = state.blood_browser.as_ref() else {
        let resp = (
            StatusCode::OK,
            Json(json!({
                "ok": true,
                "status": "ok",
                "engine": "blood-browser",
                "mode": "sandbox_only",
                "pool_configured": false,
            })),
        )
            .into_response();
        return Ok(with_browser_engine_header(resp));
    };

    let probe_limit: u64 = 64 * 1024;
    let ready_probe = state
        .proxy
        .forward_with_limit(
            ProxyRequest {
                method: ProxyMethod::Get,
                node_url: pool.url.clone(),
                path_and_query: "/ready".into(),
                bearer_token: pool.token.clone(),
                content_type: None,
                extra_headers: Vec::new(),
                body: Vec::new(),
            },
            probe_limit,
        )
        .await;

    let probe = match ready_probe {
        Ok(resp)
            if resp.status != StatusCode::NOT_FOUND.as_u16()
                && resp.status != StatusCode::METHOD_NOT_ALLOWED.as_u16() =>
        {
            Ok(resp)
        }
        _ => {
            state
                .proxy
                .forward_with_limit(
                    ProxyRequest {
                        method: ProxyMethod::Get,
                        node_url: pool.url.clone(),
                        path_and_query: "/health".into(),
                        bearer_token: pool.token.clone(),
                        content_type: None,
                        extra_headers: Vec::new(),
                        body: Vec::new(),
                    },
                    probe_limit,
                )
                .await
        }
    };

    let resp = match probe {
        Ok(upstream) if upstream.is_success() => (
            StatusCode::OK,
            Json(json!({
                "ok": true,
                "status": "ok",
                "engine": "blood-browser",
                "mode": "shared_pool",
                "pool_configured": true,
                "upstream_status": upstream.status,
                "upstream": upstream.json_body(),
            })),
        )
            .into_response(),
        Ok(upstream) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({
                "ok": false,
                "status": "degraded",
                "engine": "blood-browser",
                "mode": "shared_pool",
                "pool_configured": true,
                "upstream_status": upstream.status,
                "upstream": upstream.json_body(),
            })),
        )
            .into_response(),
        Err(err) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({
                "ok": false,
                "status": "degraded",
                "engine": "blood-browser",
                "mode": "shared_pool",
                "pool_configured": true,
                "error": err.to_string(),
            })),
        )
            .into_response(),
    };
    Ok(with_browser_engine_header(resp))
}

async fn serverless_browser_op(
    State(state): State<CloudState>,
    headers: HeaderMap,
    op_param: PathStr,
    body: Body,
) -> Result<Response, ApiError> {
    let auth = authenticate_key(&state, &headers)?;
    let Path(op) = op_param?;
    let raw_bytes = body?;
    let upstream = execute_serverless_browser_job(&state, &auth, &op, &raw_bytes).await?;
    Ok(with_browser_engine_header(upstream.into_axum_response()))
}


enum BrowserTarget<'a> {
    SharedPool(&'a BrowserPoolConfig),
    Sandbox(Box<SandboxRoute>),
}

async fn execute_serverless_browser_job(
    state: &CloudState,
    auth: &AuthenticatedKey,
    op: &str,
    raw_bytes: &[u8],
) -> Result<ProxyResponse, ApiError> {
    if !is_allowed_browser_op(op) {
        return Err(BrowserValidationError::UnsupportedOperation(op.to_owned()).into());
    }

    let explicit_sbx = peek_sandbox_id(raw_bytes);
    let is_shared_pool = explicit_sbx.is_none() && state.blood_browser.is_some();
    let prepared = validate_and_prepare_browser_job(raw_bytes, op, &auth.org_id, is_shared_pool)?;
    require_scope(auth, prepared.required_scope)?;

    let target = if let Some(sbx_id) = prepared.sandbox_id.as_deref() {
        BrowserTarget::Sandbox(Box::new(state.store.get_sandbox_route(&auth.org_id, sbx_id)?))
    } else if let Some(pool) = state.blood_browser.as_ref() {
        BrowserTarget::SharedPool(pool)
    } else if let Some(route) = state.store.find_active_sandbox_route(&auth.org_id)? {
        BrowserTarget::Sandbox(Box::new(route))
    } else {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "browser_unavailable",
            "Blood Browser is unavailable: configure SMORTBOX_BLOOD_BROWSER_URL (--blood-browser-url) for the shared pool, start a running sandbox, or pass 'sandbox_id' in the request body",
            true,
        ));
    };

    let cost = browser_job_cost_microdollars(op);
    let target_sandbox_id = match &target {
        BrowserTarget::SharedPool(_) => None,
        BrowserTarget::Sandbox(route) => Some(route.sandbox.sandbox_id.clone()),
    };
    state.store.charge_browser_job(
        &auth.org_id,
        target_sandbox_id.as_deref(),
        op,
        cost,
        state.credits_enabled,
    )?;
    state.total_browser_jobs.fetch_add(1, Ordering::Relaxed);

    let (mode_label, upstream) = match target {
        BrowserTarget::SharedPool(pool) => {
            let limit = u64::try_from(pool.max_response_bytes).unwrap_or(u64::MAX);
            let resp = state
                .proxy
                .forward_with_limit(
                    ProxyRequest {
                        method: ProxyMethod::Post,
                        node_url: pool.url.clone(),
                        path_and_query: format!("/v1/{op}"),
                        bearer_token: pool.token.clone(),
                        content_type: Some("application/json".into()),
                        extra_headers: Vec::new(),
                        body: prepared.forwarded_body,
                    },
                    limit,
                )
                .await?;
            ("shared_pool", resp)
        }
        BrowserTarget::Sandbox(route) => {
            let sbx_id = route.sandbox.sandbox_id;
            let resp = state
                .proxy
                .forward(ProxyRequest {
                    method: ProxyMethod::Post,
                    node_url: route.node.url,
                    path_and_query: format!("/v1/sandboxes/{sbx_id}/browser/{op}"),
                    bearer_token: state.resolve_node_bearer(route.node_bearer_token),
                    content_type: Some("application/json".into()),
                    extra_headers: Vec::new(),
                    body: prepared.forwarded_body,
                })
                .await?;
            ("sandbox", resp)
        }
    };

    let job_meta = json!({
        "engine": "blood-browser",
        "op": op,
        "mode": mode_label,
        "sandbox_id": target_sandbox_id,
        "url": prepared.sanitized_url,
        "cost_microdollars": cost,
        "status": upstream.status,
    });
    state.audit(
        &auth.org_id,
        auth.actor(),
        &format!("browser.{op}"),
        target_sandbox_id.as_deref(),
        &job_meta,
    );
    state.emit_event(
        &auth.org_id,
        "browser.job",
        target_sandbox_id.as_deref(),
        job_meta,
    );

    Ok(upstream)
}

async fn start_sandbox_browser(
    State(state): State<CloudState>,
    headers: HeaderMap,
    id: PathStr,
    uri: Uri,
    body: Body,
) -> Result<Response, ApiError> {
    let auth = authenticate_key(&state, &headers)?;
    require_any_scope(&auth, &["browser:write", "machines:write"])?;
    let Path(sandbox_id) = id?;
    let route = state.store.get_sandbox_route(&auth.org_id, &sandbox_id)?;
    let raw = body?;

    let upstream = state
        .proxy
        .forward(ProxyRequest {
            method: ProxyMethod::Post,
            node_url: route.node.url,
            path_and_query: path_with_query(
                &format!("/v1/sandboxes/{sandbox_id}/browser/start"),
                &uri,
            ),
            bearer_token: state.resolve_node_bearer(route.node_bearer_token),
            content_type: extract_header_str(&headers, "content-type"),
            extra_headers: Vec::new(),
            body: raw.to_vec(),
        })
        .await?;

    state.audit(
        &auth.org_id,
        auth.actor(),
        "browser.started",
        Some(&sandbox_id),
        &json!({
            "engine": "blood-browser",
            "node_id": route.node.id,
            "status": upstream.status,
        }),
    );

    Ok(with_browser_engine_header(upstream.into_axum_response()))
}


async fn stop_sandbox_browser(
    State(state): State<CloudState>,
    headers: HeaderMap,
    id: PathStr,
    uri: Uri,
    body: Body,
) -> Result<Response, ApiError> {
    let auth = authenticate_key(&state, &headers)?;
    require_any_scope(&auth, &["browser:write", "machines:write"])?;
    let Path(sandbox_id) = id?;
    let route = state.store.get_sandbox_route(&auth.org_id, &sandbox_id)?;
    let raw = body?;

    let upstream = state
        .proxy
        .forward(ProxyRequest {
            method: ProxyMethod::Post,
            node_url: route.node.url,
            path_and_query: path_with_query(
                &format!("/v1/sandboxes/{sandbox_id}/browser/stop"),
                &uri,
            ),
            bearer_token: state.resolve_node_bearer(route.node_bearer_token),
            content_type: extract_header_str(&headers, "content-type"),
            extra_headers: Vec::new(),
            body: raw.to_vec(),
        })
        .await?;

    state.audit(
        &auth.org_id,
        auth.actor(),
        "browser.stopped",
        Some(&sandbox_id),
        &json!({
            "engine": "blood-browser",
            "node_id": route.node.id,
            "status": upstream.status,
        }),
    );

    Ok(with_browser_engine_header(upstream.into_axum_response()))
}


async fn sandbox_browser_status(
    State(state): State<CloudState>,
    headers: HeaderMap,
    id: PathStr,
    uri: Uri,
) -> Result<Response, ApiError> {
    let auth = authenticate_key(&state, &headers)?;
    require_any_scope(&auth, &["browser:read", "machines:read"])?;
    let Path(sandbox_id) = id?;
    let route = state.store.get_sandbox_route(&auth.org_id, &sandbox_id)?;

    let upstream = state
        .proxy
        .forward(ProxyRequest {
            method: ProxyMethod::Get,
            node_url: route.node.url,
            path_and_query: path_with_query(
                &format!("/v1/sandboxes/{sandbox_id}/browser/status"),
                &uri,
            ),
            bearer_token: state.resolve_node_bearer(route.node_bearer_token),
            content_type: None,
            extra_headers: Vec::new(),
            body: Vec::new(),
        })
        .await?;

    Ok(with_browser_engine_header(upstream.into_axum_response()))
}


async fn sandbox_browser_op(
    State(state): State<CloudState>,
    headers: HeaderMap,
    params: PathPair,
    uri: Uri,
    body: Body,
) -> Result<Response, ApiError> {
    let auth = authenticate_key(&state, &headers)?;
    let Path((sandbox_id, op)) = params?;
    let raw_bytes = body?;

    let prepared = validate_and_prepare_browser_job(&raw_bytes, &op, &auth.org_id, false)?;
    if prepared.required_scope == "browser:write" {
        require_any_scope(&auth, &["browser:write", "machines:write"])?;
    } else {
        require_any_scope(&auth, &["browser:read", "machines:write"])?;
    }

    let route = state.store.get_sandbox_route(&auth.org_id, &sandbox_id)?;
    state.total_browser_jobs.fetch_add(1, Ordering::Relaxed);
    let upstream = state
        .proxy
        .forward(ProxyRequest {
            method: ProxyMethod::Post,
            node_url: route.node.url,
            path_and_query: path_with_query(
                &format!("/v1/sandboxes/{sandbox_id}/browser/{op}"),
                &uri,
            ),
            bearer_token: state.resolve_node_bearer(route.node_bearer_token),
            content_type: Some("application/json".into()),
            extra_headers: Vec::new(),
            body: prepared.forwarded_body,
        })
        .await?;

    let sbx_job_meta = json!({
        "engine": "blood-browser",
        "op": op,
        "mode": "sandbox",
        "sandbox_id": sandbox_id,
        "node_id": route.node.id,
        "url": prepared.sanitized_url,
        "status": upstream.status,
    });
    state.audit(
        &auth.org_id,
        auth.actor(),
        &format!("browser.{op}"),
        Some(&sandbox_id),
        &sbx_job_meta,
    );
    state.emit_event(
        &auth.org_id,
        "browser.job",
        Some(&sandbox_id),
        sbx_job_meta,
    );

    Ok(with_browser_engine_header(upstream.into_axum_response()))
}


// ---------- Live WebSocket Gateway (Interactive PTY Terminal & Blood Browser CDP) ----------

fn extract_key_or_query_token(headers: &HeaderMap, uri: &Uri) -> Option<String> {
    extract_header_token(headers)
        .map(str::to_owned)
        .or_else(|| extract_query_token(uri))
}

async fn sandbox_terminal_ws(
    State(state): State<CloudState>,
    id: PathStr,
    req: Request,
) -> Result<Response, ApiError> {
    let Path(sandbox_id) = id?;
    let Some(raw_token) = extract_key_or_query_token(req.headers(), req.uri()) else {
        return Err(ApiError::unauthorized(
            "unauthorized",
            "provide an API key via 'X-API-Key', 'Authorization: Bearer <sbk_...>', or '?token=<sbk_...>'",
        ));
    };
    let auth = state.store.authenticate_api_key(&raw_token)?;
    require_scope(&auth, "machines:write")?;
    let route = state.store.get_sandbox_route(&auth.org_id, &sandbox_id)?;

    let upstream_path =
        path_with_sanitized_query(&format!("/v1/sandboxes/{sandbox_id}/terminal"), req.uri());
    let bearer = state.resolve_node_bearer(route.node_bearer_token);
    let response =
        ws_proxy::tunnel_websocket(req, WsProxyConfig::new(route.node.url, upstream_path, bearer))
            .await?;

    state.audit(
        &auth.org_id,
        auth.actor(),
        "sandbox.terminal_connected",
        Some(&sandbox_id),
        &json!({ "node_id": route.node.id }),
    );

    Ok(response)
}

struct VerifiedCdpCaller {
    route: SandboxRoute,
    org_id: String,
    actor: String,
    auth_mode: &'static str,
}

fn verify_cdp_token_for_sandbox(
    state: &CloudState,
    token: &str,
    sandbox_id: &str,
) -> Result<VerifiedCdpCaller, ApiError> {
    let claims = state.cdp_ca()?.verify_token(token).map_err(|err| {
        let code = match err {
            CdpTokenError::Expired { .. } => "cdp_token_expired",
            CdpTokenError::InvalidSignature => "invalid_cdp_signature",
            _ => "invalid_cdp_token",
        };
        ApiError::unauthorized(code, err.to_string())
    })?;

    if claims.sandbox_id != sandbox_id {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "cdp_token_binding_mismatch",
            format!(
                "CDP token is bound to sandbox '{}', not '{sandbox_id}'",
                claims.sandbox_id
            ),
            false,
        ));
    }

    let route = state.store.get_sandbox_route(&claims.org_id, sandbox_id)?;
    if claims.node_id != route.node.id {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "cdp_token_binding_mismatch",
            "CDP token node binding does not match sandbox placement",
            false,
        ));
    }

    Ok(VerifiedCdpCaller {
        route,
        org_id: claims.org_id,
        actor: format!("cdp:{}", claims.jti),
        auth_mode: "cdp_token",
    })
}

fn authenticate_cdp_or_key(
    state: &CloudState,
    headers: &HeaderMap,
    uri: &Uri,
    sandbox_id: &str,
    allowed_key_scopes: &[&str],
) -> Result<VerifiedCdpCaller, ApiError> {
    if let Some(cdp_tok) = headers
        .get("x-cdp-token")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return verify_cdp_token_for_sandbox(state, cdp_tok, sandbox_id);
    }

    if let Some(api_key) = headers
        .get("x-api-key")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let auth = state.store.authenticate_api_key(api_key)?;
        require_any_scope(&auth, allowed_key_scopes)?;
        let route = state.store.get_sandbox_route(&auth.org_id, sandbox_id)?;
        return Ok(VerifiedCdpCaller {
            route,
            org_id: auth.org_id.clone(),
            actor: auth.actor().to_owned(),
            auth_mode: "api_key",
        });
    }

    let Some(token) = extract_bearer(headers)
        .map(str::to_owned)
        .or_else(|| extract_query_token(uri))
    else {
        return Err(ApiError::unauthorized(
            "unauthorized",
            "provide an API key ('X-API-Key' / 'Authorization: Bearer sbk_...') or an ephemeral CDP token ('X-CDP-Token' / 'Authorization: Bearer sbcdp_v1...' / '?token=sbcdp_v1...')",
        ));
    };

    if token.starts_with("sbcdp_v1.") {
        return verify_cdp_token_for_sandbox(state, &token, sandbox_id);
    }

    let auth = state.store.authenticate_api_key(&token)?;
    require_any_scope(&auth, allowed_key_scopes)?;
    let route = state.store.get_sandbox_route(&auth.org_id, sandbox_id)?;
    Ok(VerifiedCdpCaller {
        route,
        org_id: auth.org_id.clone(),
        actor: auth.actor().to_owned(),
        auth_mode: "api_key",
    })
}

async fn sandbox_browser_cdp_ws(
    State(state): State<CloudState>,
    id: PathStr,
    req: Request,
) -> Result<Response, ApiError> {
    let Path(sandbox_id) = id?;
    let caller = authenticate_cdp_or_key(
        &state,
        req.headers(),
        req.uri(),
        &sandbox_id,
        &["browser:write", "machines:write"],
    )?;

    let upstream_path =
        path_with_sanitized_query(&format!("/v1/sandboxes/{sandbox_id}/browser/cdp"), req.uri());
    let bearer = state.resolve_node_bearer(caller.route.node_bearer_token);
    let response = ws_proxy::tunnel_websocket(
        req,
        WsProxyConfig::new(caller.route.node.url, upstream_path, bearer),
    )
    .await?;

    state.audit(
        &caller.org_id,
        &caller.actor,
        "browser.cdp_connected",
        Some(&sandbox_id),
        &json!({
            "engine": "blood-browser",
            "node_id": caller.route.node.id,
            "auth_mode": caller.auth_mode,
        }),
    );

    Ok(response)
}

async fn sandbox_browser_cdp_json_version(
    State(state): State<CloudState>,
    headers: HeaderMap,
    id: PathStr,
    uri: Uri,
) -> Result<Response, ApiError> {
    let Path(sandbox_id) = id?;
    proxy_sandbox_cdp_json(&state, &headers, &sandbox_id, &uri, "version").await
}

async fn sandbox_browser_cdp_json_list(
    State(state): State<CloudState>,
    headers: HeaderMap,
    id: PathStr,
    uri: Uri,
) -> Result<Response, ApiError> {
    let Path(sandbox_id) = id?;
    proxy_sandbox_cdp_json(&state, &headers, &sandbox_id, &uri, "list").await
}

async fn proxy_sandbox_cdp_json(
    state: &CloudState,
    headers: &HeaderMap,
    sandbox_id: &str,
    uri: &Uri,
    endpoint: &str,
) -> Result<Response, ApiError> {
    let caller = authenticate_cdp_or_key(
        state,
        headers,
        uri,
        sandbox_id,
        &["browser:read", "machines:read"],
    )?;

    let upstream_path = path_with_sanitized_query(
        &format!("/v1/sandboxes/{sandbox_id}/browser/cdp/json/{endpoint}"),
        uri,
    );
    let mut upstream = state
        .proxy
        .forward(ProxyRequest {
            method: ProxyMethod::Get,
            node_url: caller.route.node.url,
            path_and_query: upstream_path,
            bearer_token: state.resolve_node_bearer(caller.route.node_bearer_token),
            content_type: None,
            extra_headers: Vec::new(),
            body: Vec::new(),
        })
        .await?;

    if upstream.is_success()
        && let Some(rewritten) = rewrite_cdp_debugger_urls(&upstream.body, headers, sandbox_id)
    {
        upstream.body = rewritten;
        upstream.content_type = Some("application/json".into());
    }

    Ok(with_browser_engine_header(upstream.into_axum_response()))
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct IssueCdpTokenRequest {
    #[serde(default)]
    ttl_seconds: Option<u64>,
}

fn issue_cdp_token_inner(
    state: &CloudState,
    auth: &AuthenticatedKey,
    sandbox_id: &str,
    ttl_seconds: Option<u64>,
) -> Result<IssuedCdpToken, ApiError> {
    require_any_scope(auth, &["browser:write", "machines:write"])?;
    let route = state.store.get_sandbox_route(&auth.org_id, sandbox_id)?;
    let issued = state
        .cdp_ca()?
        .issue_token(&IssueCdpTokenInput {
            org_id: &auth.org_id,
            sandbox_id,
            node_id: &route.node.id,
            node_url: &route.node.url,
            ttl_seconds,
        })
        .map_err(|err| match err {
            CdpTokenError::InvalidTtl(msg) => ApiError::invalid("invalid_ttl", msg),
            other => ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "cdp_token_error",
                other.to_string(),
                true,
            ),
        })?;

    state.audit(
        &auth.org_id,
        auth.actor(),
        "browser.cdp_token_issued",
        Some(sandbox_id),
        &json!({
            "engine": "blood-browser",
            "node_id": route.node.id,
            "expires_at": issued.expires_at,
        }),
    );

    Ok(issued)
}

async fn issue_cdp_token(
    State(state): State<CloudState>,
    headers: HeaderMap,
    id: PathStr,
    body: Body,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let auth = authenticate_key(&state, &headers)?;
    let Path(sandbox_id) = id?;
    let req: IssueCdpTokenRequest = parse_optional_json(&body?)?;
    let issued = issue_cdp_token_inner(&state, &auth, &sandbox_id, req.ttl_seconds)?;
    Ok((StatusCode::CREATED, Json(json!(issued))))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct VerifyCdpTokenRequest {
    token: String,
    #[serde(default)]
    expected_org_id: Option<String>,
    #[serde(default)]
    expected_sandbox_id: Option<String>,
    #[serde(default)]
    expected_node_id: Option<String>,
}

async fn verify_cdp_token(
    State(state): State<CloudState>,
    body: Body,
) -> Result<Response, ApiError> {
    let req: VerifyCdpTokenRequest = parse_json(&body?)?;
    let ca = state.cdp_ca()?;

    match ca.verify_token(&req.token) {
        Ok(claims) => {
            if req
                .expected_org_id
                .as_deref()
                .is_some_and(|exp| exp != claims.org_id)
                || req
                    .expected_sandbox_id
                    .as_deref()
                    .is_some_and(|exp| exp != claims.sandbox_id)
                || req
                    .expected_node_id
                    .as_deref()
                    .is_some_and(|exp| exp != claims.node_id)
            {
                let code = "cdp_token_binding_mismatch";
                return Ok((
                    StatusCode::UNAUTHORIZED,
                    Json(json!({
                        "valid": false,
                        "error": {
                            "code": code,
                            "message": "CDP token claims do not match expected org/sandbox/node binding",
                            "retryable": false,
                            "docs_url": format!("{DOCS_BASE_URL}/{code}"),
                        }
                    })),
                )
                    .into_response());
            }

            Ok((
                StatusCode::OK,
                Json(json!({
                    "valid": true,
                    "org_id": claims.org_id,
                    "sandbox_id": claims.sandbox_id,
                    "node_id": claims.node_id,
                    "expires_at": format_rfc3339(claims.expires_at),
                    "ca_public_key": ca.ca_public_key(),
                    "claims": claims,
                })),
            )
                .into_response())
        }
        Err(err) => {
            let code = match err {
                CdpTokenError::Expired { .. } => "cdp_token_expired",
                CdpTokenError::InvalidSignature => "invalid_cdp_signature",
                _ => "invalid_cdp_token",
            };
            Ok((
                StatusCode::UNAUTHORIZED,
                Json(json!({
                    "valid": false,
                    "error": {
                        "code": code,
                        "message": err.to_string(),
                        "retryable": false,
                        "docs_url": format!("{DOCS_BASE_URL}/{code}"),
                    }
                })),
            )
                .into_response())
        }
    }
}

// ---------- Hosted Streamable HTTP MCP (JSON-RPC 2.0) ----------

#[derive(Deserialize)]
struct JsonRpcRequest {
    jsonrpc: String,
    #[serde(default)]
    id: Option<Value>,
    method: String,
    #[serde(default)]
    params: Option<Value>,
}

async fn mcp_handler(
    State(state): State<CloudState>,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, ApiError> {
    let auth = authenticate_key(&state, &headers)?;
    let raw = body?;
    let req: JsonRpcRequest = match serde_json::from_slice(&raw) {
        Ok(parsed) => parsed,
        Err(err) => {
            return Ok(jsonrpc_error(None, -32700, &format!("Parse error: {err}")));
        }
    };

    if req.jsonrpc != "2.0" {
        return Ok(jsonrpc_error(
            req.id,
            -32600,
            "Invalid Request: jsonrpc must be \"2.0\"",
        ));
    }

    // Notifications without an id get HTTP 202 Accepted per MCP Streamable HTTP transport.
    if req.id.is_none() && req.method.starts_with("notifications/") {
        return Ok(StatusCode::ACCEPTED.into_response());
    }

    let id = req.id;
    let params = req.params.unwrap_or_else(|| json!({}));

    match req.method.as_str() {
        "initialize" => Ok(jsonrpc_ok(id, &mcp_initialize(&params))),
        "ping" => Ok(jsonrpc_ok(id, &json!({}))),
        "tools/list" => Ok(jsonrpc_ok(id, &mcp_tools_list())),
        "tools/call" => Ok(mcp_tools_call(&state, &auth, id, &params).await),
        other => Ok(jsonrpc_error(
            id,
            -32601,
            &format!("Method not found: {other}"),
        )),
    }
}

fn mcp_initialize(params: &Value) -> Value {
    let requested = params
        .get("protocolVersion")
        .and_then(Value::as_str)
        .unwrap_or(MCP_SUPPORTED_VERSIONS[0]);
    let protocol_version = if MCP_SUPPORTED_VERSIONS.contains(&requested) {
        requested
    } else {
        MCP_SUPPORTED_VERSIONS[0]
    };

    json!({
        "protocolVersion": protocol_version,
        "capabilities": {
            "tools": { "listChanged": false }
        },
        "serverInfo": {
            "name": "smortbox-cloud",
            "version": env!("CARGO_PKG_VERSION")
        },
        "instructions": "Smortbox Cloud control plane MCP server. Inspect org usage, fleet nodes, secrets metadata, webhooks, schedule sandboxes, and run Blood Browser automation tools."
    })
}

fn mcp_tools_list() -> Value {
    let mut tools = vec![
        json!({
            "name": "get_usage",
            "description": "Retrieve the authenticated organization's plan limits, credit balance, machine counts, and metered usage totals.",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }
        }),
        json!({
            "name": "list_nodes",
            "description": "List registered Smortbox Cloud compute nodes with region, capacity, GPU availability, and cached snapshots.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "region": { "type": "string", "description": "Optional region filter (e.g. us-east-1)" },
                    "status": { "type": "string", "enum": ["online", "draining", "offline"] }
                },
                "additionalProperties": false
            }
        }),
        json!({
            "name": "schedule_sandbox",
            "description": "Run quota-checked fleet placement to pick the best online node and reserve capacity for a sandbox.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": { "type": "string" },
                    "region": { "type": "string" },
                    "strict_region": { "type": "boolean" },
                    "cpus": { "type": "integer", "minimum": 1 },
                    "memory_mb": { "type": "integer", "minimum": 1 },
                    "disk_gb": { "type": "integer", "minimum": 1 },
                    "gpu_type": { "type": "string" },
                    "gpu_count": { "type": "integer", "minimum": 0 },
                    "snapshot_id": { "type": "string" },
                    "fork_from_sandbox_id": { "type": "string" },
                    "dry_run": { "type": "boolean" }
                },
                "additionalProperties": false
            }
        }),
        json!({
            "name": "list_secrets",
            "description": "List encrypted organization secret metadata (names, allowed hosts, sbsec_... placeholders; never values).",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }
        }),
        json!({
            "name": "list_webhooks",
            "description": "List organization webhook endpoints and subscribed event types.",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }
        }),
    ];
    tools.extend(mcp_browser_tools());
    json!({ "tools": tools })
}

fn mcp_browser_tools() -> Vec<Value> {
    let common_props = json!({
        "url": { "type": "string", "description": "Target HTTP/HTTPS URL to load in Blood Browser" },
        "html": { "type": "string", "description": "Optional raw HTML document to render instead of fetching a URL" },
        "session": { "type": "string", "description": "Optional session identifier (automatically tenant-namespaced on shared pool)" },
        "sandbox_id": { "type": "string", "description": "Optional sandbox ID to run inside your isolated Firecracker microVM" },
        "timeout_ms": { "type": "integer", "minimum": 1, "maximum": 60000 },
        "actions": { "type": "array", "description": "Optional interactive browser actions (requires browser:write)" },
        "script": { "type": "string", "description": "Optional JavaScript snippet to execute (requires browser:write)" }
    });
    vec![
        json!({
            "name": "browser_render",
            "description": "Render a web page or HTML document using Blood Browser and return DOM, timing, and page metadata.",
            "inputSchema": { "type": "object", "properties": common_props, "additionalProperties": true }
        }),
        json!({
            "name": "browser_markdown",
            "description": "Fetch and convert a web page or HTML snippet into clean LLM-ready Markdown using Blood Browser.",
            "inputSchema": { "type": "object", "properties": common_props, "additionalProperties": true }
        }),
        json!({
            "name": "browser_screenshot",
            "description": "Capture a PNG screenshot of a web page or HTML snippet using Blood Browser.",
            "inputSchema": { "type": "object", "properties": common_props, "additionalProperties": true }
        }),
        json!({
            "name": "browser_extract",
            "description": "Extract structured JSON data from a web page using CSS selectors via Blood Browser.",
            "inputSchema": { "type": "object", "properties": common_props, "additionalProperties": true }
        }),
        json!({
            "name": "browser_evaluate",
            "description": "Execute JavaScript in a page context via Blood Browser (requires browser:write scope).",
            "inputSchema": { "type": "object", "properties": common_props, "additionalProperties": true }
        }),
        json!({
            "name": "browser_pdf",
            "description": "Render a web page or HTML snippet to PDF using Blood Browser.",
            "inputSchema": { "type": "object", "properties": common_props, "additionalProperties": true }
        }),
        json!({
            "name": "browser_cdp_token",
            "description": "Mint an ephemeral Ed25519 sbcdp_v1 Chrome DevTools Protocol access token for a Firecracker sandbox (requires browser:write or machines:write).",
            "inputSchema": {
                "type": "object",
                "required": ["sandbox_id"],
                "properties": {
                    "sandbox_id": { "type": "string", "description": "Target sandbox ID owned by the caller's organization" },
                    "ttl_seconds": { "type": "integer", "minimum": 1, "maximum": 3600 }
                },
                "additionalProperties": false
            }
        }),
    ]
}

async fn mcp_tools_call(
    state: &CloudState,
    auth: &AuthenticatedKey,
    id: Option<Value>,
    params: &Value,
) -> Response {
    let Some(name) = params.get("name").and_then(Value::as_str) else {
        return jsonrpc_error(id, -32602, "Invalid params: missing tool 'name'");
    };
    let arguments = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));

    let result = match name {
        "get_usage" => mcp_exec_get_usage(state, auth),
        "list_nodes" => mcp_exec_list_nodes(state, auth, &arguments),
        "schedule_sandbox" => mcp_exec_schedule_sandbox(state, auth, arguments),
        "list_secrets" => mcp_exec_list_secrets(state, auth),
        "list_webhooks" => mcp_exec_list_webhooks(state, auth),
        "browser_render" => mcp_exec_browser_op(state, auth, "render", arguments).await,
        "browser_markdown" => mcp_exec_browser_op(state, auth, "markdown", arguments).await,
        "browser_screenshot" => mcp_exec_browser_op(state, auth, "screenshot", arguments).await,
        "browser_extract" => mcp_exec_browser_op(state, auth, "extract", arguments).await,
        "browser_evaluate" => mcp_exec_browser_op(state, auth, "evaluate", arguments).await,
        "browser_pdf" => mcp_exec_browser_op(state, auth, "pdf", arguments).await,
        "browser_cdp_token" => mcp_exec_browser_cdp_token(state, auth, &arguments),
        other => {
            return jsonrpc_error(id, -32602, &format!("Unknown tool: {other}"));
        }
    };

    match result {
        Ok(payload) => {
            let text = serde_json::to_string(&payload).unwrap_or_else(|_| "{}".into());
            jsonrpc_ok(
                id,
                &json!({
                    "content": [{ "type": "text", "text": text }],
                    "structuredContent": payload,
                    "isError": false
                }),
            )
        }
        Err(err) => {
            let payload = json!({
                "error": {
                    "code": err.code,
                    "message": err.message,
                    "retryable": err.retryable,
                    "docs_url": format!("{DOCS_BASE_URL}/{}", err.code),
                }
            });
            let text = serde_json::to_string(&payload).unwrap_or_else(|_| "{}".into());
            jsonrpc_ok(
                id,
                &json!({
                    "content": [{ "type": "text", "text": text }],
                    "structuredContent": payload,
                    "isError": true
                }),
            )
        }
    }
}

fn mcp_exec_get_usage(state: &CloudState, auth: &AuthenticatedKey) -> Result<Value, ApiError> {
    require_scope(auth, "billing:read")?;
    Ok(json!(state.store.get_org_usage(&auth.org_id)?))
}

fn mcp_exec_list_nodes(
    state: &CloudState,
    auth: &AuthenticatedKey,
    arguments: &Value,
) -> Result<Value, ApiError> {
    require_scope(auth, "nodes:read")?;
    let region = arguments.get("region").and_then(Value::as_str);
    let status = arguments
        .get("status")
        .and_then(Value::as_str)
        .map(|s| {
            NodeStatus::from_str(s)
                .map_err(|err| ApiError::invalid("invalid_node_status", err.to_string()))
        })
        .transpose()?;
    let now = now_unix();
    let nodes: Vec<Value> = state
        .store
        .list_nodes(region, status)?
        .into_iter()
        .map(|n| serialize_node_view(&n, now, state.heartbeat_ttl_secs))
        .collect();
    Ok(json!({ "nodes": nodes }))
}

fn mcp_exec_schedule_sandbox(
    state: &CloudState,
    auth: &AuthenticatedKey,
    arguments: Value,
) -> Result<Value, ApiError> {
    require_scope(auth, "sandboxes:write")?;
    let req: ScheduleRequest = serde_json::from_value(arguments)
        .map_err(|err| ApiError::invalid("invalid_arguments", err.to_string()))?;
    let placed = state.store.schedule_sandbox(
        &auth.org_id,
        &ScheduleSandboxInput {
            name: req.name,
            region: req.region,
            strict_region: req.strict_region,
            cpus: req.cpus,
            memory_mb: req.memory_mb,
            disk_gb: req.disk_gb,
            gpu_type: req.gpu_type,
            gpu_count: req.gpu_count,
            snapshot_id: req.snapshot_id,
            fork_from_sandbox_id: req.fork_from_sandbox_id,
            dry_run: req.dry_run,
            heartbeat_ttl_secs: state.heartbeat_ttl_secs,
        },
    )?;
    Ok(json!(placed))
}

fn mcp_exec_list_secrets(state: &CloudState, auth: &AuthenticatedKey) -> Result<Value, ApiError> {
    require_scope(auth, "secrets:read")?;
    let secrets = state.store.list_org_secrets(&auth.org_id)?;
    Ok(json!({ "org_id": auth.org_id, "secrets": secrets }))
}

fn mcp_exec_list_webhooks(state: &CloudState, auth: &AuthenticatedKey) -> Result<Value, ApiError> {
    require_scope(auth, "webhooks:read")?;
    let webhooks = state.store.list_webhooks(&auth.org_id)?;
    Ok(json!({ "org_id": auth.org_id, "webhooks": webhooks }))
}

async fn mcp_exec_browser_op(
    state: &CloudState,
    auth: &AuthenticatedKey,
    op: &str,
    arguments: Value,
) -> Result<Value, ApiError> {
    let raw_bytes = serde_json::to_vec(&arguments)
        .map_err(|err| ApiError::invalid("invalid_arguments", err.to_string()))?;
    let upstream = execute_serverless_browser_job(state, auth, op, &raw_bytes).await?;
    if !upstream.is_success() {
        let message = upstream
            .json_body()
            .and_then(|v| {
                v.get("error")
                    .and_then(|e| {
                        e.get("message")
                            .and_then(Value::as_str)
                            .or_else(|| e.as_str())
                    })
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| format!("upstream Blood Browser returned HTTP {}", upstream.status));
        return Err(ApiError::new(
            StatusCode::from_u16(upstream.status).unwrap_or(StatusCode::BAD_GATEWAY),
            "browser_upstream_error",
            message,
            upstream.status >= 500,
        ));
    }
    if let Some(json_val) = upstream.json_body() {
        return Ok(json_val);
    }
    let content_type = upstream
        .content_type
        .unwrap_or_else(|| "application/octet-stream".into());
    if content_type.starts_with("text/") {
        let text = String::from_utf8_lossy(&upstream.body).into_owned();
        return Ok(json!({
            "engine": "blood-browser",
            "op": op,
            "content_type": content_type,
            "text": text,
        }));
    }
    Ok(json!({
        "engine": "blood-browser",
        "op": op,
        "content_type": content_type,
        "encoding": "base64",
        "bytes": upstream.body.len(),
        "data": BASE64_STANDARD.encode(&upstream.body),
    }))
}

fn mcp_exec_browser_cdp_token(
    state: &CloudState,
    auth: &AuthenticatedKey,
    arguments: &Value,
) -> Result<Value, ApiError> {
    let sandbox_id = arguments
        .get("sandbox_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            ApiError::invalid(
                "invalid_arguments",
                "missing required string field 'sandbox_id'",
            )
        })?;
    let ttl_seconds = match arguments.get("ttl_seconds") {
        None | Some(Value::Null) => None,
        Some(v) => Some(v.as_u64().ok_or_else(|| {
            ApiError::invalid(
                "invalid_arguments",
                "field 'ttl_seconds' must be a positive integer",
            )
        })?),
    };
    let issued = issue_cdp_token_inner(state, auth, sandbox_id, ttl_seconds)?;
    Ok(json!(issued))
}

fn jsonrpc_ok(id: Option<Value>, result: &Value) -> Response {
    (
        StatusCode::OK,
        Json(json!({
            "jsonrpc": "2.0",
            "id": id.unwrap_or(Value::Null),
            "result": result,
        })),
    )
        .into_response()
}

fn jsonrpc_error(id: Option<Value>, code: i64, message: &str) -> Response {
    (
        StatusCode::OK,
        Json(json!({
            "jsonrpc": "2.0",
            "id": id.unwrap_or(Value::Null),
            "error": {
                "code": code,
                "message": message,
            }
        })),
    )
        .into_response()
}
