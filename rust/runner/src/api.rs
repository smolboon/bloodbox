//! Axum HTTP + SSE API router for `smortbox-runner`.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::convert::Infallible;
use std::fmt::Write as _;
use std::path::{Path as FsPath, PathBuf};
use std::process::Stdio;
use std::str::FromStr as _;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use aws_lc_rs::constant_time;
use axum::body::Bytes;
use axum::extract::{Path, Query, Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use futures_util::stream::{self, StreamExt as _};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value, json};
use tokio::sync::{broadcast, watch};
use tokio::task::JoinSet;

use crate::git::{
    GitDiffReport, GitError, SignedCommitOptions, SignedGitCommit, apply_workspace_patch,
    capture_workspace_patch, create_sandbox_signed_commit, create_signed_commit, create_worktree,
    inspect_diff, inspect_repo, inspect_sandbox_diff, is_git_repo, remove_worktree,
    validate_relative_path,
};
use crate::guard::{CommandGuard, ComputerAccess, GuardDecision, GuardVerdict};
use crate::harness::{
    HarnessDescriptor, HarnessEvent, HarnessKind, HarnessTurnRequest, STRIPPED_CONTROL_ENV_VARS,
    build_invocation, build_safe_isolation_env, execute_turn, extract_directive,
    is_trusted_browser_harness, parse_stream_line,
};
use crate::sandbox_client::{
    BrowserOpResult, SandboxClient, SandboxClientError, call_blood_browser_pool,
};
use crate::signing::{CommitSigner, PublicKeyInfo, SignedCommitPayload, SigningError};
use crate::store::{
    ApprovalRecord, ApprovalStatus, AutomationRecord, AutomationRunRecord, AutomationRunStatus,
    AutomationTrigger, ByosCredentialRecord, CheckpointKind, CheckpointRecord, EffortLevel,
    EnvironmentRecord, EventRecord, ExecutionMode, NewAutomationInput, NewAutomationRunInput,
    NewCheckpointInput, NewThreadInput, Store, StoreError, ThreadRecord, ThreadSearchHit,
    ThreadState, UpsertEnvironmentInput, generate_id, now_rfc3339,
};
use crate::teleport::{
    ImportOptions, RemoteImportPayload, SleepPrepReport, TeleportBundle, TeleportError,
    export_bundle_with_sandbox, import_bundle_with_sandbox, prepare_sleep, push_bundle_remote,
};
use crate::workspace::{
    MAX_FILE_READ_BYTES, WorkspaceError, WorkspaceFileEntry, WorkspaceSnapshotBundle,
    capture_workspace_bundle, copy_workspace_dir, list_workspace_dir, read_workspace_file,
    resolve_cloud_path, restore_workspace_bundle,
};

const BROADCAST_CAPACITY: usize = 1024;
const SANDBOX_DEFAULT_CWD: &str = "/work";
const MAX_BROWSER_EVENT_OUTPUT_CHARS: usize = 4096;

/// Allowed Blood Browser operations accepted by `POST /v1/threads/{id}/browse`
/// and `BROWSE:` prompt directives.
pub const ALLOWED_BROWSER_OPS: &[&str] = &[
    "markdown",
    "html",
    "text",
    "links",
    "metadata",
    "tables",
    "extract",
    "evaluate",
    "screenshot",
    "pdf",
    "render",
];

/// Durable thread event broadcast in real time over SSE (`?follow=1`).
pub type ThreadEvent = EventRecord;

/// Public diff inspection response for `GET /v1/threads/{id}/diff`.
pub type ThreadDiffResponse = GitDiffReport;

/// Alias for [`ThreadDiffResponse`].
pub type ThreadDiff = GitDiffReport;

/// Public server-signed commit response for `POST /v1/threads/{id}/commit`.
pub type CommitThreadResponse = SignedGitCommit;

/// Alias for [`CommitThreadResponse`].
pub type ThreadCommitResult = SignedGitCommit;

/// Configuration used to initialize [`AppState`] and the Axum [`Router`].
#[derive(Debug, Clone)]
pub struct RunnerConfig {
    pub db_path: PathBuf,
    pub default_workspace: PathBuf,
    pub worktrees_dir: PathBuf,
    pub signing_key_path: Option<PathBuf>,
    pub sandbox_auth_dir: PathBuf,
    pub simulate_external_harnesses: bool,
    pub smortbox_url: Option<String>,
    pub smortbox_api_key: Option<String>,
    pub blood_browser_url: Option<String>,
    pub blood_browser_token: Option<String>,
    pub runner_token: Option<String>,
}

impl RunnerConfig {
    /// Creates a configuration using a workspace directory and explicit database path.
    #[must_use]
    pub fn new(db_path: PathBuf, default_workspace: PathBuf) -> Self {
        let base_dir = db_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map_or_else(|| PathBuf::from("."), PathBuf::from);
        Self {
            db_path,
            default_workspace,
            worktrees_dir: base_dir.join("worktrees"),
            signing_key_path: Some(base_dir.join("signing_ed25519.pkcs8")),
            sandbox_auth_dir: base_dir.join("sandbox-auth"),
            simulate_external_harnesses: false,
            smortbox_url: None,
            smortbox_api_key: None,
            blood_browser_url: None,
            blood_browser_token: None,
            runner_token: None,
        }
    }

    /// Configures a default remote `smortbox` microVM server URL and optional API key.
    #[must_use]
    pub fn with_smortbox(
        mut self,
        url: impl Into<String>,
        api_key: Option<String>,
    ) -> Self {
        let trimmed = url.into().trim().to_owned();
        self.smortbox_url = (!trimmed.is_empty()).then_some(trimmed);
        self.smortbox_api_key = api_key
            .map(|k| k.trim().to_owned())
            .filter(|k| !k.is_empty());
        self
    }

    /// Configures a direct `blood-browser` pool URL and optional bearer token.
    #[must_use]
    pub fn with_blood_browser(
        mut self,
        url: impl Into<String>,
        token: Option<String>,
    ) -> Self {
        let trimmed = url.into().trim().trim_end_matches('/').to_owned();
        self.blood_browser_url = (!trimmed.is_empty()).then_some(trimmed);
        self.blood_browser_token = token
            .map(|t| t.trim().to_owned())
            .filter(|t| !t.is_empty());
        self
    }

    /// Configures an optional bearer token gating HTTP API routes and `GET /metrics`.
    #[must_use]
    pub fn with_runner_token(mut self, token: Option<String>) -> Self {
        self.runner_token = token
            .map(|t| t.trim().to_owned())
            .filter(|t| !t.is_empty());
        self
    }
}

/// Shared runtime state held by the Axum router and background automation scheduler.
#[derive(Clone)]
pub struct AppState {
    inner: Arc<RunnerInner>,
}

struct RunnerInner {
    store: Store,
    signer: CommitSigner,
    default_workspace: PathBuf,
    worktrees_dir: PathBuf,
    sandbox_auth_dir: PathBuf,
    simulate_external_harnesses: bool,
    smortbox_url: Option<String>,
    smortbox_api_key: Option<String>,
    blood_browser_url: Option<String>,
    blood_browser_token: Option<String>,
    runner_token: Option<String>,
    started_at: Instant,
    http_requests_total: AtomicU64,
    event_tx: broadcast::Sender<ThreadEvent>,
    thread_sandbox_clients: Mutex<HashMap<String, SandboxClient>>,
    active_runs: Mutex<HashMap<String, watch::Sender<bool>>>,
}

impl AppState {
    /// Builds [`AppState`] from [`RunnerConfig`], initializing the signing key and `SQLite` store.
    ///
    /// # Errors
    /// Returns [`ApiError`] if loading/generating the signing key or opening `SQLite` fails.
    pub fn from_config(config: &RunnerConfig) -> Result<Self, ApiError> {
        let signer = match &config.signing_key_path {
            Some(path) => CommitSigner::load_or_generate(path, "smortbox-runner@host")?,
            None => CommitSigner::generate_ephemeral("smortbox-runner@ephemeral")?,
        };
        let store = Store::open(&config.db_path, signer.clone())?;
        let (event_tx, _) = broadcast::channel(BROADCAST_CAPACITY);
        let smortbox_url = config
            .smortbox_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let smortbox_api_key = config
            .smortbox_api_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let blood_browser_url = config
            .blood_browser_url
            .as_deref()
            .map(|s| s.trim().trim_end_matches('/'))
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let blood_browser_token = config
            .blood_browser_token
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let runner_token = config
            .runner_token
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);

        Ok(Self {
            inner: Arc::new(RunnerInner {
                store,
                signer,
                default_workspace: config.default_workspace.clone(),
                worktrees_dir: config.worktrees_dir.clone(),
                sandbox_auth_dir: config.sandbox_auth_dir.clone(),
                simulate_external_harnesses: config.simulate_external_harnesses,
                smortbox_url,
                smortbox_api_key,
                blood_browser_url,
                blood_browser_token,
                runner_token,
                started_at: Instant::now(),
                http_requests_total: AtomicU64::new(0),
                event_tx,
                thread_sandbox_clients: Mutex::new(HashMap::new()),
                active_runs: Mutex::new(HashMap::new()),
            }),
        })
    }

    /// Returns a reference to the host [`CommitSigner`].
    #[must_use]
    pub fn signer(&self) -> &CommitSigner {
        &self.inner.signer
    }

    /// Returns a reference to the durable [`Store`].
    #[must_use]
    pub fn store(&self) -> &Store {
        &self.inner.store
    }

    /// Returns the configured direct `blood-browser` pool URL, if any.
    #[must_use]
    pub fn blood_browser_url(&self) -> Option<&str> {
        self.inner.blood_browser_url.as_deref()
    }

    /// Subscribes to the runner-wide real-time [`ThreadEvent`] broadcast stream.
    #[must_use]
    pub fn subscribe_events(&self) -> broadcast::Receiver<ThreadEvent> {
        self.inner.event_tx.subscribe()
    }

    /// Returns the default configured [`SandboxClient`], if `smortbox_url` is set.
    #[must_use]
    pub fn sandbox_client(&self) -> Option<SandboxClient> {
        self.inner
            .smortbox_url
            .as_deref()
            .map(|url| SandboxClient::new(url, self.inner.smortbox_api_key.clone()))
    }

    fn resolve_sandbox_client(
        &self,
        thread_id: Option<&str>,
        url_override: Option<&str>,
        key_override: Option<&str>,
    ) -> Option<SandboxClient> {
        if let Some(url) = url_override.map(str::trim).filter(|s| !s.is_empty()) {
            let key = key_override
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .or_else(|| self.inner.smortbox_api_key.clone());
            return Some(SandboxClient::new(url, key));
        }

        if let Some(tid) = thread_id {
            let map = self
                .inner
                .thread_sandbox_clients
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(client) = map.get(tid) {
                return Some(client.clone());
            }
        }

        self.inner.smortbox_url.as_deref().map(|url| {
            let key = key_override
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .or_else(|| self.inner.smortbox_api_key.clone());
            SandboxClient::new(url, key)
        })
    }

    fn bind_thread_sandbox_client(&self, thread_id: &str, client: SandboxClient) {
        let mut map = self
            .inner
            .thread_sandbox_clients
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        map.insert(thread_id.to_owned(), client);
    }

    fn broadcast_event(&self, record: &ThreadEvent) {
        let _ = self.inner.event_tx.send(record.clone());
    }

    fn emit_persisted_event(
        &self,
        thread_id: &str,
        kind: &str,
        payload: &Value,
    ) -> Result<EventRecord, StoreError> {
        let record = self.inner.store.append_event(thread_id, kind, payload)?;
        self.broadcast_event(&record);
        Ok(record)
    }

    fn register_run(&self, thread_id: &str) -> watch::Receiver<bool> {
        let (tx, rx) = watch::channel(false);
        let mut map = self
            .inner
            .active_runs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        map.insert(thread_id.to_owned(), tx);
        rx
    }

    fn unregister_run(&self, thread_id: &str) {
        let mut map = self
            .inner
            .active_runs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        map.remove(thread_id);
    }

    fn cancel_run(&self, thread_id: &str) -> bool {
        let map = self
            .inner
            .active_runs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(tx) = map.get(thread_id) {
            let _ = tx.send(true);
            true
        } else {
            false
        }
    }
}

/// Builds the complete `smortbox-runner` Axum HTTP + SSE [`Router`].
pub fn router(state: AppState) -> Router {
    let middleware_state = state.clone();
    Router::new()
        .route("/healthz", get(healthz))
        .route("/metrics", get(prometheus_metrics))
        .route("/v1/harnesses", get(list_harnesses))
        .route("/v1/threads", get(list_threads).post(create_thread))
        .route("/v1/threads/search", get(search_threads))
        .route("/v1/threads/import", post(import_thread))
        .route(
            "/v1/threads/{id}",
            get(get_thread).patch(patch_thread).delete(delete_thread),
        )
        .route("/v1/threads/{id}/prompts", post(run_prompt))
        .route("/v1/threads/{id}/exec", post(exec_thread))
        .route("/v1/threads/{id}/browse", post(browse_thread))
        .route("/v1/threads/{id}/export", get(export_thread))
        .route(
            "/v1/threads/{id}/checkpoints",
            get(list_checkpoints).post(create_checkpoint),
        )
        .route(
            "/v1/threads/{id}/checkpoints/{checkpoint_id}/restore",
            post(restore_checkpoint),
        )
        .route("/v1/threads/{id}/fork", post(fork_thread))
        .route("/v1/threads/{id}/files", get(list_thread_files))
        .route("/v1/threads/{id}/files/content", get(get_thread_file_content))
        .route("/v1/threads/{id}/approvals", get(list_thread_approvals))
        .route(
            "/v1/threads/{id}/approvals/{approval_id}",
            post(resolve_thread_approval),
        )
        .route("/v1/threads/{id}/events", get(get_events))
        .route("/v1/threads/{id}/diff", get(get_thread_diff))
        .route("/v1/threads/{id}/commit", post(commit_thread))
        .route("/v1/threads/{id}/interrupt", post(interrupt_thread))
        .route("/v1/threads/{id}/close", post(close_thread))
        .route("/v1/threads/{id}/teleport", post(teleport_thread))
        .route("/v1/threads/{id}/side-chat", post(create_side_chat))
        .route("/v1/threads/{id}/prepare-sleep", post(prepare_sleep_handler))
        .route("/v1/swarms", post(run_swarm))
        .route(
            "/v1/environments",
            get(list_environments).post(upsert_environment),
        )
        .route(
            "/v1/credentials",
            get(list_credentials).post(upsert_credential),
        )
        .route("/v1/credentials/{provider}", delete(delete_credential))
        .route(
            "/v1/automations",
            get(list_automations).post(create_automation),
        )
        .route("/v1/automations/{id}", delete(delete_automation))
        .route("/v1/automations/{id}/run", post(run_automation_handler))
        .route("/v1/automations/{id}/runs", get(list_automation_runs))
        .route("/v1/guard/check", post(check_guard))
        .route("/v1/git/public-key", get(git_public_key))
        .route("/v1/git/sign", post(git_sign))
        .route("/v1/git/verify", post(git_verify))
        .with_state(state)
        .layer(middleware::from_fn_with_state(
            middleware_state,
            runner_request_middleware,
        ))
}

async fn runner_request_middleware(
    State(state): State<AppState>,
    req: Request,
    next: Next,
) -> Response {
    state
        .inner
        .http_requests_total
        .fetch_add(1, Ordering::Relaxed);

    if req.uri().path() != "/healthz"
        && let Some(expected) = state.inner.runner_token.as_deref()
        && !is_authorized_runner_request(req.headers(), expected)
    {
        return ApiError::unauthorized("missing or invalid runner token").into_response();
    }

    next.run(req).await
}

fn is_authorized_runner_request(headers: &HeaderMap, expected_token: &str) -> bool {
    let supplied = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|raw| raw.strip_prefix("Bearer "))
        .or_else(|| {
            headers
                .get("x-runner-token")
                .and_then(|v| v.to_str().ok())
        })
        .map(str::trim);

    supplied.is_some_and(|tok| {
        constant_time::verify_slices_are_equal(tok.as_bytes(), expected_token.as_bytes()).is_ok()
    })
}

/// Spawns a background loop that periodically runs enabled automations whose interval has elapsed.
#[must_use]
pub fn spawn_automation_scheduler(
    state: AppState,
    mut shutdown: watch::Receiver<bool>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(10));
        loop {
            tokio::select! {
                _ = shutdown.changed() => {
                    if *shutdown.borrow() {
                        break;
                    }
                }
                _ = interval.tick() => {
                    let Ok(automations) = state.inner.store.list_automations() else {
                        continue;
                    };
                    for auto in automations {
                        if !auto.enabled {
                            continue;
                        }
                        if is_automation_due(&auto) {
                            let _ = execute_automation_once(
                                &state,
                                &auto.id,
                                AutomationTrigger::Scheduled,
                            )
                            .await;
                        }
                    }
                }
            }
        }
    })
}

fn is_automation_due(auto: &AutomationRecord) -> bool {
    let Some(last_raw) = &auto.last_run_at else {
        return true;
    };
    let Ok(last) = time::OffsetDateTime::parse(
        last_raw,
        &time::format_description::well_known::Rfc3339,
    ) else {
        return true;
    };
    let elapsed = time::OffsetDateTime::now_utc() - last;
    let threshold = i64::try_from(auto.interval_seconds).unwrap_or(i64::MAX);
    elapsed.whole_seconds() >= threshold
}

/// Unified HTTP API error type mapped to appropriate status codes and JSON envelopes.
#[derive(Debug)]
pub struct ApiError {
    status: StatusCode,
    message: String,
}

impl ApiError {
    fn bad_request(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            message: message.into(),
        }
    }

    fn unauthorized(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::UNAUTHORIZED,
            message: message.into(),
        }
    }

    fn forbidden(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::FORBIDDEN,
            message: message.into(),
        }
    }

    fn not_found(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::NOT_FOUND,
            message: message.into(),
        }
    }

    fn conflict(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::CONFLICT,
            message: message.into(),
        }
    }

    fn payload_too_large(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::PAYLOAD_TOO_LARGE,
            message: message.into(),
        }
    }

    fn service_unavailable(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::SERVICE_UNAVAILABLE,
            message: message.into(),
        }
    }

    fn internal(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            message: message.into(),
        }
    }
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.status, self.message)
    }
}

impl std::error::Error for ApiError {}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (
            self.status,
            Json(json!({
                "error": self.message,
                "status": self.status.as_u16(),
            })),
        )
            .into_response()
    }
}

impl From<StoreError> for ApiError {
    fn from(value: StoreError) -> Self {
        match value {
            StoreError::NotFound(msg) => Self {
                status: StatusCode::NOT_FOUND,
                message: msg,
            },
            StoreError::Conflict(msg) => Self::conflict(msg),
            StoreError::InvalidData(msg) => Self::bad_request(msg),
            other => Self::internal(other.to_string()),
        }
    }
}

impl From<SigningError> for ApiError {
    fn from(value: SigningError) -> Self {
        match value {
            SigningError::InvalidSignature(msg) | SigningError::InvalidPublicKey(msg) => {
                Self::bad_request(msg)
            }
            other => Self::internal(other.to_string()),
        }
    }
}

impl From<GitError> for ApiError {
    fn from(value: GitError) -> Self {
        match value {
            GitError::UnsafePath(msg) | GitError::NotAGitRepo(msg) => Self::bad_request(msg),
            GitError::NothingToCommit => Self::bad_request("no staged changes to commit"),
            GitError::Signing(e) => Self::from(e),
            GitError::Sandbox(e) => Self::from(e),
            other => Self::internal(other.to_string()),
        }
    }
}

impl From<SandboxClientError> for ApiError {
    fn from(value: SandboxClientError) -> Self {
        match value {
            SandboxClientError::InvalidConfig(msg) => Self::bad_request(msg),
            SandboxClientError::Http {
                status: 404,
                message,
            } => Self {
                status: StatusCode::NOT_FOUND,
                message,
            },
            other => Self {
                status: StatusCode::BAD_GATEWAY,
                message: other.to_string(),
            },
        }
    }
}

impl From<TeleportError> for ApiError {
    fn from(value: TeleportError) -> Self {
        match value {
            TeleportError::Store(e) => Self::from(e),
            TeleportError::Git(e) => Self::from(e),
            TeleportError::Sandbox(e) => Self::from(e),
            TeleportError::InvalidState(msg) => Self::conflict(msg),
            TeleportError::Remote(msg) => Self {
                status: StatusCode::BAD_GATEWAY,
                message: msg,
            },
            TeleportError::Io(e) => Self::internal(e.to_string()),
        }
    }
}

impl From<WorkspaceError> for ApiError {
    fn from(value: WorkspaceError) -> Self {
        match value {
            WorkspaceError::NotFound(msg) => Self::not_found(msg),
            WorkspaceError::BadPath(msg)
            | WorkspaceError::NotADirectory(msg)
            | WorkspaceError::NotAFile(msg)
            | WorkspaceError::InvalidBundle(msg) => Self::bad_request(msg),
            WorkspaceError::SymlinkEscape(msg) => Self::forbidden(msg),
            WorkspaceError::LimitExceeded(msg) => Self::payload_too_large(msg),
            WorkspaceError::Io(err) => Self::internal(err.to_string()),
        }
    }
}

// ---------------------------------------------------------------------------
// Request & Response DTOs
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct ListThreadsQuery {
    #[serde(default)]
    include_side_chats: bool,
    #[serde(default)]
    include_archived: bool,
}

#[derive(Debug, Default, Deserialize)]
struct PatchThreadRequest {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    effort: Option<EffortLevel>,
    #[serde(default)]
    computer_access: Option<ComputerAccess>,
    #[serde(default)]
    archived: Option<bool>,
}

#[derive(Debug, Deserialize)]
struct SearchThreadsQuery {
    #[serde(default)]
    q: String,
    #[serde(default)]
    include_archived: bool,
    #[serde(default = "default_search_limit")]
    limit: usize,
}

const fn default_search_limit() -> usize {
    25
}

#[derive(Debug, Deserialize)]
struct ExportThreadQuery {
    #[serde(default = "default_export_format")]
    format: String,
}

fn default_export_format() -> String {
    "markdown".to_owned()
}

/// JSON session export envelope returned by `GET /v1/threads/{id}/export?format=json`.
#[derive(Debug, Serialize, Deserialize)]
pub struct ThreadExportJson {
    pub thread: ThreadRecord,
    pub events: Vec<EventRecord>,
    pub approvals: Vec<ApprovalRecord>,
    pub exported_at: String,
}

#[derive(Debug, Deserialize)]
struct ThreadBrowseRequest {
    op: String,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    html: Option<String>,
    #[serde(default)]
    spec: Option<Value>,
    #[serde(default)]
    script: Option<String>,
    #[serde(default)]
    selector: Option<String>,
    #[serde(default)]
    smortbox_url: Option<String>,
    #[serde(default)]
    smortbox_api_key: Option<String>,
}

/// Response returned by `POST /v1/threads/{id}/browse`.
#[derive(Debug, Serialize, Deserialize)]
pub struct ThreadBrowseResponse {
    pub ok: bool,
    pub op: String,
    pub content_type: String,
    pub content: Option<Value>,
    pub base64: Option<String>,
    pub bytes_len: usize,
}

#[derive(Debug, Deserialize)]
struct ListAutomationRunsQuery {
    #[serde(default = "default_automation_runs_limit")]
    limit: usize,
}

const fn default_automation_runs_limit() -> usize {
    50
}

#[derive(Debug, Deserialize)]
struct CreateThreadRequest {
    title: Option<String>,
    #[serde(default = "default_harness")]
    harness: HarnessKind,
    #[serde(default)]
    mode: Option<ExecutionMode>,
    model: Option<String>,
    #[serde(default)]
    effort: EffortLevel,
    workspace_path: Option<String>,
    git_branch: Option<String>,
    sandbox_id: Option<String>,
    environment_name: Option<String>,
    computer_access: Option<ComputerAccess>,
    #[serde(default)]
    smortbox_url: Option<String>,
    #[serde(default)]
    smortbox_api_key: Option<String>,
    #[serde(default)]
    sandbox_image: Option<String>,
    #[serde(default)]
    sandbox_cpus: Option<u32>,
    #[serde(default)]
    sandbox_memory_mb: Option<u32>,
}

const fn default_harness() -> HarnessKind {
    HarnessKind::Mock
}

#[derive(Debug, Deserialize)]
struct PromptRequest {
    prompt: String,
    command_preview: Option<String>,
    #[serde(default)]
    command: Option<String>,
    model: Option<String>,
    effort: Option<EffortLevel>,
    #[serde(default)]
    smortbox_url: Option<String>,
    #[serde(default)]
    smortbox_api_key: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct PromptResponse {
    pub thread: ThreadRecord,
    pub events: Vec<EventRecord>,
    pub guard_blocked: bool,
    pub guard_decision: Option<GuardDecision>,
    #[serde(default)]
    pub pending_approval_id: Option<String>,
    pub interrupted: bool,
}

#[derive(Debug, Deserialize)]
struct ThreadExecRequest {
    command: String,
    #[serde(default)]
    workdir: Option<String>,
    #[serde(default)]
    smortbox_url: Option<String>,
    #[serde(default)]
    smortbox_api_key: Option<String>,
}

/// Response returned by `POST /v1/threads/{id}/exec`.
#[derive(Debug, Serialize, Deserialize)]
pub struct ThreadExecResponse {
    pub ok: bool,
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub guard_blocked: bool,
    pub approval_required: bool,
    pub approval_id: Option<String>,
    #[serde(default)]
    pub pending_approval_id: Option<String>,
    pub guard_decision: GuardDecision,
}

/// Human decision submitted to `POST /v1/threads/{id}/approvals/{approval_id}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalDecision {
    Approve,
    Deny,
}

#[derive(Debug, Deserialize)]
struct ResolveApprovalRequest {
    decision: ApprovalDecision,
    #[serde(default)]
    smortbox_url: Option<String>,
    #[serde(default)]
    smortbox_api_key: Option<String>,
}

/// Response returned by `POST /v1/threads/{id}/approvals/{approval_id}`.
#[derive(Debug, Serialize, Deserialize)]
pub struct ResolveApprovalResponse {
    pub approval: ApprovalRecord,
    pub stdout: String,
    pub stderr: String,
    pub exit_code: Option<i32>,
    pub ok: bool,
}

#[derive(Debug, Default, Deserialize)]
struct SandboxClientQuery {
    #[serde(default)]
    smortbox_url: Option<String>,
    #[serde(default)]
    smortbox_api_key: Option<String>,
}

#[derive(Debug, Deserialize)]
struct UpsertCredentialRequest {
    provider: String,
    #[serde(default)]
    label: Option<String>,
    credentials: Value,
}

#[derive(Debug, Deserialize)]
struct EventsQuery {
    after_seq: Option<i64>,
    #[serde(default, deserialize_with = "deserialize_opt_bool_or_int")]
    follow: Option<bool>,
}

#[derive(Debug, Deserialize)]
struct CommitThreadRequest {
    message: String,
    #[serde(default)]
    paths: Option<Vec<String>>,
    #[serde(default)]
    author_name: Option<String>,
    #[serde(default)]
    author_email: Option<String>,
    #[serde(default)]
    allow_empty: bool,
    #[serde(default)]
    smortbox_url: Option<String>,
    #[serde(default)]
    smortbox_api_key: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct CloseThreadRequest {
    #[serde(default)]
    keep_worktree: bool,
}

#[derive(Debug, Default, Deserialize)]
struct TeleportThreadRequest {
    target_mode: Option<ExecutionMode>,
    target_workspace_path: Option<String>,
    target_url: Option<String>,
    target_sandbox_id: Option<String>,
    target_environment_name: Option<String>,
    #[serde(default)]
    smortbox_url: Option<String>,
    #[serde(default)]
    smortbox_api_key: Option<String>,
    #[serde(default)]
    export_only: bool,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct TeleportResponse {
    pub bundle: TeleportBundle,
    pub target_thread: Option<ThreadRecord>,
}

#[derive(Debug, Deserialize)]
struct ImportThreadRequest {
    bundle: TeleportBundle,
    #[serde(default)]
    target_mode: ExecutionMode,
    target_workspace_path: Option<String>,
    target_sandbox_id: Option<String>,
    target_environment_name: Option<String>,
    #[serde(default)]
    smortbox_url: Option<String>,
    #[serde(default)]
    smortbox_api_key: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct SideChatRequest {
    title: Option<String>,
    prompt: Option<String>,
    model: Option<String>,
    effort: Option<EffortLevel>,
    up_to_seq: Option<i64>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct SideChatResponse {
    pub thread: ThreadRecord,
    pub forked_events_count: usize,
    pub prompt_result: Option<PromptResponse>,
}

#[derive(Debug, Deserialize)]
struct SwarmRequest {
    name: Option<String>,
    prompt: String,
    workspace_path: Option<String>,
    environment_name: Option<String>,
    computer_access: Option<ComputerAccess>,
    #[serde(default)]
    mode: Option<ExecutionMode>,
    #[serde(default)]
    source_sandbox_id: Option<String>,
    #[serde(default)]
    smortbox_url: Option<String>,
    #[serde(default)]
    smortbox_api_key: Option<String>,
    #[serde(default)]
    sandbox_image: Option<String>,
    #[serde(default)]
    sandbox_cpus: Option<u32>,
    #[serde(default)]
    sandbox_memory_mb: Option<u32>,
    targets: Vec<SwarmTarget>,
}

#[derive(Debug, Clone, Deserialize)]
struct SwarmTarget {
    harness: HarnessKind,
    #[serde(default)]
    mode: Option<ExecutionMode>,
    model: Option<String>,
    #[serde(default)]
    effort: EffortLevel,
    title: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct SwarmWorkerResult {
    pub harness: HarnessKind,
    pub mode: ExecutionMode,
    pub thread: ThreadRecord,
    pub events_count: usize,
    pub guard_blocked: bool,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct SwarmResponse {
    pub swarm_id: String,
    pub name: String,
    pub prompt: String,
    #[serde(default)]
    pub source_sandbox_id: Option<String>,
    #[serde(default)]
    pub forked_sandbox_ids: Vec<String>,
    pub results: Vec<SwarmWorkerResult>,
}

#[derive(Debug, Default, Deserialize)]
struct PrepareSleepRequest {
    auth_dir: Option<String>,
    #[serde(default)]
    smortbox_url: Option<String>,
    #[serde(default)]
    smortbox_api_key: Option<String>,
}

#[derive(Debug, Deserialize)]
struct CreateAutomationRequest {
    name: String,
    #[serde(default = "default_harness")]
    harness: HarnessKind,
    #[serde(default)]
    mode: ExecutionMode,
    model: Option<String>,
    #[serde(default)]
    effort: EffortLevel,
    prompt: String,
    workspace_path: Option<String>,
    environment_name: Option<String>,
    #[serde(default)]
    computer_access: ComputerAccess,
    #[serde(default = "default_interval_seconds")]
    interval_seconds: u64,
    #[serde(default = "default_true")]
    enabled: bool,
}

const fn default_interval_seconds() -> u64 {
    3600
}

const fn default_true() -> bool {
    true
}

#[derive(Debug, Serialize, Deserialize)]
pub struct AutomationRunResponse {
    pub automation: AutomationRecord,
    pub thread: ThreadRecord,
    pub events: Vec<EventRecord>,
    #[serde(default)]
    pub run: Option<AutomationRunRecord>,
}

#[derive(Debug, Deserialize)]
struct GuardCheckRequest {
    command: String,
    #[serde(default)]
    computer_access: ComputerAccess,
}

#[derive(Debug, Deserialize)]
struct GitSignRequest {
    payload: String,
    namespace: Option<String>,
}

#[derive(Debug, Deserialize)]
struct GitVerifyRequest {
    payload: String,
    signature: String,
    namespace: Option<String>,
    public_key: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct GitVerifyResponse {
    pub valid: bool,
    pub fingerprint: String,
}

#[derive(Debug, Default, Deserialize)]
struct CreateCheckpointRequest {
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    smortbox_url: Option<String>,
    #[serde(default)]
    smortbox_api_key: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ListCheckpointsQuery {
    #[serde(default = "default_checkpoints_limit")]
    limit: usize,
}

const fn default_checkpoints_limit() -> usize {
    50
}

/// Response envelope returned by `GET /v1/threads/{id}/checkpoints`.
#[derive(Debug, Serialize, Deserialize)]
pub struct ListCheckpointsResponse {
    pub checkpoints: Vec<CheckpointRecord>,
}

#[derive(Debug, Default, Deserialize)]
struct RestoreCheckpointRequest {
    #[serde(default)]
    smortbox_url: Option<String>,
    #[serde(default)]
    smortbox_api_key: Option<String>,
}

/// Response returned by `POST /v1/threads/{id}/checkpoints/{checkpoint_id}/restore`.
#[derive(Debug, Serialize, Deserialize)]
pub struct RestoreCheckpointResponse {
    pub restored: bool,
    pub checkpoint: CheckpointRecord,
    pub files_restored: usize,
}

#[derive(Debug, Default, Deserialize)]
struct ForkThreadRequest {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    harness: Option<HarnessKind>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    effort: Option<EffortLevel>,
    #[serde(default)]
    up_to_event_id: Option<i64>,
    #[serde(default)]
    smortbox_url: Option<String>,
    #[serde(default)]
    smortbox_api_key: Option<String>,
}

/// Response returned by `POST /v1/threads/{id}/fork`.
#[derive(Debug, Serialize, Deserialize)]
pub struct ForkThreadResponse {
    pub thread: ThreadRecord,
    pub copied_events: usize,
    pub forked_from: String,
}

#[derive(Debug, Default, Deserialize)]
struct ListFilesQuery {
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    smortbox_url: Option<String>,
    #[serde(default)]
    smortbox_api_key: Option<String>,
}

/// Response returned by `GET /v1/threads/{id}/files`.
#[derive(Debug, Serialize, Deserialize)]
pub struct ListFilesResponse {
    pub path: String,
    pub entries: Vec<WorkspaceFileEntry>,
}

#[derive(Debug, Deserialize)]
struct FileContentQuery {
    path: String,
    #[serde(default)]
    smortbox_url: Option<String>,
    #[serde(default)]
    smortbox_api_key: Option<String>,
}

/// Response returned by `GET /v1/threads/{id}/files/content`.
#[derive(Debug, Serialize, Deserialize)]
pub struct FileContentResponse {
    pub path: String,
    pub content: Option<String>,
    pub base64: Option<String>,
    pub is_binary: bool,
    pub bytes_len: usize,
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

async fn healthz() -> Json<Value> {
    Json(json!({
        "status": "ok",
        "service": "smortbox-runner",
        "version": env!("CARGO_PKG_VERSION"),
    }))
}

async fn prometheus_metrics(State(state): State<AppState>) -> Result<Response, ApiError> {
    let snap = state.inner.store.metrics_snapshot()?;
    let http_requests = state.inner.http_requests_total.load(Ordering::Relaxed);
    let uptime_seconds = state.inner.started_at.elapsed().as_secs();

    let mut out = String::with_capacity(1024);
    let _ = writeln!(
        out,
        "# HELP smortbox_runner_threads_total Total persisted threads grouped by execution mode."
    );
    let _ = writeln!(out, "# TYPE smortbox_runner_threads_total gauge");
    let _ = writeln!(
        out,
        "smortbox_runner_threads_total{{mode=\"local\"}} {}",
        snap.threads_local
    );
    let _ = writeln!(
        out,
        "smortbox_runner_threads_total{{mode=\"worktree\"}} {}",
        snap.threads_worktree
    );
    let _ = writeln!(
        out,
        "smortbox_runner_threads_total{{mode=\"cloud\"}} {}",
        snap.threads_cloud
    );

    let _ = writeln!(
        out,
        "# HELP smortbox_runner_archived_threads_total Total archived threads."
    );
    let _ = writeln!(out, "# TYPE smortbox_runner_archived_threads_total gauge");
    let _ = writeln!(
        out,
        "smortbox_runner_archived_threads_total {}",
        snap.archived_threads_total
    );

    let _ = writeln!(
        out,
        "# HELP smortbox_runner_checkpoints_total Total persisted thread checkpoints."
    );
    let _ = writeln!(out, "# TYPE smortbox_runner_checkpoints_total gauge");
    let _ = writeln!(
        out,
        "smortbox_runner_checkpoints_total {}",
        snap.checkpoints_total
    );

    let _ = writeln!(
        out,
        "# HELP smortbox_runner_approvals_pending Pending Command Guard approval requests."
    );
    let _ = writeln!(out, "# TYPE smortbox_runner_approvals_pending gauge");
    let _ = writeln!(
        out,
        "smortbox_runner_approvals_pending {}",
        snap.approvals_pending
    );

    let _ = writeln!(
        out,
        "# HELP smortbox_runner_automations_total Total configured scheduled automations."
    );
    let _ = writeln!(out, "# TYPE smortbox_runner_automations_total gauge");
    let _ = writeln!(
        out,
        "smortbox_runner_automations_total {}",
        snap.automations_total
    );

    let _ = writeln!(
        out,
        "# HELP smortbox_runner_automation_runs_total Total recorded automation runs."
    );
    let _ = writeln!(out, "# TYPE smortbox_runner_automation_runs_total counter");
    let _ = writeln!(
        out,
        "smortbox_runner_automation_runs_total {}",
        snap.automation_runs_total
    );

    let _ = writeln!(
        out,
        "# HELP smortbox_runner_http_requests_total Total HTTP requests handled by smortbox-runner."
    );
    let _ = writeln!(out, "# TYPE smortbox_runner_http_requests_total counter");
    let _ = writeln!(out, "smortbox_runner_http_requests_total {http_requests}");

    let _ = writeln!(
        out,
        "# HELP smortbox_runner_uptime_seconds Runner process uptime in seconds."
    );
    let _ = writeln!(out, "# TYPE smortbox_runner_uptime_seconds gauge");
    let _ = writeln!(out, "smortbox_runner_uptime_seconds {uptime_seconds}");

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

async fn list_harnesses() -> Json<Vec<HarnessDescriptor>> {
    let descriptors = HarnessKind::all()
        .into_iter()
        .map(HarnessKind::descriptor)
        .collect();
    Json(descriptors)
}

async fn list_threads(
    State(state): State<AppState>,
    Query(query): Query<ListThreadsQuery>,
) -> Result<Json<Vec<ThreadRecord>>, ApiError> {
    let threads = state
        .inner
        .store
        .list_threads_filtered(query.include_side_chats, query.include_archived)?;
    Ok(Json(threads))
}

async fn search_threads(
    State(state): State<AppState>,
    Query(query): Query<SearchThreadsQuery>,
) -> Result<Json<Vec<ThreadSearchHit>>, ApiError> {
    let limit = query.limit.clamp(1, 200);
    let hits = state
        .inner
        .store
        .search_threads(&query.q, query.include_archived, limit)?;
    Ok(Json(hits))
}

async fn create_thread(
    State(state): State<AppState>,
    Json(req): Json<CreateThreadRequest>,
) -> Result<(StatusCode, Json<ThreadRecord>), ApiError> {
    let thread = create_thread_internal(&state, req, None, false).await?;
    Ok((StatusCode::CREATED, Json(thread)))
}

async fn create_thread_internal(
    state: &AppState,
    req: CreateThreadRequest,
    parent_thread_id: Option<String>,
    is_side_chat: bool,
) -> Result<ThreadRecord, ApiError> {
    let env_defaults = if let Some(env_name) = &req.environment_name {
        state
            .inner
            .store
            .resolve_environment(env_name)?
            .map(|(rec, _)| rec)
    } else {
        None
    };

    let mode = req
        .mode
        .or_else(|| env_defaults.as_ref().map(|e| e.default_mode))
        .unwrap_or(ExecutionMode::Local);
    let computer_access = req
        .computer_access
        .or_else(|| env_defaults.as_ref().map(|e| e.default_computer_access))
        .unwrap_or(ComputerAccess::Ask);
    let model = req
        .model
        .as_deref()
        .map(str::trim)
        .filter(|m| !m.is_empty())
        .map_or_else(|| req.harness.default_model().to_owned(), ToOwned::to_owned);

    let id = generate_id("thr");
    let title = req
        .title
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map_or_else(
            || format!("{} thread {}", req.harness.display_name(), id),
            ToOwned::to_owned,
        );

    let (sandbox_client, sandbox_id, provisioned_sandbox) =
        provision_thread_sandbox(state, mode, &id, &req).await?;

    let (workspace_path, repo_root, git_branch) = resolve_thread_workspace(
        state,
        mode,
        &id,
        req.workspace_path,
        req.git_branch,
        sandbox_id.is_some() && sandbox_client.is_some(),
    )
    .await?;

    let record = state.inner.store.create_thread(&NewThreadInput {
        id: id.clone(),
        title,
        harness: req.harness,
        mode,
        model,
        effort: req.effort,
        workspace_path,
        repo_root,
        git_branch,
        sandbox_id,
        environment_name: req.environment_name,
        computer_access,
        parent_thread_id,
        is_side_chat,
        state: ThreadState::Idle,
        native_session_id: None,
    })?;

    if req.smortbox_url.is_some()
        && let Some(client) = sandbox_client
    {
        state.bind_thread_sandbox_client(&record.id, client);
    }

    emit_thread_created_events(state, &record, provisioned_sandbox.as_ref())?;
    Ok(record)
}

async fn provision_thread_sandbox(
    state: &AppState,
    mode: ExecutionMode,
    thread_id: &str,
    req: &CreateThreadRequest,
) -> Result<
    (
        Option<SandboxClient>,
        Option<String>,
        Option<crate::sandbox_client::SandboxInfo>,
    ),
    ApiError,
> {
    let supplied_sandbox_id = req
        .sandbox_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    if mode != ExecutionMode::Cloud {
        return Ok((None, supplied_sandbox_id, None));
    }

    let sandbox_client = state.resolve_sandbox_client(
        None,
        req.smortbox_url.as_deref(),
        req.smortbox_api_key.as_deref(),
    );

    if supplied_sandbox_id.is_none()
        && let Some(client) = sandbox_client.clone()
    {
        let sbx_name = format!("thr-{thread_id}");
        let img = req.sandbox_image.clone();
        let cpus = req.sandbox_cpus;
        let mem = req.sandbox_memory_mb;
        let info = tokio::task::spawn_blocking(move || {
            client.create_sandbox(&sbx_name, img.as_deref(), cpus, mem)
        })
        .await
        .map_err(|e| ApiError::internal(format!("sandbox provision task panicked: {e}")))??;
        let sbx_id = info.id.clone();
        return Ok((sandbox_client, Some(sbx_id), Some(info)));
    }

    Ok((sandbox_client, supplied_sandbox_id, None))
}

fn emit_thread_created_events(
    state: &AppState,
    record: &ThreadRecord,
    provisioned_sandbox: Option<&crate::sandbox_client::SandboxInfo>,
) -> Result<(), ApiError> {
    let _ = state.emit_persisted_event(
        &record.id,
        "thread.created",
        &json!({
            "harness": record.harness,
            "mode": record.mode,
            "model": record.model,
            "effort": record.effort,
            "git_branch": record.git_branch,
            "sandbox_id": record.sandbox_id,
            "is_side_chat": record.is_side_chat,
        }),
    )?;

    if let Some(sbx) = provisioned_sandbox {
        let _ = state.emit_persisted_event(
            &record.id,
            "sandbox.provisioned",
            &json!({
                "sandbox_id": sbx.id,
                "name": sbx.name,
                "image": sbx.image,
                "cpus": sbx.cpus,
                "memory_mb": sbx.memory_mb,
                "state": sbx.state,
            }),
        )?;
    }
    Ok(())
}

async fn resolve_thread_workspace(
    state: &AppState,
    mode: ExecutionMode,
    thread_id: &str,
    workspace_path: Option<String>,
    git_branch: Option<String>,
    has_live_sandbox: bool,
) -> Result<(String, Option<String>, Option<String>), ApiError> {
    if mode == ExecutionMode::Cloud && has_live_sandbox && workspace_path.is_none() {
        return Ok((SANDBOX_DEFAULT_CWD.to_owned(), None, git_branch));
    }

    let requested_ws = workspace_path
        .map_or_else(|| state.inner.default_workspace.clone(), PathBuf::from);

    if mode == ExecutionMode::Worktree {
        let worktrees_dir = state.inner.worktrees_dir.clone();
        let tid = thread_id.to_owned();
        let req_branch = git_branch;
        let ws_clone = requested_ws;
        let wt = tokio::task::spawn_blocking(move || {
            create_worktree(&ws_clone, &worktrees_dir, &tid, req_branch.as_deref(), None)
        })
        .await
        .map_err(|e| ApiError::internal(format!("worktree task panicked: {e}")))??;

        return Ok((
            wt.path.to_string_lossy().into_owned(),
            Some(wt.repo_root.to_string_lossy().into_owned()),
            Some(wt.branch),
        ));
    }

    let branch = if is_git_repo(&requested_ws) {
        inspect_repo(&requested_ws)
            .ok()
            .map(|i| i.branch)
            .or(git_branch)
    } else {
        git_branch
    };
    Ok((requested_ws.to_string_lossy().into_owned(), None, branch))
}

async fn get_thread(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<ThreadRecord>, ApiError> {
    let thread = state.inner.store.get_thread(&id)?;
    Ok(Json(thread))
}

async fn patch_thread(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<PatchThreadRequest>,
) -> Result<Json<ThreadRecord>, ApiError> {
    let updated = state.inner.store.update_thread(
        &id,
        req.title.as_deref(),
        req.model.as_deref(),
        req.effort,
        req.computer_access,
        req.archived,
    )?;
    let _ = state.emit_persisted_event(
        &updated.id,
        "thread.updated",
        &json!({
            "title": updated.title,
            "model": updated.model,
            "effort": updated.effort,
            "computer_access": updated.computer_access,
            "archived": updated.archived,
        }),
    )?;
    let fresh = state.inner.store.get_thread(&updated.id)?;
    Ok(Json(fresh))
}

async fn export_thread(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<ExportThreadQuery>,
) -> Result<Response, ApiError> {
    let thread = state.inner.store.get_thread(&id)?;
    let events = state.inner.store.list_events(&id, None, None)?;
    let approvals = state.inner.store.list_approvals(&id)?;
    let exported_at = now_rfc3339();

    match query.format.trim().to_ascii_lowercase().as_str() {
        "json" => Ok((
            StatusCode::OK,
            Json(ThreadExportJson {
                thread,
                events,
                approvals,
                exported_at,
            }),
        )
            .into_response()),
        "markdown" | "md" => {
            let markdown = render_thread_markdown(&thread, &events, &approvals, &exported_at);
            Ok((
                StatusCode::OK,
                [(header::CONTENT_TYPE, "text/markdown; charset=utf-8")],
                markdown,
            )
                .into_response())
        }
        other => Err(ApiError::bad_request(format!(
            "unsupported export format `{other}`: expected `markdown` or `json`"
        ))),
    }
}

async fn browse_thread(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<ThreadBrowseRequest>,
) -> Result<Json<ThreadBrowseResponse>, ApiError> {
    let thread = state.inner.store.get_thread(&id)?;
    if matches!(thread.state, ThreadState::Closed | ThreadState::Teleported) {
        return Err(ApiError::conflict(format!(
            "thread {id} is in state `{}` and cannot run browser operations",
            thread.state
        )));
    }
    let response = execute_thread_browse(&state, &thread, &req, None).await?;
    Ok(Json(response))
}

async fn delete_thread(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let _ = state.cancel_run(&id);
    let deleted = state.inner.store.delete_thread(&id)?;
    cleanup_thread_worktree(&deleted).await;
    Ok(Json(json!({ "deleted": true, "id": deleted.id })))
}

async fn run_prompt(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<PromptRequest>,
) -> Result<Json<PromptResponse>, ApiError> {
    let response = execute_prompt_internal(&state, &id, req).await?;
    Ok(Json(response))
}

struct TurnSummary {
    native_session_id: Option<String>,
    guard_blocked: bool,
    last_guard_decision: Option<GuardDecision>,
    pending_approval_id: Option<String>,
    interrupted: bool,
}

async fn execute_prompt_internal(
    state: &AppState,
    thread_id: &str,
    req: PromptRequest,
) -> Result<PromptResponse, ApiError> {
    if req.prompt.trim().is_empty() {
        return Err(ApiError::bad_request("prompt must not be empty"));
    }

    let mut thread = state.inner.store.get_thread(thread_id)?;
    if matches!(thread.state, ThreadState::Closed | ThreadState::Teleported) {
        return Err(ApiError::conflict(format!(
            "thread {thread_id} is in state `{}` and cannot accept prompts",
            thread.state
        )));
    }

    if req.model.is_some() || req.effort.is_some() {
        thread = state.inner.store.update_thread_model_effort(
            thread_id,
            req.model.as_deref(),
            req.effort,
        )?;
    }

    let mut produced_events = vec![state.emit_persisted_event(
        thread_id,
        "user.prompt",
        &json!({
            "prompt": req.prompt,
            "model": thread.model,
            "effort": thread.effort,
        }),
    )?];

    if let Some(blocked_resp) =
        check_command_preview(state, &thread, req.command_preview.as_deref(), &mut produced_events)?
    {
        return Ok(blocked_resp);
    }

    let mut extra_env = resolve_thread_env(state, thread.environment_name.as_deref())?;
    inject_blood_browser_harness_env(state, &thread, &mut extra_env);
    let _ = state.inner.store.update_thread_state(
        thread_id,
        ThreadState::Running,
        thread.native_session_id.as_deref(),
    )?;

    let mut cancel_rx = state.register_run(thread_id);
    let live_sandbox = resolve_live_sandbox_for_prompt(state, &thread, &req);
    let req_smortbox_url = req.smortbox_url.clone();
    let req_smortbox_api_key = req.smortbox_api_key.clone();
    let turn_req = build_prompt_turn_request(state, &thread, req.prompt, extra_env);

    let summary = if let Some((sandbox_id, client)) = live_sandbox {
        execute_cloud_sandbox_turn(
            state,
            &thread,
            &turn_req,
            req.command.as_deref(),
            &sandbox_id,
            &client,
            req_smortbox_url.as_deref(),
            req_smortbox_api_key.as_deref(),
            &mut cancel_rx,
            &mut produced_events,
        )
        .await?
    } else {
        execute_local_harness_turn(
            state,
            &thread,
            &turn_req,
            req_smortbox_url.as_deref(),
            req_smortbox_api_key.as_deref(),
            &mut cancel_rx,
            &mut produced_events,
        )
        .await?
    };

    state.unregister_run(thread_id);
    finalize_prompt_response(state, &thread, summary, produced_events)
}

fn build_prompt_turn_request(
    state: &AppState,
    thread: &ThreadRecord,
    prompt: String,
    extra_env: BTreeMap<String, String>,
) -> HarnessTurnRequest {
    HarnessTurnRequest {
        thread_id: thread.id.clone(),
        harness: thread.harness,
        model: thread.model.clone(),
        effort: thread.effort.as_str().to_owned(),
        mode: thread.mode.as_str().to_owned(),
        prompt,
        workspace_path: PathBuf::from(&thread.workspace_path),
        native_session_id: thread.native_session_id.clone(),
        computer_access: thread.computer_access,
        extra_env,
        simulate_external: state.inner.simulate_external_harnesses,
    }
}

fn finalize_prompt_response(
    state: &AppState,
    thread: &ThreadRecord,
    summary: TurnSummary,
    produced_events: Vec<EventRecord>,
) -> Result<PromptResponse, ApiError> {
    let next_state = if summary.interrupted {
        ThreadState::Paused
    } else {
        ThreadState::Idle
    };
    let updated = state.inner.store.update_thread_state(
        &thread.id,
        next_state,
        summary
            .native_session_id
            .as_deref()
            .or(thread.native_session_id.as_deref()),
    )?;

    Ok(PromptResponse {
        thread: updated,
        events: produced_events,
        guard_blocked: summary.guard_blocked,
        guard_decision: summary.last_guard_decision,
        pending_approval_id: summary.pending_approval_id,
        interrupted: summary.interrupted,
    })
}

fn resolve_live_sandbox_for_prompt(
    state: &AppState,
    thread: &ThreadRecord,
    req: &PromptRequest,
) -> Option<(String, SandboxClient)> {
    if thread.mode != ExecutionMode::Cloud {
        return None;
    }
    let sid = thread.sandbox_id.clone()?;
    let client = state.resolve_sandbox_client(
        Some(&thread.id),
        req.smortbox_url.as_deref(),
        req.smortbox_api_key.as_deref(),
    )?;
    Some((sid, client))
}

fn inject_blood_browser_harness_env(
    state: &AppState,
    thread: &ThreadRecord,
    extra_env: &mut BTreeMap<String, String>,
) {
    if let Some(url) = state.inner.blood_browser_url.as_deref() {
        extra_env.insert("SMORTBOX_BLOOD_BROWSER_URL".to_owned(), url.to_owned());
        if is_trusted_browser_harness(thread.harness, thread.computer_access)
            && !state.inner.simulate_external_harnesses
            && let Some(token) = state.inner.blood_browser_token.as_deref()
        {
            extra_env.insert("SMORTBOX_BLOOD_BROWSER_TOKEN".to_owned(), token.to_owned());
        }
    }
}

async fn execute_local_harness_turn(
    state: &AppState,
    thread: &ThreadRecord,
    turn_req: &HarnessTurnRequest,
    smortbox_url: Option<&str>,
    smortbox_api_key: Option<&str>,
    cancel_rx: &mut watch::Receiver<bool>,
    produced_events: &mut Vec<EventRecord>,
) -> Result<TurnSummary, ApiError> {
    let thread_id = thread.id.as_str();
    let browse_directive = (turn_req.harness == HarnessKind::Mock || turn_req.simulate_external)
        .then(|| extract_directive(&turn_req.prompt, "BROWSE:"))
        .flatten();
    let mut deferred_completion: Option<HarnessEvent> = None;
    let mut last_guard_decision = None;
    let mut pending_approval_id = None;

    let outcome = execute_turn(turn_req, cancel_rx, |ev| {
        if browse_directive.is_some() && matches!(ev, HarnessEvent::TurnCompleted { .. }) {
            deferred_completion = Some(ev);
            return;
        }
        let mut ask_approval: Option<(String, GuardDecision)> = None;
        if let HarnessEvent::GuardEvaluated {
            ref command,
            ref decision,
        } = ev
        {
            last_guard_decision = Some(decision.clone());
            if decision.verdict == GuardVerdict::Ask {
                ask_approval = Some((command.clone(), decision.clone()));
            }
        }
        let kind = ev.kind();
        let payload = serde_json::to_value(&ev).unwrap_or_else(|_| json!({}));
        if let Ok(rec) = state.emit_persisted_event(thread_id, kind, &payload) {
            produced_events.push(rec);
        }
        if let Some((cmd, dec)) = ask_approval
            && let Ok((apr, ev_rec)) = create_and_emit_pending_approval(state, thread_id, &cmd, &dec)
        {
            pending_approval_id = Some(apr.id);
            produced_events.push(ev_rec);
        }
    })
    .await;

    if !outcome.guard_blocked
        && !outcome.interrupted
        && let Some(spec) = browse_directive
    {
        execute_browse_directive(
            state,
            thread,
            &spec,
            smortbox_url,
            smortbox_api_key,
            produced_events,
        )
        .await?;
    }

    if let Some(ev) = deferred_completion {
        let kind = ev.kind();
        let payload = serde_json::to_value(&ev).unwrap_or_else(|_| json!({}));
        produced_events.push(state.emit_persisted_event(thread_id, kind, &payload)?);
    }

    Ok(TurnSummary {
        native_session_id: outcome.native_session_id,
        guard_blocked: outcome.guard_blocked,
        last_guard_decision,
        pending_approval_id,
        interrupted: outcome.interrupted,
    })
}

#[allow(clippy::too_many_arguments)]
async fn execute_cloud_sandbox_turn(
    state: &AppState,
    thread: &ThreadRecord,
    turn_req: &HarnessTurnRequest,
    explicit_command: Option<&str>,
    sandbox_id: &str,
    client: &SandboxClient,
    smortbox_url: Option<&str>,
    smortbox_api_key: Option<&str>,
    cancel_rx: &mut watch::Receiver<bool>,
    produced_events: &mut Vec<EventRecord>,
) -> Result<TurnSummary, ApiError> {
    let invocation = build_invocation(turn_req);
    let native_session_id = turn_req
        .native_session_id
        .clone()
        .unwrap_or_else(|| format!("{}-cloud-{}", thread.harness.as_str(), thread.id));
    let remote_cwd = resolve_sandbox_cwd(&thread.workspace_path);

    emit_cloud_turn_header(
        state,
        thread,
        sandbox_id,
        &native_session_id,
        &invocation,
        produced_events,
    )?;

    if *cancel_rx.borrow() {
        return Ok(TurnSummary {
            native_session_id: Some(native_session_id),
            guard_blocked: false,
            last_guard_decision: None,
            pending_approval_id: None,
            interrupted: true,
        });
    }

    let edit_directive = extract_directive(&turn_req.prompt, "EDIT_FILE:");
    let browse_directive = extract_directive(&turn_req.prompt, "BROWSE:");
    let selected_cmd = select_cloud_command(
        thread,
        turn_req,
        &invocation,
        explicit_command,
        edit_directive.is_some() || browse_directive.is_some(),
    );

    let mut guard_blocked = false;
    let mut last_guard_decision = None;
    let mut pending_approval_id = None;
    let mut interrupted = false;

    if let Some((cmd, env)) = selected_cmd {
        let cmd_outcome = run_guarded_sandbox_command(
            state,
            thread,
            sandbox_id,
            client,
            &cmd,
            remote_cwd,
            &env,
            cancel_rx,
            produced_events,
        )
        .await?;
        guard_blocked = cmd_outcome.blocked;
        last_guard_decision = Some(cmd_outcome.decision);
        pending_approval_id = cmd_outcome.pending_approval_id;
        interrupted = cmd_outcome.interrupted;
    }

    if !guard_blocked && !interrupted {
        run_cloud_post_command_directives(
            state,
            thread,
            sandbox_id,
            client,
            remote_cwd,
            edit_directive.as_deref(),
            browse_directive.as_deref(),
            smortbox_url,
            smortbox_api_key,
            produced_events,
        )
        .await?;
    }

    if interrupted || *cancel_rx.borrow() {
        return Ok(TurnSummary {
            native_session_id: Some(native_session_id),
            guard_blocked,
            last_guard_decision,
            pending_approval_id,
            interrupted: true,
        });
    }

    produced_events.push(state.emit_persisted_event(
        &thread.id,
        "turn.completed",
        &json!({
            "type": "turn_completed",
            "summary": format!(
                "{} cloud turn finished on sandbox {sandbox_id}",
                thread.harness.display_name()
            ),
            "native_session_id": native_session_id,
            "sandbox_id": sandbox_id,
        }),
    )?);

    Ok(TurnSummary {
        native_session_id: Some(native_session_id),
        guard_blocked,
        last_guard_decision,
        pending_approval_id,
        interrupted: false,
    })
}

#[allow(clippy::too_many_arguments)]
async fn run_cloud_post_command_directives(
    state: &AppState,
    thread: &ThreadRecord,
    sandbox_id: &str,
    client: &SandboxClient,
    remote_cwd: &str,
    edit_directive: Option<&str>,
    browse_directive: Option<&str>,
    smortbox_url: Option<&str>,
    smortbox_api_key: Option<&str>,
    produced_events: &mut Vec<EventRecord>,
) -> Result<(), ApiError> {
    if let Some(edit_spec) = edit_directive {
        apply_cloud_edit_directive(
            state,
            thread,
            sandbox_id,
            client,
            remote_cwd,
            edit_spec,
            produced_events,
        )
        .await?;
    }
    if let Some(browse_spec) = browse_directive {
        execute_browse_directive(
            state,
            thread,
            browse_spec,
            smortbox_url,
            smortbox_api_key,
            produced_events,
        )
        .await?;
    }
    Ok(())
}

fn emit_cloud_turn_header(
    state: &AppState,
    thread: &ThreadRecord,
    sandbox_id: &str,
    native_session_id: &str,
    invocation: &crate::harness::HarnessInvocation,
    produced_events: &mut Vec<EventRecord>,
) -> Result<(), ApiError> {
    produced_events.push(state.emit_persisted_event(
        &thread.id,
        "session.initialized",
        &json!({
            "type": "session_initialized",
            "native_session_id": native_session_id,
            "sandbox_id": sandbox_id,
            "invocation_program": invocation.program,
            "invocation_args": invocation.args,
        }),
    )?);
    produced_events.push(state.emit_persisted_event(
        &thread.id,
        "assistant.delta",
        &json!({
            "type": "assistant_delta",
            "text": format!(
                "[{} | cloud | sandbox={sandbox_id} | model={}] executing in live microVM",
                thread.harness.display_name(),
                thread.model
            ),
        }),
    )?);
    Ok(())
}

fn select_cloud_command(
    thread: &ThreadRecord,
    turn_req: &HarnessTurnRequest,
    invocation: &crate::harness::HarnessInvocation,
    explicit_command: Option<&str>,
    has_non_shell_directive: bool,
) -> Option<(String, BTreeMap<String, String>)> {
    if let Some(cmd) = explicit_command
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| extract_directive(&turn_req.prompt, "RUN_CMD:"))
    {
        return Some((cmd, build_safe_isolation_env(&turn_req.extra_env)));
    }
    if has_non_shell_directive {
        return None;
    }
    if thread.harness == HarnessKind::Mock || turn_req.simulate_external {
        Some(("ls -la".to_owned(), invocation.env_set.clone()))
    } else {
        Some((
            shell_join_invocation(&invocation.program, &invocation.args),
            invocation.env_set.clone(),
        ))
    }
}

struct GuardedSandboxCommandOutcome {
    blocked: bool,
    decision: GuardDecision,
    pending_approval_id: Option<String>,
    interrupted: bool,
}

#[allow(clippy::too_many_arguments)]
async fn run_guarded_sandbox_command(
    state: &AppState,
    thread: &ThreadRecord,
    sandbox_id: &str,
    client: &SandboxClient,
    command: &str,
    remote_cwd: &str,
    env: &BTreeMap<String, String>,
    cancel_rx: &mut watch::Receiver<bool>,
    produced_events: &mut Vec<EventRecord>,
) -> Result<GuardedSandboxCommandOutcome, ApiError> {
    produced_events.push(state.emit_persisted_event(
        &thread.id,
        "tool.call",
        &json!({
            "type": "tool_call",
            "tool": "shell",
            "command": command,
            "arguments": {
                "command": command,
                "sandbox_id": sandbox_id,
                "cwd": remote_cwd,
                "auto_wake": true,
            },
        }),
    )?);

    let decision = CommandGuard::evaluate(command, thread.computer_access);
    produced_events.push(state.emit_persisted_event(
        &thread.id,
        "guard.evaluated",
        &json!({
            "type": "guard_evaluated",
            "command": command,
            "decision": decision,
        }),
    )?);

    if decision.verdict != GuardVerdict::Allow {
        let blocked = decision.verdict == GuardVerdict::Block;
        let pending_approval_id = if decision.verdict == GuardVerdict::Ask {
            let (apr, ev_rec) =
                create_and_emit_pending_approval(state, &thread.id, command, &decision)?;
            produced_events.push(ev_rec);
            Some(apr.id)
        } else {
            None
        };
        let msg = if blocked {
            format!("command blocked by Command Guard: {command}")
        } else {
            format!("command requires human approval under ask mode: {command}")
        };
        produced_events.push(state.emit_persisted_event(
            &thread.id,
            "tool.result",
            &json!({
                "type": "tool_result",
                "tool": "shell",
                "ok": false,
                "output": msg,
                "approval_id": pending_approval_id,
            }),
        )?);
        return Ok(GuardedSandboxCommandOutcome {
            blocked,
            decision,
            pending_approval_id,
            interrupted: false,
        });
    }

    let client_owned = client.clone();
    let sid_owned = sandbox_id.to_owned();
    let cmd_owned = command.to_owned();
    let workdir_owned = remote_cwd.to_owned();
    let env_owned = env.clone();
    let mut exec_handle = tokio::task::spawn_blocking(move || {
        client_owned.exec_with_env(&sid_owned, &cmd_owned, Some(&workdir_owned), &env_owned, true)
    });

    let exec_res = tokio::select! {
        changed = cancel_rx.changed() => {
            if changed.is_ok() && *cancel_rx.borrow() {
                return Ok(GuardedSandboxCommandOutcome {
                    blocked: false,
                    decision,
                    pending_approval_id: None,
                    interrupted: true,
                });
            }
            exec_handle
                .await
                .map_err(|e| ApiError::internal(format!("sandbox exec task panicked: {e}")))??
        }
        res = &mut exec_handle => {
            res.map_err(|e| ApiError::internal(format!("sandbox exec task panicked: {e}")))??
        }
    };

    record_sandbox_exec_output(state, thread, sandbox_id, &exec_res, produced_events)?;
    Ok(GuardedSandboxCommandOutcome {
        blocked: false,
        decision,
        pending_approval_id: None,
        interrupted: false,
    })
}

fn record_sandbox_exec_output(
    state: &AppState,
    thread: &ThreadRecord,
    sandbox_id: &str,
    exec_res: &crate::sandbox_client::ExecResult,
    produced_events: &mut Vec<EventRecord>,
) -> Result<(), ApiError> {
    let ok = exec_res.exit_code == Some(0) && !exec_res.timed_out;
    let combined_output = if exec_res.stderr.is_empty() {
        exec_res.stdout.clone()
    } else if exec_res.stdout.is_empty() {
        exec_res.stderr.clone()
    } else {
        format!("{}\n{}", exec_res.stdout.trim_end(), exec_res.stderr)
    };

    produced_events.push(state.emit_persisted_event(
        &thread.id,
        "tool.result",
        &json!({
            "type": "tool_result",
            "tool": "shell",
            "ok": ok,
            "output": combined_output,
            "stdout": exec_res.stdout,
            "stderr": exec_res.stderr,
            "exit_code": exec_res.exit_code,
            "timed_out": exec_res.timed_out,
            "truncated": exec_res.truncated,
            "sandbox_id": sandbox_id,
        }),
    )?);

    for line in exec_res.stdout.lines() {
        for ev in parse_stream_line(thread.harness, line) {
            if matches!(ev, HarnessEvent::TurnCompleted { .. }) {
                continue;
            }
            let kind = ev.kind();
            let payload = serde_json::to_value(&ev).unwrap_or_else(|_| json!({}));
            produced_events.push(state.emit_persisted_event(&thread.id, kind, &payload)?);
        }
    }
    Ok(())
}

async fn apply_cloud_edit_directive(
    state: &AppState,
    thread: &ThreadRecord,
    sandbox_id: &str,
    client: &SandboxClient,
    remote_cwd: &str,
    edit_spec: &str,
    produced_events: &mut Vec<EventRecord>,
) -> Result<(), ApiError> {
    let Some((rel_path, content)) = edit_spec.split_once(':') else {
        return Ok(());
    };
    let rel_path = rel_path.trim();
    produced_events.push(state.emit_persisted_event(
        &thread.id,
        "tool.call",
        &json!({
            "type": "tool_call",
            "tool": "write_file",
            "command": null,
            "arguments": {
                "path": rel_path,
                "bytes": content.len(),
                "sandbox_id": sandbox_id,
            },
        }),
    )?);

    if let Err(err) = validate_relative_path(rel_path) {
        produced_events.push(state.emit_persisted_event(
            &thread.id,
            "tool.result",
            &json!({
                "type": "tool_result",
                "tool": "write_file",
                "ok": false,
                "output": err.to_string(),
            }),
        )?);
        return Ok(());
    }

    let remote_path = format!("{}/{}", remote_cwd.trim_end_matches('/'), rel_path);
    let client_owned = client.clone();
    let sid_owned = sandbox_id.to_owned();
    let bytes = content.as_bytes().to_vec();
    tokio::task::spawn_blocking(move || client_owned.write_file(&sid_owned, &remote_path, &bytes))
        .await
        .map_err(|e| ApiError::internal(format!("sandbox write_file task panicked: {e}")))??;

    produced_events.push(state.emit_persisted_event(
        &thread.id,
        "file.edited",
        &json!({
            "type": "file_edited",
            "path": rel_path,
            "summary": format!("wrote {} bytes to {rel_path} in sandbox {sandbox_id}", content.len()),
            "sandbox_id": sandbox_id,
        }),
    )?);
    produced_events.push(state.emit_persisted_event(
        &thread.id,
        "tool.result",
        &json!({
            "type": "tool_result",
            "tool": "write_file",
            "ok": true,
            "output": format!("updated {rel_path} in sandbox {sandbox_id}"),
        }),
    )?);
    Ok(())
}

fn shell_join_invocation(program: &str, args: &[String]) -> String {
    let mut parts = Vec::with_capacity(args.len() + 1);
    parts.push(shell_quote(program));
    for arg in args {
        parts.push(shell_quote(arg));
    }
    parts.join(" ")
}

fn shell_quote(raw: &str) -> String {
    if !raw.is_empty()
        && raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'/' | b':' | b'='))
    {
        return raw.to_owned();
    }
    let escaped = raw.replace('\'', "'\\''");
    format!("'{escaped}'")
}

fn check_command_preview(
    state: &AppState,
    thread: &ThreadRecord,
    command_preview: Option<&str>,
    produced_events: &mut Vec<EventRecord>,
) -> Result<Option<PromptResponse>, ApiError> {
    let Some(preview_cmd) = command_preview else {
        return Ok(None);
    };
    let decision = CommandGuard::evaluate(preview_cmd, thread.computer_access);
    produced_events.push(state.emit_persisted_event(
        &thread.id,
        "guard.evaluated",
        &json!({
            "command": preview_cmd,
            "decision": decision,
        }),
    )?);
    match decision.verdict {
        GuardVerdict::Allow => Ok(None),
        GuardVerdict::Block => {
            let latest = state.inner.store.get_thread(&thread.id)?;
            Ok(Some(PromptResponse {
                thread: latest,
                events: std::mem::take(produced_events),
                guard_blocked: true,
                guard_decision: Some(decision),
                pending_approval_id: None,
                interrupted: false,
            }))
        }
        GuardVerdict::Ask => {
            let (apr, ev_rec) =
                create_and_emit_pending_approval(state, &thread.id, preview_cmd, &decision)?;
            produced_events.push(ev_rec);
            let latest = state.inner.store.get_thread(&thread.id)?;
            Ok(Some(PromptResponse {
                thread: latest,
                events: std::mem::take(produced_events),
                guard_blocked: false,
                guard_decision: Some(decision),
                pending_approval_id: Some(apr.id),
                interrupted: false,
            }))
        }
    }
}

fn create_and_emit_pending_approval(
    state: &AppState,
    thread_id: &str,
    command: &str,
    decision: &GuardDecision,
) -> Result<(ApprovalRecord, EventRecord), StoreError> {
    let apr = state.inner.store.create_pending_approval(
        thread_id,
        command,
        &decision.reason,
        decision.matched_rule.as_deref(),
    )?;
    let ev = state.emit_persisted_event(
        thread_id,
        "guard.approval_required",
        &json!({
            "approval_id": apr.id,
            "command": apr.command,
            "reason": apr.reason,
            "rule": apr.rule,
            "decision": decision,
        }),
    )?;
    Ok((apr, ev))
}

struct ShellExecOutput {
    stdout: String,
    stderr: String,
    exit_code: Option<i32>,
    ok: bool,
    timed_out: bool,
    truncated: bool,
    sandbox_id: Option<String>,
}

fn resolve_sandbox_cwd(workspace_path: &str) -> &str {
    if workspace_path.starts_with(SANDBOX_DEFAULT_CWD) {
        workspace_path
    } else {
        SANDBOX_DEFAULT_CWD
    }
}

fn combine_exec_output(stdout: &str, stderr: &str) -> String {
    if stderr.is_empty() {
        stdout.to_owned()
    } else if stdout.is_empty() {
        stderr.to_owned()
    } else {
        format!("{}\n{stderr}", stdout.trim_end())
    }
}

async fn execute_shell_for_thread(
    state: &AppState,
    thread: &ThreadRecord,
    command: &str,
    workdir_override: Option<&str>,
    smortbox_url: Option<&str>,
    smortbox_api_key: Option<&str>,
) -> Result<ShellExecOutput, ApiError> {
    let extra_env = resolve_thread_env(state, thread.environment_name.as_deref())?;
    let exec_env = build_safe_isolation_env(&extra_env);

    if thread.mode == ExecutionMode::Cloud
        && let Some(sandbox_id) = thread.sandbox_id.clone()
        && let Some(client) =
            state.resolve_sandbox_client(Some(&thread.id), smortbox_url, smortbox_api_key)
    {
        let base_cwd = resolve_sandbox_cwd(&thread.workspace_path);
        let remote_cwd = match workdir_override.map(str::trim).filter(|s| !s.is_empty()) {
            Some(wd) if wd.starts_with('/') => wd.to_owned(),
            Some(wd) => {
                validate_relative_path(wd)?;
                format!("{}/{}", base_cwd.trim_end_matches('/'), wd)
            }
            None => base_cwd.to_owned(),
        };
        let sid_clone = sandbox_id.clone();
        let cmd_owned = command.to_owned();
        let res = tokio::task::spawn_blocking(move || {
            client.exec_with_env(&sid_clone, &cmd_owned, Some(&remote_cwd), &exec_env, true)
        })
        .await
        .map_err(|e| ApiError::internal(format!("sandbox exec task panicked: {e}")))??;

        let ok = res.exit_code == Some(0) && !res.timed_out;
        return Ok(ShellExecOutput {
            stdout: res.stdout,
            stderr: res.stderr,
            exit_code: res.exit_code,
            ok,
            timed_out: res.timed_out,
            truncated: res.truncated,
            sandbox_id: Some(sandbox_id),
        });
    }

    let base_ws = PathBuf::from(&thread.workspace_path);
    let local_cwd = match workdir_override.map(str::trim).filter(|s| !s.is_empty()) {
        Some(wd) => {
            let p = FsPath::new(wd);
            if p.is_absolute() {
                p.to_path_buf()
            } else {
                validate_relative_path(wd)?;
                base_ws.join(p)
            }
        }
        None => base_ws,
    };

    if !local_cwd.is_dir() {
        return Err(ApiError::bad_request(format!(
            "working directory does not exist: {}",
            local_cwd.display()
        )));
    }

    let mut cmd = tokio::process::Command::new("sh");
    cmd.arg("-c")
        .arg(command)
        .current_dir(&local_cwd)
        .stdin(Stdio::null());
    for removed in STRIPPED_CONTROL_ENV_VARS {
        cmd.env_remove(removed);
    }
    for (k, v) in &exec_env {
        cmd.env(k, v);
    }

    let output = cmd
        .output()
        .await
        .map_err(|e| ApiError::internal(format!("failed to execute shell command: {e}")))?;

    Ok(ShellExecOutput {
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        exit_code: output.status.code(),
        ok: output.status.success(),
        timed_out: false,
        truncated: false,
        sandbox_id: None,
    })
}

async fn exec_thread(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<ThreadExecRequest>,
) -> Result<Json<ThreadExecResponse>, ApiError> {
    let thread = state.inner.store.get_thread(&id)?;
    if matches!(thread.state, ThreadState::Closed | ThreadState::Teleported) {
        return Err(ApiError::conflict(format!(
            "thread {id} is in state `{}` and cannot execute commands",
            thread.state
        )));
    }

    let decision = CommandGuard::evaluate(&req.command, thread.computer_access);
    let response = match decision.verdict {
        GuardVerdict::Block => handle_exec_blocked(&state, &id, &req.command, decision)?,
        GuardVerdict::Ask => handle_exec_ask(&state, &id, &req.command, decision)?,
        GuardVerdict::Allow => handle_exec_allowed(&state, &thread, &req, decision).await?,
    };
    Ok(Json(response))
}

fn handle_exec_blocked(
    state: &AppState,
    thread_id: &str,
    command: &str,
    decision: GuardDecision,
) -> Result<ThreadExecResponse, ApiError> {
    let _ = state.emit_persisted_event(
        thread_id,
        "guard.evaluated",
        &json!({
            "type": "guard_evaluated",
            "command": command,
            "decision": decision,
        }),
    )?;
    let msg = format!("command blocked by Command Guard: {}", decision.reason);
    let _ = state.emit_persisted_event(
        thread_id,
        "tool.result",
        &json!({
            "type": "tool_result",
            "tool": "shell",
            "command": command,
            "ok": false,
            "output": msg,
        }),
    )?;
    Ok(ThreadExecResponse {
        ok: false,
        exit_code: None,
        stdout: String::new(),
        stderr: msg,
        guard_blocked: true,
        approval_required: false,
        approval_id: None,
        pending_approval_id: None,
        guard_decision: decision,
    })
}

fn handle_exec_ask(
    state: &AppState,
    thread_id: &str,
    command: &str,
    decision: GuardDecision,
) -> Result<ThreadExecResponse, ApiError> {
    let _ = state.emit_persisted_event(
        thread_id,
        "guard.evaluated",
        &json!({
            "type": "guard_evaluated",
            "command": command,
            "decision": decision,
        }),
    )?;
    let (apr, _) = create_and_emit_pending_approval(state, thread_id, command, &decision)?;
    let msg = format!(
        "command requires approval ({}): {}",
        apr.id, decision.reason
    );
    Ok(ThreadExecResponse {
        ok: false,
        exit_code: None,
        stdout: String::new(),
        stderr: msg,
        guard_blocked: false,
        approval_required: true,
        approval_id: Some(apr.id.clone()),
        pending_approval_id: Some(apr.id),
        guard_decision: decision,
    })
}

async fn handle_exec_allowed(
    state: &AppState,
    thread: &ThreadRecord,
    req: &ThreadExecRequest,
    decision: GuardDecision,
) -> Result<ThreadExecResponse, ApiError> {
    let _ = state.emit_persisted_event(
        &thread.id,
        "tool.call",
        &json!({
            "type": "tool_call",
            "tool": "shell",
            "command": req.command,
            "arguments": {
                "command": req.command,
                "workdir": req.workdir,
                "sandbox_id": thread.sandbox_id,
            },
        }),
    )?;
    let _ = state.emit_persisted_event(
        &thread.id,
        "guard.evaluated",
        &json!({
            "type": "guard_evaluated",
            "command": req.command,
            "decision": decision,
        }),
    )?;

    let exec_out = execute_shell_for_thread(
        state,
        thread,
        &req.command,
        req.workdir.as_deref(),
        req.smortbox_url.as_deref(),
        req.smortbox_api_key.as_deref(),
    )
    .await?;
    let combined = combine_exec_output(&exec_out.stdout, &exec_out.stderr);
    let _ = state.emit_persisted_event(
        &thread.id,
        "tool.result",
        &json!({
            "type": "tool_result",
            "tool": "shell",
            "command": req.command,
            "ok": exec_out.ok,
            "output": combined,
            "stdout": exec_out.stdout,
            "stderr": exec_out.stderr,
            "exit_code": exec_out.exit_code,
            "timed_out": exec_out.timed_out,
            "truncated": exec_out.truncated,
            "sandbox_id": exec_out.sandbox_id,
        }),
    )?;

    Ok(ThreadExecResponse {
        ok: exec_out.ok,
        exit_code: exec_out.exit_code,
        stdout: exec_out.stdout,
        stderr: exec_out.stderr,
        guard_blocked: false,
        approval_required: false,
        approval_id: None,
        pending_approval_id: None,
        guard_decision: decision,
    })
}

async fn list_thread_approvals(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Vec<ApprovalRecord>>, ApiError> {
    let _ = state.inner.store.get_thread(&id)?;
    let approvals = state.inner.store.list_approvals(&id)?;
    Ok(Json(approvals))
}

async fn resolve_thread_approval(
    State(state): State<AppState>,
    Path((id, approval_id)): Path<(String, String)>,
    Json(req): Json<ResolveApprovalRequest>,
) -> Result<Json<ResolveApprovalResponse>, ApiError> {
    let thread = state.inner.store.get_thread(&id)?;

    match req.decision {
        ApprovalDecision::Deny => {
            let denied = state.inner.store.transition_pending_approval(
                &id,
                &approval_id,
                ApprovalStatus::Denied,
            )?;
            let _ = state.emit_persisted_event(
                &id,
                "guard.denied",
                &json!({
                    "approval_id": denied.id,
                    "command": denied.command,
                    "reason": denied.reason,
                    "rule": denied.rule,
                    "status": denied.status,
                }),
            )?;
            Ok(Json(ResolveApprovalResponse {
                approval: denied,
                stdout: String::new(),
                stderr: String::new(),
                exit_code: None,
                ok: false,
            }))
        }
        ApprovalDecision::Approve => {
            if thread.state == ThreadState::Closed {
                return Err(ApiError::conflict(format!(
                    "thread {id} is closed and cannot execute approved commands"
                )));
            }
            let approved = state.inner.store.transition_pending_approval(
                &id,
                &approval_id,
                ApprovalStatus::Approved,
            )?;
            let _ = state.emit_persisted_event(
                &id,
                "guard.approved",
                &json!({
                    "approval_id": approved.id,
                    "command": approved.command,
                    "reason": approved.reason,
                    "rule": approved.rule,
                    "status": approved.status,
                }),
            )?;

            let exec_out = execute_shell_for_thread(
                &state,
                &thread,
                &approved.command,
                None,
                req.smortbox_url.as_deref(),
                req.smortbox_api_key.as_deref(),
            )
            .await?;
            let combined = combine_exec_output(&exec_out.stdout, &exec_out.stderr);
            let final_approval = state.inner.store.record_approval_execution(
                &approved.id,
                &combined,
                exec_out.exit_code,
            )?;
            let _ = state.emit_persisted_event(
                &id,
                "tool.result",
                &json!({
                    "type": "tool_result",
                    "tool": "shell",
                    "approval_id": final_approval.id,
                    "command": final_approval.command,
                    "ok": exec_out.ok,
                    "output": combined,
                    "stdout": exec_out.stdout,
                    "stderr": exec_out.stderr,
                    "exit_code": exec_out.exit_code,
                    "timed_out": exec_out.timed_out,
                    "truncated": exec_out.truncated,
                    "sandbox_id": exec_out.sandbox_id,
                }),
            )?;

            Ok(Json(ResolveApprovalResponse {
                approval: final_approval,
                stdout: exec_out.stdout,
                stderr: exec_out.stderr,
                exit_code: exec_out.exit_code,
                ok: exec_out.ok,
            }))
        }
    }
}

fn resolve_thread_env(
    state: &AppState,
    env_name: Option<&str>,
) -> Result<BTreeMap<String, String>, ApiError> {
    let Some(name) = env_name else {
        return Ok(BTreeMap::new());
    };
    Ok(state
        .inner
        .store
        .resolve_environment(name)?
        .map_or_else(BTreeMap::new, |(_, vars)| vars))
}

async fn get_events(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<EventsQuery>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let thread = state.inner.store.get_thread(&id)?;
    let wants_sse = headers
        .get(header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|accept| accept.contains("text/event-stream"));

    if !wants_sse {
        let events = state.inner.store.list_events(&id, query.after_seq, None)?;
        return Ok((
            StatusCode::OK,
            Json(json!({
                "thread_id": id,
                "events": events,
            })),
        )
            .into_response());
    }

    let follow = query
        .follow
        .unwrap_or(thread.state == ThreadState::Running);

    // Subscribe prior to replaying history so no live event falls through a gap.
    let rx = state.subscribe_events();
    let history = state.inner.store.list_events(&id, query.after_seq, None)?;
    let last_replayed_seq = history.last().map_or(query.after_seq.unwrap_or(0), |e| e.seq);
    let already_closed =
        thread.state == ThreadState::Closed || history.iter().any(|e| e.kind == "thread.closed");

    let replay_stream =
        stream::iter(history.into_iter().map(|ev| Ok::<_, Infallible>(event_to_sse(ev))));

    if !follow || already_closed {
        return Ok(Sse::new(replay_stream)
            .keep_alive(KeepAlive::default())
            .into_response());
    }

    let store_for_catchup = state.inner.store.clone();
    let live_state = LiveSseState {
        rx,
        store: store_for_catchup,
        thread_id: id,
        last_seq: last_replayed_seq,
        pending: VecDeque::new(),
        closed: false,
    };

    let live_stream = stream::unfold(live_state, |mut st| async move {
        if st.closed {
            return None;
        }
        loop {
            if let Some(ev) = st.pending.pop_front() {
                if ev.seq <= st.last_seq {
                    continue;
                }
                st.last_seq = ev.seq;
                st.closed = ev.kind == "thread.closed";
                return Some((Ok::<_, Infallible>(event_to_sse(ev)), st));
            }

            match st.rx.recv().await {
                Ok(ev) => {
                    if ev.thread_id != st.thread_id || ev.seq <= st.last_seq {
                        continue;
                    }
                    st.last_seq = ev.seq;
                    st.closed = ev.kind == "thread.closed";
                    return Some((Ok::<_, Infallible>(event_to_sse(ev)), st));
                }
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    if let Ok(missed) = st.store.list_events(&st.thread_id, Some(st.last_seq), None)
                    {
                        st.pending.extend(missed);
                    }
                }
                Err(broadcast::error::RecvError::Closed) => return None,
            }
        }
    });

    let combined = replay_stream.chain(live_stream);
    Ok(Sse::new(combined)
        .keep_alive(KeepAlive::default())
        .into_response())
}

struct LiveSseState {
    rx: broadcast::Receiver<ThreadEvent>,
    store: Store,
    thread_id: String,
    last_seq: i64,
    pending: VecDeque<EventRecord>,
    closed: bool,
}

fn event_to_sse(ev: EventRecord) -> SseEvent {
    let data = serde_json::to_string(&ev).unwrap_or_else(|_| ev.payload_json.clone());
    SseEvent::default()
        .id(ev.seq.to_string())
        .event(ev.kind)
        .data(data)
}

async fn get_thread_diff(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<SandboxClientQuery>,
) -> Result<Json<ThreadDiffResponse>, ApiError> {
    let thread = state.inner.store.get_thread(&id)?;

    if thread.mode == ExecutionMode::Cloud
        && let Some(sandbox_id) = thread.sandbox_id.clone()
        && let Some(client) = state.resolve_sandbox_client(
            Some(&thread.id),
            query.smortbox_url.as_deref(),
            query.smortbox_api_key.as_deref(),
        )
    {
        let remote_cwd = resolve_sandbox_cwd(&thread.workspace_path).to_owned();
        let fallback_branch = thread.git_branch.clone();
        let report = tokio::task::spawn_blocking(move || {
            inspect_sandbox_diff(&client, &sandbox_id, &remote_cwd, fallback_branch.as_deref())
        })
        .await
        .map_err(|e| ApiError::internal(format!("sandbox git diff task panicked: {e}")))??;
        return Ok(Json(report));
    }

    let workspace = PathBuf::from(&thread.workspace_path);
    let mode = thread.mode;
    let fallback_branch = thread.git_branch.clone();

    let report = tokio::task::spawn_blocking(move || {
        if is_git_repo(&workspace) {
            inspect_diff(&workspace)
        } else {
            let branch = fallback_branch.unwrap_or_else(|| {
                if mode == ExecutionMode::Cloud {
                    "cloud".to_owned()
                } else {
                    String::new()
                }
            });
            Ok(GitDiffReport {
                branch,
                head: String::new(),
                clean: true,
                files: Vec::new(),
                unified_diff: String::new(),
            })
        }
    })
    .await
    .map_err(|e| ApiError::internal(format!("git diff task panicked: {e}")))??;

    Ok(Json(report))
}

async fn commit_thread(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<CommitThreadRequest>,
) -> Result<Json<CommitThreadResponse>, ApiError> {
    if req.message.trim().is_empty() {
        return Err(ApiError::bad_request("commit message must not be empty"));
    }

    let thread = state.inner.store.get_thread(&id)?;
    let signer = state.inner.signer.clone();
    let msg = req.message.clone();
    let paths = req.paths.clone();
    let author_name = req.author_name.clone();
    let author_email = req.author_email.clone();
    let allow_empty = req.allow_empty;

    if thread.mode == ExecutionMode::Cloud
        && let Some(sandbox_id) = thread.sandbox_id.clone()
        && let Some(client) = state.resolve_sandbox_client(
            Some(&thread.id),
            req.smortbox_url.as_deref(),
            req.smortbox_api_key.as_deref(),
        )
    {
        let remote_cwd = resolve_sandbox_cwd(&thread.workspace_path).to_owned();
        let sid_for_event = sandbox_id.clone();
        let committed = tokio::task::spawn_blocking(move || {
            create_sandbox_signed_commit(
                &client,
                &sandbox_id,
                &remote_cwd,
                &signer,
                &SignedCommitOptions {
                    message: &msg,
                    paths: paths.as_deref(),
                    author_name: author_name.as_deref(),
                    author_email: author_email.as_deref(),
                    allow_empty,
                },
            )
        })
        .await
        .map_err(|e| ApiError::internal(format!("sandbox git commit task panicked: {e}")))??;

        let _ = state.emit_persisted_event(
            &id,
            "git.committed",
            &json!({
                "commit_sha": committed.commit_sha,
                "branch": committed.branch,
                "message": committed.message,
                "public_key_fingerprint": committed.public_key_fingerprint,
                "signed_on_host": committed.signed_on_host,
                "sandbox_id": sid_for_event,
            }),
        )?;

        return Ok(Json(committed));
    }

    let workspace = PathBuf::from(&thread.workspace_path);
    if !is_git_repo(&workspace) {
        return Err(ApiError::bad_request(format!(
            "thread {id} workspace `{}` is not a local git repository",
            thread.workspace_path
        )));
    }

    let committed = tokio::task::spawn_blocking(move || {
        create_signed_commit(
            &workspace,
            &signer,
            &SignedCommitOptions {
                message: &msg,
                paths: paths.as_deref(),
                author_name: author_name.as_deref(),
                author_email: author_email.as_deref(),
                allow_empty,
            },
        )
    })
    .await
    .map_err(|e| ApiError::internal(format!("git commit task panicked: {e}")))??;

    let _ = state.emit_persisted_event(
        &id,
        "git.committed",
        &json!({
            "commit_sha": committed.commit_sha,
            "branch": committed.branch,
            "message": committed.message,
            "public_key_fingerprint": committed.public_key_fingerprint,
            "signed_on_host": committed.signed_on_host,
        }),
    )?;

    Ok(Json(committed))
}

async fn interrupt_thread(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<ThreadRecord>, ApiError> {
    let thread = state.inner.store.get_thread(&id)?;
    let was_running = state.cancel_run(&id);
    let updated = state.inner.store.update_thread_state(
        &id,
        ThreadState::Paused,
        thread.native_session_id.as_deref(),
    )?;
    let _ = state.emit_persisted_event(
        &id,
        "thread.interrupted",
        &json!({ "was_running": was_running }),
    )?;
    Ok(Json(updated))
}

async fn close_thread(
    State(state): State<AppState>,
    Path(id): Path<String>,
    body: Bytes,
) -> Result<Json<ThreadRecord>, ApiError> {
    let req: CloseThreadRequest = parse_optional_json(&body)?;
    let _ = state.cancel_run(&id);
    let existing = state.inner.store.get_thread(&id)?;
    if !req.keep_worktree {
        cleanup_thread_worktree(&existing).await;
    }
    let updated = state.inner.store.update_thread_state(
        &id,
        ThreadState::Closed,
        existing.native_session_id.as_deref(),
    )?;
    let _ = state.emit_persisted_event(
        &id,
        "thread.closed",
        &json!({ "keep_worktree": req.keep_worktree }),
    )?;
    Ok(Json(updated))
}

async fn teleport_thread(
    State(state): State<AppState>,
    Path(id): Path<String>,
    body: Bytes,
) -> Result<Json<TeleportResponse>, ApiError> {
    let req: TeleportThreadRequest = parse_optional_json(&body)?;
    let sandbox_client = state.resolve_sandbox_client(
        Some(&id),
        req.smortbox_url.as_deref(),
        req.smortbox_api_key.as_deref(),
    );
    let store = state.inner.store.clone();
    let tid = id.clone();
    let export_client = sandbox_client.clone();

    let bundle = tokio::task::spawn_blocking(move || {
        export_bundle_with_sandbox(&store, &tid, export_client.as_ref())
    })
    .await
    .map_err(|e| ApiError::internal(format!("teleport export task failed: {e}")))??;

    if let Some(last_ev) = bundle.events.last() {
        state.broadcast_event(last_ev);
    }

    if req.export_only {
        return Ok(Json(TeleportResponse {
            bundle,
            target_thread: None,
        }));
    }

    let target_mode = req.target_mode.unwrap_or(match bundle.thread.mode {
        ExecutionMode::Cloud => ExecutionMode::Local,
        ExecutionMode::Local | ExecutionMode::Worktree => ExecutionMode::Cloud,
    });

    if let Some(target_url) = req.target_url {
        let payload = RemoteImportPayload {
            bundle: bundle.clone(),
            target_mode,
            target_workspace_path: req.target_workspace_path,
            target_sandbox_id: req.target_sandbox_id,
            target_environment_name: req.target_environment_name,
        };
        let remote_thread =
            tokio::task::spawn_blocking(move || push_bundle_remote(&target_url, &payload))
                .await
                .map_err(|e| ApiError::internal(format!("remote teleport task failed: {e}")))??;

        return Ok(Json(TeleportResponse {
            bundle,
            target_thread: Some(remote_thread),
        }));
    }

    let store_for_import = state.inner.store.clone();
    let bundle_clone = bundle.clone();
    let options = ImportOptions {
        target_mode,
        target_workspace_path: req.target_workspace_path.map(PathBuf::from),
        target_sandbox_id: req.target_sandbox_id,
        target_environment_name: req.target_environment_name,
        default_workspace: state.inner.default_workspace.clone(),
        worktrees_dir: state.inner.worktrees_dir.clone(),
    };
    let import_client = sandbox_client.clone();

    let target_thread = tokio::task::spawn_blocking(move || {
        import_bundle_with_sandbox(&store_for_import, &bundle_clone, &options, import_client.as_ref())
    })
    .await
    .map_err(|e| ApiError::internal(format!("teleport import task failed: {e}")))??;

    if target_thread.mode == ExecutionMode::Cloud
        && req.smortbox_url.is_some()
        && let Some(client) = sandbox_client
    {
        state.bind_thread_sandbox_client(&target_thread.id, client);
    }

    if let Ok(target_events) = state.inner.store.list_events(&target_thread.id, None, None)
        && let Some(last_ev) = target_events.last()
    {
        state.broadcast_event(last_ev);
    }

    Ok(Json(TeleportResponse {
        bundle,
        target_thread: Some(target_thread),
    }))
}

async fn import_thread(
    State(state): State<AppState>,
    Json(req): Json<ImportThreadRequest>,
) -> Result<(StatusCode, Json<ThreadRecord>), ApiError> {
    let sandbox_client = state.resolve_sandbox_client(
        None,
        req.smortbox_url.as_deref(),
        req.smortbox_api_key.as_deref(),
    );
    let store = state.inner.store.clone();
    let options = ImportOptions {
        target_mode: req.target_mode,
        target_workspace_path: req.target_workspace_path.map(PathBuf::from),
        target_sandbox_id: req.target_sandbox_id,
        target_environment_name: req.target_environment_name,
        default_workspace: state.inner.default_workspace.clone(),
        worktrees_dir: state.inner.worktrees_dir.clone(),
    };
    let bundle = req.bundle;
    let import_client = sandbox_client.clone();

    let restored = tokio::task::spawn_blocking(move || {
        import_bundle_with_sandbox(&store, &bundle, &options, import_client.as_ref())
    })
    .await
    .map_err(|e| ApiError::internal(format!("import task failed: {e}")))??;

    if restored.mode == ExecutionMode::Cloud
        && req.smortbox_url.is_some()
        && let Some(client) = sandbox_client
    {
        state.bind_thread_sandbox_client(&restored.id, client);
    }

    if let Ok(events) = state.inner.store.list_events(&restored.id, None, None)
        && let Some(last_ev) = events.last()
    {
        state.broadcast_event(last_ev);
    }

    Ok((StatusCode::CREATED, Json(restored)))
}

async fn create_side_chat(
    State(state): State<AppState>,
    Path(id): Path<String>,
    body: Bytes,
) -> Result<(StatusCode, Json<SideChatResponse>), ApiError> {
    let req: SideChatRequest = parse_optional_json(&body)?;
    let parent = state.inner.store.get_thread(&id)?;
    let parent_events = state.inner.store.list_events(&id, None, req.up_to_seq)?;

    let side_id = generate_id("side");
    let title = req
        .title
        .filter(|t| !t.trim().is_empty())
        .unwrap_or_else(|| format!("Side chat: {}", parent.title));

    let side_thread = state.inner.store.create_thread(&NewThreadInput {
        id: side_id.clone(),
        title,
        harness: parent.harness,
        mode: parent.mode,
        model: req.model.unwrap_or(parent.model),
        effort: req.effort.unwrap_or(parent.effort),
        workspace_path: parent.workspace_path,
        repo_root: parent.repo_root,
        git_branch: parent.git_branch,
        sandbox_id: parent.sandbox_id,
        environment_name: parent.environment_name,
        computer_access: parent.computer_access,
        parent_thread_id: Some(parent.id.clone()),
        is_side_chat: true,
        state: ThreadState::Idle,
        native_session_id: None,
    })?;

    let forked_events_count = parent_events.len();
    for ev in &parent_events {
        state.inner.store.append_raw_event(
            &side_thread.id,
            &ev.kind,
            &ev.payload_json,
            &ev.created_at,
        )?;
    }

    let _ = state.emit_persisted_event(
        &side_thread.id,
        "thread.side_chat_forked",
        &json!({
            "parent_thread_id": parent.id,
            "forked_events_count": forked_events_count,
            "up_to_seq": req.up_to_seq,
        }),
    )?;

    let prompt_result = if let Some(prompt_text) = req.prompt.filter(|p| !p.trim().is_empty()) {
        Some(
            execute_prompt_internal(
                &state,
                &side_thread.id,
                PromptRequest {
                    prompt: prompt_text,
                    command_preview: None,
                    command: None,
                    model: None,
                    effort: None,
                    smortbox_url: None,
                    smortbox_api_key: None,
                },
            )
            .await?,
        )
    } else {
        None
    };

    let final_thread = state.inner.store.get_thread(&side_thread.id)?;
    Ok((
        StatusCode::CREATED,
        Json(SideChatResponse {
            thread: final_thread,
            forked_events_count,
            prompt_result,
        }),
    ))
}

async fn create_checkpoint(
    State(state): State<AppState>,
    Path(id): Path<String>,
    body: Bytes,
) -> Result<(StatusCode, Json<CheckpointRecord>), ApiError> {
    let req: CreateCheckpointRequest = parse_optional_json(&body)?;
    let thread = state.inner.store.get_thread(&id)?;
    if thread.state == ThreadState::Closed {
        return Err(ApiError::conflict(format!(
            "thread {id} is closed and cannot create checkpoints"
        )));
    }

    let label = req
        .label
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map_or_else(
            || format!("Checkpoint {}", now_rfc3339()),
            ToOwned::to_owned,
        );

    let (kind, ref_value, files_count, snapshot_id) = if thread.mode == ExecutionMode::Cloud
        && let Some(sandbox_id) = thread.sandbox_id.clone()
    {
        let client = state
            .resolve_sandbox_client(
                Some(&thread.id),
                req.smortbox_url.as_deref(),
                req.smortbox_api_key.as_deref(),
            )
            .ok_or_else(|| {
                ApiError::service_unavailable(
                    "cloud VM snapshot requires a configured smortbox server URL",
                )
            })?;
        let snap_label = label.clone();
        let snap = tokio::task::spawn_blocking(move || {
            client.create_snapshot(&sandbox_id, Some(&snap_label))
        })
        .await
        .map_err(|e| ApiError::internal(format!("sandbox snapshot task panicked: {e}")))??;
        let snap_id = snap.id;
        (CheckpointKind::VmSnapshot, snap_id.clone(), 0, Some(snap_id))
    } else {
        let workspace = PathBuf::from(&thread.workspace_path);
        let bundle = tokio::task::spawn_blocking(move || capture_workspace_bundle(&workspace))
            .await
            .map_err(|e| ApiError::internal(format!("checkpoint capture task panicked: {e}")))??;
        let count = bundle.files.len();
        let serialized = serde_json::to_string(&bundle)
            .map_err(|e| ApiError::internal(format!("failed serializing checkpoint bundle: {e}")))?;
        (CheckpointKind::WorkspaceBundle, serialized, count, None)
    };

    let record = state.inner.store.insert_checkpoint(&NewCheckpointInput {
        thread_id: &id,
        label: &label,
        kind,
        ref_value: &ref_value,
        files_count,
    })?;

    let _ = state.emit_persisted_event(
        &id,
        "checkpoint.created",
        &json!({
            "checkpoint_id": record.id,
            "label": record.label,
            "kind": record.kind,
            "files_count": record.files_count,
            "snapshot_id": snapshot_id,
            "sandbox_id": thread.sandbox_id,
        }),
    )?;

    Ok((StatusCode::CREATED, Json(record)))
}

async fn list_checkpoints(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<ListCheckpointsQuery>,
) -> Result<Json<ListCheckpointsResponse>, ApiError> {
    let limit = query.limit.clamp(1, 200);
    let checkpoints = state.inner.store.list_checkpoints(&id, limit)?;
    Ok(Json(ListCheckpointsResponse { checkpoints }))
}

async fn restore_checkpoint(
    State(state): State<AppState>,
    Path((id, checkpoint_id)): Path<(String, String)>,
    body: Bytes,
) -> Result<Json<RestoreCheckpointResponse>, ApiError> {
    let req: RestoreCheckpointRequest = parse_optional_json(&body)?;
    let thread = state.inner.store.get_thread(&id)?;
    if thread.state == ThreadState::Closed {
        return Err(ApiError::conflict(format!(
            "thread {id} is closed and cannot restore checkpoints"
        )));
    }
    let checkpoint = state.inner.store.get_checkpoint(&id, &checkpoint_id)?;

    let (files_restored, snapshot_id) = match checkpoint.kind {
        CheckpointKind::VmSnapshot => {
            let sandbox_id = thread.sandbox_id.clone().ok_or_else(|| {
                ApiError::bad_request(format!(
                    "thread {id} has no cloud sandbox_id bound for vm_snapshot restore"
                ))
            })?;
            let client = state
                .resolve_sandbox_client(
                    Some(&thread.id),
                    req.smortbox_url.as_deref(),
                    req.smortbox_api_key.as_deref(),
                )
                .ok_or_else(|| {
                    ApiError::service_unavailable(
                        "cloud VM restore requires a configured smortbox server URL",
                    )
                })?;
            let snap_ref = checkpoint.ref_value.clone();
            let _ = tokio::task::spawn_blocking(move || {
                client.restore_snapshot(&sandbox_id, &snap_ref)
            })
            .await
            .map_err(|e| ApiError::internal(format!("sandbox restore task panicked: {e}")))??;
            (checkpoint.files_count, Some(checkpoint.ref_value.clone()))
        }
        CheckpointKind::WorkspaceBundle => {
            let bundle: WorkspaceSnapshotBundle = serde_json::from_str(&checkpoint.ref_value)
                .map_err(|e| {
                    WorkspaceError::InvalidBundle(format!("corrupt workspace bundle JSON: {e}"))
                })?;
            let workspace = PathBuf::from(&thread.workspace_path);
            let restored = tokio::task::spawn_blocking(move || {
                restore_workspace_bundle(&workspace, &bundle)
            })
            .await
            .map_err(|e| ApiError::internal(format!("checkpoint restore task panicked: {e}")))??;
            (restored, None)
        }
        CheckpointKind::GitRef => {
            return Err(ApiError::bad_request(
                "direct git_ref checkpoint restore is unsupported; use workspace_bundle or vm_snapshot",
            ));
        }
    };

    let _ = state.emit_persisted_event(
        &id,
        "checkpoint.restored",
        &json!({
            "checkpoint_id": checkpoint.id,
            "label": checkpoint.label,
            "kind": checkpoint.kind,
            "files_restored": files_restored,
            "snapshot_id": snapshot_id,
            "sandbox_id": thread.sandbox_id,
        }),
    )?;

    Ok(Json(RestoreCheckpointResponse {
        restored: true,
        checkpoint,
        files_restored,
    }))
}

struct ForkedTargetEnv {
    mode: ExecutionMode,
    workspace_path: String,
    repo_root: Option<String>,
    git_branch: Option<String>,
    sandbox_id: Option<String>,
    bound_client: Option<SandboxClient>,
}

async fn fork_thread(
    State(state): State<AppState>,
    Path(id): Path<String>,
    body: Bytes,
) -> Result<(StatusCode, Json<ForkThreadResponse>), ApiError> {
    let req: ForkThreadRequest = parse_optional_json(&body)?;
    let parent = state.inner.store.get_thread(&id)?;
    let parent_events = state.inner.store.list_events(&id, None, req.up_to_event_id)?;

    let new_id = generate_id("thr");
    let harness = req.harness.unwrap_or(parent.harness);
    let model = req
        .model
        .as_deref()
        .map(str::trim)
        .filter(|m| !m.is_empty())
        .map_or_else(
            || {
                if harness == parent.harness {
                    parent.model.clone()
                } else {
                    harness.default_model().to_owned()
                }
            },
            ToOwned::to_owned,
        );
    let effort = req.effort.unwrap_or(parent.effort);
    let title = req
        .title
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map_or_else(|| format!("Fork: {}", parent.title), ToOwned::to_owned);

    let target = materialize_forked_environment(&state, &parent, &new_id, &req).await?;

    let new_thread = state.inner.store.create_thread(&NewThreadInput {
        id: new_id,
        title,
        harness,
        mode: target.mode,
        model,
        effort,
        workspace_path: target.workspace_path,
        repo_root: target.repo_root,
        git_branch: target.git_branch,
        sandbox_id: target.sandbox_id,
        environment_name: parent.environment_name.clone(),
        computer_access: parent.computer_access,
        parent_thread_id: Some(parent.id.clone()),
        is_side_chat: false,
        state: ThreadState::Idle,
        native_session_id: None,
    })?;

    if let Some(client) = target.bound_client {
        state.bind_thread_sandbox_client(&new_thread.id, client);
    }

    let copied_events = parent_events.len();
    for ev in &parent_events {
        state.inner.store.append_raw_event(
            &new_thread.id,
            &ev.kind,
            &ev.payload_json,
            &ev.created_at,
        )?;
    }

    let fork_payload = json!({
        "forked_from": parent.id,
        "forked_thread_id": new_thread.id,
        "title": new_thread.title,
        "harness": new_thread.harness,
        "mode": new_thread.mode,
        "copied_events": copied_events,
        "up_to_event_id": req.up_to_event_id,
        "sandbox_id": new_thread.sandbox_id,
        "git_branch": new_thread.git_branch,
    });
    let _ = state.emit_persisted_event(&parent.id, "thread.forked", &fork_payload)?;
    let _ = state.emit_persisted_event(&new_thread.id, "thread.forked", &fork_payload)?;

    let fresh_thread = state.inner.store.get_thread(&new_thread.id)?;
    Ok((
        StatusCode::CREATED,
        Json(ForkThreadResponse {
            thread: fresh_thread,
            copied_events,
            forked_from: parent.id,
        }),
    ))
}

async fn materialize_forked_environment(
    state: &AppState,
    parent: &ThreadRecord,
    new_id: &str,
    req: &ForkThreadRequest,
) -> Result<ForkedTargetEnv, ApiError> {
    if parent.mode == ExecutionMode::Cloud {
        if let Some(source_sid) = parent.sandbox_id.clone() {
            let client = state
                .resolve_sandbox_client(
                    Some(&parent.id),
                    req.smortbox_url.as_deref(),
                    req.smortbox_api_key.as_deref(),
                )
                .ok_or_else(|| {
                    ApiError::service_unavailable(
                        "cloud thread fork requires a configured smortbox server URL",
                    )
                })?;
            let client_for_task = client.clone();
            let fork_name = format!("fork-{new_id}");
            let mut forked = tokio::task::spawn_blocking(move || {
                client_for_task.fork_sandbox(&source_sid, 1, Some(&fork_name))
            })
            .await
            .map_err(|e| ApiError::internal(format!("sandbox fork task panicked: {e}")))??;
            let child_sbx = forked.drain(..).next().ok_or_else(|| {
                ApiError::internal("smortbox server returned no forked sandbox".to_owned())
            })?;
            return Ok(ForkedTargetEnv {
                mode: ExecutionMode::Cloud,
                workspace_path: parent.workspace_path.clone(),
                repo_root: None,
                git_branch: parent.git_branch.clone(),
                sandbox_id: Some(child_sbx.id),
                bound_client: Some(client),
            });
        }
        return Ok(ForkedTargetEnv {
            mode: ExecutionMode::Cloud,
            workspace_path: parent.workspace_path.clone(),
            repo_root: None,
            git_branch: parent.git_branch.clone(),
            sandbox_id: None,
            bound_client: None,
        });
    }

    let source_ws = PathBuf::from(&parent.workspace_path);
    let parent_repo_root = parent.repo_root.clone().map(PathBuf::from);
    let worktrees_dir = state.inner.worktrees_dir.clone();
    let tid = new_id.to_owned();

    tokio::task::spawn_blocking(move || -> Result<ForkedTargetEnv, ApiError> {
        if is_git_repo(&source_ws) {
            let mut patch = capture_workspace_patch(&source_ws)?;
            if !patch.base_commit.is_empty() {
                let repo_for_wt = parent_repo_root
                    .filter(|p| is_git_repo(p))
                    .unwrap_or_else(|| source_ws.clone());
                let wt = create_worktree(
                    &repo_for_wt,
                    &worktrees_dir,
                    &tid,
                    None,
                    Some(&patch.base_commit),
                )?;
                // Preserve the freshly minted worktree branch while carrying over uncommitted edits.
                patch.branch.clone_from(&wt.branch);
                apply_workspace_patch(&wt.path, &patch)?;
                return Ok(ForkedTargetEnv {
                    mode: ExecutionMode::Worktree,
                    workspace_path: wt.path.to_string_lossy().into_owned(),
                    repo_root: Some(wt.repo_root.to_string_lossy().into_owned()),
                    git_branch: Some(wt.branch),
                    sandbox_id: None,
                    bound_client: None,
                });
            }
        }

        let fork_dir = worktrees_dir.join(&tid);
        let _ = copy_workspace_dir(&source_ws, &fork_dir)?;
        Ok(ForkedTargetEnv {
            mode: ExecutionMode::Local,
            workspace_path: fork_dir.to_string_lossy().into_owned(),
            repo_root: None,
            git_branch: None,
            sandbox_id: None,
            bound_client: None,
        })
    })
    .await
    .map_err(|e| ApiError::internal(format!("workspace fork task panicked: {e}")))?
}

async fn list_thread_files(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<ListFilesQuery>,
) -> Result<Json<ListFilesResponse>, ApiError> {
    let thread = state.inner.store.get_thread(&id)?;

    if thread.mode == ExecutionMode::Cloud
        && let Some(sandbox_id) = thread.sandbox_id.clone()
    {
        let client = state
            .resolve_sandbox_client(
                Some(&thread.id),
                query.smortbox_url.as_deref(),
                query.smortbox_api_key.as_deref(),
            )
            .ok_or_else(|| {
                ApiError::service_unavailable(
                    "cloud file browser requires a configured smortbox server URL",
                )
            })?;
        let remote_path = resolve_cloud_path(&thread.workspace_path, query.path.as_deref(), true)?;
        let remote_for_task = remote_path.clone();
        let raw_entries = tokio::task::spawn_blocking(move || {
            client.list_files(&sandbox_id, &remote_for_task)
        })
        .await
        .map_err(|e| ApiError::internal(format!("sandbox list_files task panicked: {e}")))??;

        let mut entries: Vec<WorkspaceFileEntry> = raw_entries
            .into_iter()
            .map(|e| {
                let entry_path = if remote_path == "/" {
                    format!("/{}", e.name)
                } else {
                    format!("{}/{}", remote_path.trim_end_matches('/'), e.name)
                };
                WorkspaceFileEntry {
                    name: e.name,
                    path: entry_path,
                    is_dir: e.is_dir,
                    size: e.bytes,
                }
            })
            .collect();
        entries.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| a.name.cmp(&b.name)));
        return Ok(Json(ListFilesResponse {
            path: remote_path,
            entries,
        }));
    }

    let workspace = PathBuf::from(&thread.workspace_path);
    let rel_path = query.path.unwrap_or_else(|| ".".to_owned());
    let (path, entries) = tokio::task::spawn_blocking(move || {
        list_workspace_dir(&workspace, &rel_path)
    })
    .await
    .map_err(|e| ApiError::internal(format!("list_files task panicked: {e}")))??;

    Ok(Json(ListFilesResponse { path, entries }))
}

async fn get_thread_file_content(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<FileContentQuery>,
) -> Result<Json<FileContentResponse>, ApiError> {
    let thread = state.inner.store.get_thread(&id)?;

    let (resolved_path, bytes) = if thread.mode == ExecutionMode::Cloud
        && let Some(sandbox_id) = thread.sandbox_id.clone()
    {
        let client = state
            .resolve_sandbox_client(
                Some(&thread.id),
                query.smortbox_url.as_deref(),
                query.smortbox_api_key.as_deref(),
            )
            .ok_or_else(|| {
                ApiError::service_unavailable(
                    "cloud file browser requires a configured smortbox server URL",
                )
            })?;
        let remote_path = resolve_cloud_path(&thread.workspace_path, Some(&query.path), false)?;
        let remote_for_task = remote_path.clone();
        let bytes = tokio::task::spawn_blocking(move || {
            client.read_file(&sandbox_id, &remote_for_task)
        })
        .await
        .map_err(|e| ApiError::internal(format!("sandbox read_file task panicked: {e}")))??;
        if bytes.len() > MAX_FILE_READ_BYTES {
            return Err(ApiError::payload_too_large(format!(
                "file `{remote_path}` is {} bytes, exceeding maximum of {MAX_FILE_READ_BYTES} bytes",
                bytes.len()
            )));
        }
        (remote_path, bytes)
    } else {
        let workspace = PathBuf::from(&thread.workspace_path);
        let req_path = query.path;
        tokio::task::spawn_blocking(move || read_workspace_file(&workspace, &req_path))
            .await
            .map_err(|e| ApiError::internal(format!("read_file task panicked: {e}")))??
    };

    let bytes_len = bytes.len();
    let is_binary = bytes.contains(&0) || std::str::from_utf8(&bytes).is_err();
    if is_binary {
        Ok(Json(FileContentResponse {
            path: resolved_path,
            content: None,
            base64: Some(BASE64_STANDARD.encode(&bytes)),
            is_binary: true,
            bytes_len,
        }))
    } else {
        let text = String::from_utf8_lossy(&bytes).into_owned();
        Ok(Json(FileContentResponse {
            path: resolved_path,
            content: Some(text),
            base64: None,
            is_binary: false,
            bytes_len,
        }))
    }
}

async fn run_swarm(
    State(state): State<AppState>,
    Json(req): Json<SwarmRequest>,
) -> Result<(StatusCode, Json<SwarmResponse>), ApiError> {
    if req.prompt.trim().is_empty() {
        return Err(ApiError::bad_request("swarm prompt must not be empty"));
    }
    if req.targets.is_empty() {
        return Err(ApiError::bad_request(
            "swarm requires at least one target harness",
        ));
    }

    let swarm_id = generate_id("swarm");
    let swarm_name = req
        .name
        .as_deref()
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .map_or_else(|| format!("Zerg Swarm {swarm_id}"), ToOwned::to_owned);

    let default_target_mode = req.mode.unwrap_or(if req.source_sandbox_id.is_some() {
        ExecutionMode::Cloud
    } else {
        ExecutionMode::Local
    });
    let resolved_modes: Vec<ExecutionMode> = req
        .targets
        .iter()
        .map(|t| t.mode.unwrap_or(default_target_mode))
        .collect();

    let (source_sandbox_id, target_sandbox_ids) =
        provision_swarm_sandboxes(&state, &swarm_id, &req, &resolved_modes).await?;
    let forked_sandbox_ids: Vec<String> = target_sandbox_ids
        .iter()
        .filter_map(Clone::clone)
        .collect();

    let mut join_set = JoinSet::new();
    for ((idx, target), (target_mode, assigned_sandbox_id)) in req
        .targets
        .into_iter()
        .enumerate()
        .zip(resolved_modes.into_iter().zip(target_sandbox_ids))
    {
        let worker = SwarmWorkerSpec {
            idx,
            target,
            target_mode,
            assigned_sandbox_id,
            swarm_name: swarm_name.clone(),
            prompt: req.prompt.clone(),
            workspace_path: req.workspace_path.clone(),
            environment_name: req.environment_name.clone(),
            computer_access: req.computer_access,
            smortbox_url: req.smortbox_url.clone(),
            smortbox_api_key: req.smortbox_api_key.clone(),
        };
        let state_clone = state.clone();
        join_set.spawn(async move { execute_swarm_worker(&state_clone, worker).await });
    }

    let mut indexed_results = Vec::new();
    while let Some(joined) = join_set.join_next().await {
        let item =
            joined.map_err(|e| ApiError::internal(format!("swarm worker panicked: {e}")))??;
        indexed_results.push(item);
    }
    indexed_results.sort_by_key(|(idx, _)| *idx);
    let results = indexed_results.into_iter().map(|(_, res)| res).collect();

    Ok((
        StatusCode::CREATED,
        Json(SwarmResponse {
            swarm_id,
            name: swarm_name,
            prompt: req.prompt,
            source_sandbox_id,
            forked_sandbox_ids,
            results,
        }),
    ))
}

struct SwarmWorkerSpec {
    idx: usize,
    target: SwarmTarget,
    target_mode: ExecutionMode,
    assigned_sandbox_id: Option<String>,
    swarm_name: String,
    prompt: String,
    workspace_path: Option<String>,
    environment_name: Option<String>,
    computer_access: Option<ComputerAccess>,
    smortbox_url: Option<String>,
    smortbox_api_key: Option<String>,
}

async fn execute_swarm_worker(
    state: &AppState,
    spec: SwarmWorkerSpec,
) -> Result<(usize, SwarmWorkerResult), ApiError> {
    let title = spec.target.title.unwrap_or_else(|| {
        format!(
            "{} [{}:{}]",
            spec.swarm_name,
            spec.target.harness.display_name(),
            spec.idx
        )
    });
    let thread = create_thread_internal(
        state,
        CreateThreadRequest {
            title: Some(title),
            harness: spec.target.harness,
            mode: Some(spec.target_mode),
            model: spec.target.model,
            effort: spec.target.effort,
            workspace_path: spec.workspace_path,
            git_branch: None,
            sandbox_id: spec.assigned_sandbox_id,
            environment_name: spec.environment_name,
            computer_access: spec.computer_access,
            smortbox_url: spec.smortbox_url.clone(),
            smortbox_api_key: spec.smortbox_api_key.clone(),
            sandbox_image: None,
            sandbox_cpus: None,
            sandbox_memory_mb: None,
        },
        None,
        false,
    )
    .await?;

    let prompt_res = execute_prompt_internal(
        state,
        &thread.id,
        PromptRequest {
            prompt: spec.prompt,
            command_preview: None,
            command: None,
            model: None,
            effort: None,
            smortbox_url: spec.smortbox_url,
            smortbox_api_key: spec.smortbox_api_key,
        },
    )
    .await?;

    Ok((
        spec.idx,
        SwarmWorkerResult {
            harness: spec.target.harness,
            mode: prompt_res.thread.mode,
            thread: prompt_res.thread,
            events_count: prompt_res.events.len(),
            guard_blocked: prompt_res.guard_blocked,
        },
    ))
}

async fn provision_swarm_sandboxes(
    state: &AppState,
    swarm_id: &str,
    req: &SwarmRequest,
    resolved_modes: &[ExecutionMode],
) -> Result<(Option<String>, Vec<Option<String>>), ApiError> {
    let mut assigned: Vec<Option<String>> = vec![None; resolved_modes.len()];
    let cloud_indices: Vec<usize> = resolved_modes
        .iter()
        .enumerate()
        .filter_map(|(idx, mode)| (*mode == ExecutionMode::Cloud).then_some(idx))
        .collect();

    let explicit_source = req
        .source_sandbox_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    if cloud_indices.is_empty() {
        return Ok((explicit_source, assigned));
    }

    let Some(client) = state.resolve_sandbox_client(
        None,
        req.smortbox_url.as_deref(),
        req.smortbox_api_key.as_deref(),
    ) else {
        return Ok((explicit_source, assigned));
    };

    let should_fork = explicit_source.is_some()
        || req.mode == Some(ExecutionMode::Cloud)
        || cloud_indices.len() > 1;
    if !should_fork {
        return Ok((None, assigned));
    }

    let source_sid = if let Some(sid) = explicit_source {
        sid
    } else {
        let c = client.clone();
        let base_name = format!("swarm-base-{swarm_id}");
        let img = req.sandbox_image.clone();
        let cpus = req.sandbox_cpus;
        let mem = req.sandbox_memory_mb;
        let created = tokio::task::spawn_blocking(move || {
            c.create_sandbox(&base_name, img.as_deref(), cpus, mem)
        })
        .await
        .map_err(|e| ApiError::internal(format!("swarm base sandbox task panicked: {e}")))??;
        created.id
    };

    let fork_count = u32::try_from(cloud_indices.len()).unwrap_or(u32::MAX);
    let fork_name = format!("swarm-{swarm_id}");
    let source_for_fork = source_sid.clone();
    let forked = tokio::task::spawn_blocking(move || {
        client.fork_sandbox(&source_for_fork, fork_count, Some(&fork_name))
    })
    .await
    .map_err(|e| ApiError::internal(format!("swarm fork task panicked: {e}")))??;

    if forked.len() < cloud_indices.len() {
        return Err(ApiError::internal(format!(
            "smortbox server returned {} forked sandboxes, expected {}",
            forked.len(),
            cloud_indices.len()
        )));
    }

    for (target_idx, sbx) in cloud_indices.into_iter().zip(forked) {
        assigned[target_idx] = Some(sbx.id);
    }

    Ok((Some(source_sid), assigned))
}

async fn prepare_sleep_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
    body: Bytes,
) -> Result<Json<SleepPrepReport>, ApiError> {
    let req: PrepareSleepRequest = parse_optional_json(&body)?;
    let _ = state.cancel_run(&id);
    let existing = state.inner.store.get_thread(&id)?;

    if existing.mode == ExecutionMode::Cloud
        && let Some(sid) = existing.sandbox_id.clone()
        && let Some(client) = state.resolve_sandbox_client(
            Some(&id),
            req.smortbox_url.as_deref(),
            req.smortbox_api_key.as_deref(),
        )
    {
        let _ = tokio::task::spawn_blocking(move || client.pause_sandbox(&sid))
            .await
            .map_err(|e| ApiError::internal(format!("sandbox pause task panicked: {e}")))??;
    }

    let auth_dir = req
        .auth_dir
        .map_or_else(|| state.inner.sandbox_auth_dir.join(&id), PathBuf::from);
    let store = state.inner.store.clone();
    let tid = id.clone();

    let report = tokio::task::spawn_blocking(move || prepare_sleep(&store, &tid, &auth_dir))
        .await
        .map_err(|e| ApiError::internal(format!("prepare_sleep task failed: {e}")))??;

    if let Ok(events) = state.inner.store.list_events(&id, None, None)
        && let Some(last_ev) = events.last()
    {
        state.broadcast_event(last_ev);
    }

    Ok(Json(report))
}

async fn list_environments(
    State(state): State<AppState>,
) -> Result<Json<Vec<EnvironmentRecord>>, ApiError> {
    let envs = state.inner.store.list_environments()?;
    Ok(Json(envs))
}

async fn upsert_environment(
    State(state): State<AppState>,
    Json(input): Json<UpsertEnvironmentInput>,
) -> Result<(StatusCode, Json<EnvironmentRecord>), ApiError> {
    let record = state.inner.store.upsert_environment(&input)?;
    Ok((StatusCode::CREATED, Json(record)))
}

async fn list_credentials(
    State(state): State<AppState>,
) -> Result<Json<Vec<ByosCredentialRecord>>, ApiError> {
    let items = state.inner.store.list_byos_credentials()?;
    Ok(Json(items))
}

async fn upsert_credential(
    State(state): State<AppState>,
    Json(req): Json<UpsertCredentialRequest>,
) -> Result<(StatusCode, Json<ByosCredentialRecord>), ApiError> {
    let provider = HarnessKind::from_str(&req.provider).map_err(ApiError::bad_request)?;
    let record = state.inner.store.upsert_byos_credential(
        provider,
        req.label.as_deref(),
        &req.credentials,
    )?;
    Ok((StatusCode::CREATED, Json(record)))
}

async fn delete_credential(
    State(state): State<AppState>,
    Path(provider_raw): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let provider = HarnessKind::from_str(&provider_raw)
        .map_err(|_| StoreError::NotFound(format!("credential {provider_raw}")))?;
    state.inner.store.delete_byos_credential(provider)?;
    Ok(Json(json!({
        "deleted": true,
        "provider": provider.as_str(),
    })))
}

async fn list_automations(
    State(state): State<AppState>,
) -> Result<Json<Vec<AutomationRecord>>, ApiError> {
    let items = state.inner.store.list_automations()?;
    Ok(Json(items))
}

async fn create_automation(
    State(state): State<AppState>,
    Json(req): Json<CreateAutomationRequest>,
) -> Result<(StatusCode, Json<AutomationRecord>), ApiError> {
    if req.name.trim().is_empty() || req.prompt.trim().is_empty() {
        return Err(ApiError::bad_request(
            "automation name and prompt must not be empty",
        ));
    }
    let model = req
        .model
        .filter(|m| !m.trim().is_empty())
        .unwrap_or_else(|| req.harness.default_model().to_owned());
    let workspace_path = req.workspace_path.unwrap_or_else(|| {
        state
            .inner
            .default_workspace
            .to_string_lossy()
            .into_owned()
    });

    let created = state.inner.store.create_automation(&NewAutomationInput {
        name: req.name,
        harness: req.harness,
        mode: req.mode,
        model,
        effort: req.effort,
        prompt: req.prompt,
        workspace_path,
        environment_name: req.environment_name,
        computer_access: req.computer_access,
        interval_seconds: req.interval_seconds,
        enabled: req.enabled,
    })?;
    Ok((StatusCode::CREATED, Json(created)))
}

async fn delete_automation(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    state.inner.store.delete_automation(&id)?;
    Ok(Json(json!({ "deleted": true, "id": id })))
}

async fn run_automation_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<AutomationRunResponse>, ApiError> {
    let resp = execute_automation_once(&state, &id, AutomationTrigger::Manual).await?;
    Ok(Json(resp))
}

async fn list_automation_runs(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<ListAutomationRunsQuery>,
) -> Result<Json<Vec<AutomationRunRecord>>, ApiError> {
    let limit = query.limit.clamp(1, 500);
    let runs = state.inner.store.list_automation_runs(&id, limit)?;
    Ok(Json(runs))
}

async fn execute_automation_once(
    state: &AppState,
    automation_id: &str,
    trigger: AutomationTrigger,
) -> Result<AutomationRunResponse, ApiError> {
    let auto = state.inner.store.get_automation(automation_id)?;
    let started_at = now_rfc3339();
    let thread = match create_thread_internal(
        state,
        CreateThreadRequest {
            title: Some(format!("Automation: {}", auto.name)),
            harness: auto.harness,
            mode: Some(auto.mode),
            model: Some(auto.model.clone()),
            effort: auto.effort,
            workspace_path: Some(auto.workspace_path.clone()),
            git_branch: None,
            sandbox_id: None,
            environment_name: auto.environment_name.clone(),
            computer_access: Some(auto.computer_access),
            smortbox_url: None,
            smortbox_api_key: None,
            sandbox_image: None,
            sandbox_cpus: None,
            sandbox_memory_mb: None,
        },
        None,
        false,
    )
    .await
    {
        Ok(thread) => thread,
        Err(err) => {
            let finished_at = now_rfc3339();
            let _ = state.inner.store.insert_automation_run(&NewAutomationRunInput {
                automation_id,
                thread_id: None,
                trigger,
                status: AutomationRunStatus::Failed,
                error: Some(&err.message),
                started_at: &started_at,
                finished_at: &finished_at,
            });
            return Err(err);
        }
    };

    let prompt_res = match execute_prompt_internal(
        state,
        &thread.id,
        PromptRequest {
            prompt: auto.prompt.clone(),
            command_preview: None,
            command: None,
            model: None,
            effort: None,
            smortbox_url: None,
            smortbox_api_key: None,
        },
    )
    .await
    {
        Ok(res) => res,
        Err(err) => {
            let finished_at = now_rfc3339();
            let _ = state.inner.store.insert_automation_run(&NewAutomationRunInput {
                automation_id,
                thread_id: Some(&thread.id),
                trigger,
                status: AutomationRunStatus::Failed,
                error: Some(&err.message),
                started_at: &started_at,
                finished_at: &finished_at,
            });
            return Err(err);
        }
    };

    let finished_at = now_rfc3339();
    let updated_auto = state.inner.store.record_automation_run(automation_id)?;
    let run_record = state.inner.store.insert_automation_run(&NewAutomationRunInput {
        automation_id,
        thread_id: Some(&prompt_res.thread.id),
        trigger,
        status: AutomationRunStatus::Ok,
        error: None,
        started_at: &started_at,
        finished_at: &finished_at,
    })?;

    Ok(AutomationRunResponse {
        automation: updated_auto,
        thread: prompt_res.thread,
        events: prompt_res.events,
        run: Some(run_record),
    })
}

async fn check_guard(Json(req): Json<GuardCheckRequest>) -> Json<GuardDecision> {
    Json(CommandGuard::evaluate(&req.command, req.computer_access))
}

async fn git_public_key(State(state): State<AppState>) -> Json<PublicKeyInfo> {
    Json(state.inner.signer.public_key_info())
}

async fn git_sign(
    State(state): State<AppState>,
    Json(req): Json<GitSignRequest>,
) -> Result<Json<SignedCommitPayload>, ApiError> {
    let namespace = req.namespace.as_deref().unwrap_or("git");
    let signed = state
        .inner
        .signer
        .sign_commit_payload(req.payload.as_bytes(), namespace)?;
    Ok(Json(signed))
}

async fn git_verify(
    State(state): State<AppState>,
    Json(req): Json<GitVerifyRequest>,
) -> Result<Json<GitVerifyResponse>, ApiError> {
    let namespace = req.namespace.as_deref().unwrap_or("git");
    let valid = state.inner.signer.verify_commit_payload(
        req.payload.as_bytes(),
        &req.signature,
        namespace,
        req.public_key.as_deref(),
    )?;
    Ok(Json(GitVerifyResponse {
        valid,
        fingerprint: state.inner.signer.fingerprint(),
    }))
}

// ---------------------------------------------------------------------------
// Blood Browser Execution Helpers
// ---------------------------------------------------------------------------

enum BrowseRoute {
    Sandbox {
        sandbox_id: String,
        client: SandboxClient,
    },
    Pool {
        url: String,
        token: Option<String>,
    },
}

fn validate_browser_op(raw: &str) -> Result<String, ApiError> {
    let op = raw.trim().to_ascii_lowercase();
    if ALLOWED_BROWSER_OPS.contains(&op.as_str()) {
        Ok(op)
    } else {
        Err(ApiError::bad_request(format!(
            "unsupported Blood Browser operation `{op}`; allowed: {}",
            ALLOWED_BROWSER_OPS.join(", ")
        )))
    }
}

fn validate_browser_url(raw: &str) -> Result<String, ApiError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(ApiError::bad_request("browser url must not be empty"));
    }
    let rest = if trimmed.len() >= 7 && trimmed[..7].eq_ignore_ascii_case("http://") {
        &trimmed[7..]
    } else if trimmed.len() >= 8 && trimmed[..8].eq_ignore_ascii_case("https://") {
        &trimmed[8..]
    } else {
        return Err(ApiError::bad_request(format!(
            "browser url must start with http:// or https://: `{trimmed}`"
        )));
    };
    let authority = rest.split('/').next().unwrap_or_default();
    if authority.is_empty() || trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(ApiError::bad_request(format!(
            "invalid browser url: `{trimmed}`"
        )));
    }
    Ok(trimmed.to_owned())
}

fn resolve_browse_route(
    state: &AppState,
    thread: &ThreadRecord,
    smortbox_url: Option<&str>,
    smortbox_api_key: Option<&str>,
) -> Result<BrowseRoute, ApiError> {
    if thread.mode == ExecutionMode::Cloud
        && let Some(sandbox_id) = thread.sandbox_id.clone()
        && let Some(client) =
            state.resolve_sandbox_client(Some(&thread.id), smortbox_url, smortbox_api_key)
    {
        return Ok(BrowseRoute::Sandbox { sandbox_id, client });
    }
    if let Some(url) = state.inner.blood_browser_url.clone() {
        return Ok(BrowseRoute::Pool {
            url,
            token: state.inner.blood_browser_token.clone(),
        });
    }
    Err(ApiError::service_unavailable(
        "blood browser unavailable: configure --blood-browser-url (or SMORTBOX_BLOOD_BROWSER_URL) or run thread in cloud mode",
    ))
}

fn build_browser_upstream_payload(
    req: &ThreadBrowseRequest,
    validated_url: Option<&str>,
) -> Value {
    let mut map = Map::new();
    if let Some(url) = validated_url {
        map.insert("url".to_owned(), Value::String(url.to_owned()));
    }
    if let Some(html) = &req.html {
        map.insert("html".to_owned(), Value::String(html.clone()));
    }
    if let Some(spec) = &req.spec {
        map.insert("spec".to_owned(), spec.clone());
    }
    if let Some(script) = &req.script {
        map.insert("script".to_owned(), Value::String(script.clone()));
    }
    if let Some(selector) = &req.selector {
        map.insert("selector".to_owned(), Value::String(selector.clone()));
    }
    Value::Object(map)
}

fn is_binary_browser_response(op: &str, content_type: &str, body: &[u8]) -> bool {
    let media_type = content_type
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    if media_type.starts_with("image/")
        || media_type == "application/pdf"
        || media_type == "application/octet-stream"
    {
        return true;
    }
    if (op == "screenshot" || op == "pdf")
        && !media_type.contains("json")
        && !media_type.starts_with("text/")
    {
        return true;
    }
    std::str::from_utf8(body).is_err()
}

fn decode_browser_op_result(op: &str, raw: BrowserOpResult) -> (ThreadBrowseResponse, String) {
    let bytes_len = raw.body.len();
    let media_type = raw
        .content_type
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();

    if is_binary_browser_response(op, &raw.content_type, &raw.body) {
        let encoded = BASE64_STANDARD.encode(&raw.body);
        let preview = format!("captured {bytes_len} bytes ({})", raw.content_type);
        let resp = ThreadBrowseResponse {
            ok: true,
            op: op.to_owned(),
            content_type: raw.content_type,
            content: None,
            base64: Some(encoded),
            bytes_len,
        };
        return (resp, preview);
    }

    let text = String::from_utf8_lossy(&raw.body).into_owned();
    let content = if media_type == "application/json" || media_type.ends_with("+json") {
        serde_json::from_str::<Value>(&text).unwrap_or_else(|_| Value::String(text.clone()))
    } else {
        Value::String(text.clone())
    };
    let preview = truncate_chars(&text, MAX_BROWSER_EVENT_OUTPUT_CHARS);
    let resp = ThreadBrowseResponse {
        ok: true,
        op: op.to_owned(),
        content_type: raw.content_type,
        content: Some(content),
        base64: None,
        bytes_len,
    };
    (resp, preview)
}

async fn execute_thread_browse(
    state: &AppState,
    thread: &ThreadRecord,
    req: &ThreadBrowseRequest,
    mut produced_events: Option<&mut Vec<EventRecord>>,
) -> Result<ThreadBrowseResponse, ApiError> {
    let op = validate_browser_op(&req.op)?;
    let validated_url = req
        .url
        .as_deref()
        .map(validate_browser_url)
        .transpose()?;

    if op == "evaluate" && thread.computer_access == ComputerAccess::Off {
        return Err(ApiError::forbidden(
            "blood browser `evaluate` is blocked when thread computer_access is `off`",
        ));
    }

    let route = resolve_browse_route(
        state,
        thread,
        req.smortbox_url.as_deref(),
        req.smortbox_api_key.as_deref(),
    )?;
    let (route_label, routed_sandbox_id) = match &route {
        BrowseRoute::Sandbox { sandbox_id, .. } => ("sandbox", Some(sandbox_id.clone())),
        BrowseRoute::Pool { .. } => ("pool", None),
    };
    let upstream_payload = build_browser_upstream_payload(req, validated_url.as_deref());

    let call_ev = state.emit_persisted_event(
        &thread.id,
        "tool.call",
        &json!({
            "type": "tool_call",
            "tool": "blood_browser",
            "command": null,
            "arguments": {
                "op": op,
                "url": validated_url,
                "selector": req.selector,
                "has_html": req.html.is_some(),
                "has_script": req.script.is_some(),
                "has_spec": req.spec.is_some(),
                "route": route_label,
                "sandbox_id": routed_sandbox_id,
            },
        }),
    )?;
    if let Some(buf) = produced_events.as_deref_mut() {
        buf.push(call_ev);
    }

    let op_for_task = op.clone();
    let upstream_res = tokio::task::spawn_blocking(move || match route {
        BrowseRoute::Sandbox { sandbox_id, client } => {
            client.browser_op(&sandbox_id, &op_for_task, &upstream_payload)
        }
        BrowseRoute::Pool { url, token } => {
            call_blood_browser_pool(&url, token.as_deref(), &op_for_task, &upstream_payload)
        }
    })
    .await
    .map_err(|e| ApiError::internal(format!("blood browser task panicked: {e}")))?;

    let raw = match upstream_res {
        Ok(raw) => raw,
        Err(err) => {
            let err_msg = err.to_string();
            let fail_ev = state.emit_persisted_event(
                &thread.id,
                "tool.result",
                &json!({
                    "type": "tool_result",
                    "tool": "blood_browser",
                    "op": op,
                    "ok": false,
                    "output": err_msg,
                    "sandbox_id": routed_sandbox_id,
                }),
            )?;
            if let Some(buf) = produced_events.as_deref_mut() {
                buf.push(fail_ev);
            }
            return Err(ApiError::from(err));
        }
    };

    let (response, preview) = decode_browser_op_result(&op, raw);
    let result_ev = state.emit_persisted_event(
        &thread.id,
        "tool.result",
        &json!({
            "type": "tool_result",
            "tool": "blood_browser",
            "op": response.op,
            "ok": true,
            "content_type": response.content_type,
            "bytes_len": response.bytes_len,
            "is_binary": response.base64.is_some(),
            "output": preview,
            "sandbox_id": routed_sandbox_id,
        }),
    )?;
    if let Some(buf) = produced_events {
        buf.push(result_ev);
    }

    Ok(response)
}

async fn execute_browse_directive(
    state: &AppState,
    thread: &ThreadRecord,
    spec: &str,
    smortbox_url: Option<&str>,
    smortbox_api_key: Option<&str>,
    produced_events: &mut Vec<EventRecord>,
) -> Result<(), ApiError> {
    let mut parts = spec.split_whitespace();
    let Some(op_raw) = parts.next() else {
        produced_events.push(state.emit_persisted_event(
            &thread.id,
            "tool.result",
            &json!({
                "type": "tool_result",
                "tool": "blood_browser",
                "ok": false,
                "output": "malformed BROWSE directive: expected `BROWSE: <op> <url>`",
            }),
        )?);
        return Ok(());
    };
    let url_raw = parts.collect::<Vec<_>>().join(" ");
    let req = ThreadBrowseRequest {
        op: op_raw.to_owned(),
        url: (!url_raw.is_empty()).then_some(url_raw),
        html: None,
        spec: None,
        script: None,
        selector: None,
        smortbox_url: smortbox_url.map(ToOwned::to_owned),
        smortbox_api_key: smortbox_api_key.map(ToOwned::to_owned),
    };

    let events_before = produced_events.len();
    match execute_thread_browse(state, thread, &req, Some(produced_events)).await {
        Ok(resp) => {
            produced_events.push(state.emit_persisted_event(
                &thread.id,
                "assistant.delta",
                &json!({
                    "type": "assistant_delta",
                    "text": format!(
                        "[blood_browser | op={}] fetched {} bytes ({})",
                        resp.op, resp.bytes_len, resp.content_type
                    ),
                }),
            )?);
        }
        Err(err) => {
            let already_emitted_result = produced_events[events_before..]
                .iter()
                .any(|e| e.kind == "tool.result");
            if !already_emitted_result {
                produced_events.push(state.emit_persisted_event(
                    &thread.id,
                    "tool.result",
                    &json!({
                        "type": "tool_result",
                        "tool": "blood_browser",
                        "op": op_raw,
                        "ok": false,
                        "output": err.message,
                    }),
                )?);
            }
        }
    }
    Ok(())
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    let mut chars = text.chars();
    let prefix: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{prefix}...")
    } else {
        prefix
    }
}

// ---------------------------------------------------------------------------
// Markdown Transcript Export Renderer
// ---------------------------------------------------------------------------

fn render_thread_markdown(
    thread: &ThreadRecord,
    events: &[EventRecord],
    approvals: &[ApprovalRecord],
    exported_at: &str,
) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "# {}\n", thread.title);
    let _ = writeln!(out, "- **Thread ID:** `{}`", thread.id);
    let _ = writeln!(
        out,
        "- **Harness:** {} (`{}`)",
        thread.harness.display_name(),
        thread.harness.as_str()
    );
    let _ = writeln!(out, "- **Model:** `{}`", thread.model);
    let _ = writeln!(out, "- **Effort:** `{}`", thread.effort);
    let _ = writeln!(out, "- **Mode:** `{}`", thread.mode);
    let _ = writeln!(out, "- **State:** `{}`", thread.state);
    let _ = writeln!(out, "- **Archived:** `{}`", thread.archived);
    let _ = writeln!(out, "- **Computer Access:** `{}`", thread.computer_access);
    let _ = writeln!(out, "- **Workspace:** `{}`", thread.workspace_path);
    if let Some(branch) = &thread.git_branch {
        let _ = writeln!(out, "- **Branch:** `{branch}`");
    }
    if let Some(sandbox_id) = &thread.sandbox_id {
        let _ = writeln!(out, "- **Sandbox ID:** `{sandbox_id}`");
    }
    if let Some(env_name) = &thread.environment_name {
        let _ = writeln!(out, "- **Environment:** `{env_name}`");
    }
    let _ = writeln!(out, "- **Created At:** `{}`", thread.created_at);
    let _ = writeln!(out, "- **Updated At:** `{}`", thread.updated_at);
    let _ = writeln!(out, "- **Exported At:** `{exported_at}`");

    let _ = writeln!(out, "\n## Transcript\n");
    if events.is_empty() {
        let _ = writeln!(out, "_No recorded events._\n");
    } else {
        for ev in events {
            render_event_markdown(&mut out, ev);
        }
    }

    if !approvals.is_empty() {
        let _ = writeln!(out, "## Command Guard Approvals\n");
        for apr in approvals {
            let _ = writeln!(
                out,
                "- `{}` [{}] `{}` — {}{}",
                apr.id,
                apr.status,
                apr.command,
                apr.reason,
                apr.exit_code
                    .map_or_else(String::new, |c| format!(" (exit code {c})"))
            );
        }
        let _ = writeln!(out);
    }

    out
}

fn render_event_markdown(out: &mut String, ev: &EventRecord) {
    let val = serde_json::from_str::<Value>(&ev.payload_json).unwrap_or(Value::Null);
    match ev.kind.as_str() {
        "user.prompt" => {
            let prompt = val
                .get("prompt")
                .and_then(Value::as_str)
                .unwrap_or(&ev.payload_json);
            let _ = writeln!(out, "### [{}] User Prompt\n\n{prompt}\n", ev.created_at);
        }
        "assistant.delta" => {
            let text = val
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or(&ev.payload_json);
            let _ = writeln!(out, "### [{}] Assistant\n\n{text}\n", ev.created_at);
        }
        "tool.call" => {
            let tool = val.get("tool").and_then(Value::as_str).unwrap_or("tool");
            let cmd = val.get("command").and_then(Value::as_str);
            let _ = writeln!(out, "### [{}] Tool Call: `{tool}`\n", ev.created_at);
            if let Some(command) = cmd {
                let _ = writeln!(out, "```sh\n{command}\n```\n");
            } else if let Some(args) = val.get("arguments") {
                let pretty = serde_json::to_string_pretty(args).unwrap_or_default();
                let _ = writeln!(out, "```json\n{pretty}\n```\n");
            }
        }
        "tool.result" => {
            let tool = val.get("tool").and_then(Value::as_str).unwrap_or("tool");
            let ok = val.get("ok").and_then(Value::as_bool).unwrap_or(false);
            let status_label = if ok { "ok" } else { "failed" };
            let output = val
                .get("output")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let _ = writeln!(
                out,
                "### [{}] Tool Result: `{tool}` ({status_label})\n\n```\n{output}\n```\n",
                ev.created_at
            );
        }
        "guard.evaluated" | "guard.approval_required" | "guard.approved" | "guard.denied" => {
            let cmd = val.get("command").and_then(Value::as_str).unwrap_or("");
            let verdict = val
                .get("decision")
                .and_then(|d| d.get("verdict"))
                .and_then(Value::as_str)
                .or_else(|| val.get("status").and_then(Value::as_str))
                .unwrap_or(&ev.kind);
            let reason = val
                .get("decision")
                .and_then(|d| d.get("reason"))
                .and_then(Value::as_str)
                .or_else(|| val.get("reason").and_then(Value::as_str))
                .unwrap_or_default();
            let _ = writeln!(
                out,
                "### [{}] Command Guard (`{}`): `{verdict}`\n\n- **Command:** `{cmd}`\n- **Reason:** {reason}\n",
                ev.created_at, ev.kind
            );
        }
        "git.committed" => {
            let sha = val.get("commit_sha").and_then(Value::as_str).unwrap_or("");
            let branch = val.get("branch").and_then(Value::as_str).unwrap_or("");
            let msg = val.get("message").and_then(Value::as_str).unwrap_or("");
            let fp = val
                .get("public_key_fingerprint")
                .and_then(Value::as_str)
                .unwrap_or("");
            let _ = writeln!(
                out,
                "### [{}] Git Commit `{sha}`\n\n- **Branch:** `{branch}`\n- **Message:** {msg}\n- **Signing Key:** `{fp}`\n",
                ev.created_at
            );
        }
        "file.edited" => {
            let path = val.get("path").and_then(Value::as_str).unwrap_or("");
            let summary = val.get("summary").and_then(Value::as_str).unwrap_or("");
            let _ = writeln!(
                out,
                "### [{}] File Edited: `{path}`\n\n{summary}\n",
                ev.created_at
            );
        }
        _ => {
            let _ = writeln!(
                out,
                "- `[{}]` **{}**: `{}`",
                ev.created_at, ev.kind, ev.payload_json
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

async fn cleanup_thread_worktree(thread: &ThreadRecord) {
    if thread.mode != ExecutionMode::Worktree {
        return;
    }
    let Some(repo_root) = &thread.repo_root else {
        return;
    };
    let root = PathBuf::from(repo_root);
    let wt_path = PathBuf::from(&thread.workspace_path);
    let branch = thread.git_branch.clone();
    let _ = tokio::task::spawn_blocking(move || {
        let _ = remove_worktree(&root, &wt_path, branch.as_deref());
    })
    .await;
}

fn parse_optional_json<T>(body: &Bytes) -> Result<T, ApiError>
where
    T: Default + serde::de::DeserializeOwned,
{
    if body.is_empty() {
        return Ok(T::default());
    }
    serde_json::from_slice(body).map_err(|e| ApiError::bad_request(format!("invalid JSON: {e}")))
}

fn deserialize_opt_bool_or_int<'de, D>(deserializer: D) -> Result<Option<bool>, D::Error>
where
    D: Deserializer<'de>,
{
    let opt = Option::<String>::deserialize(deserializer)?;
    match opt {
        None => Ok(None),
        Some(raw) => match raw.trim().to_ascii_lowercase().as_str() {
            "1" | "true" | "yes" | "on" => Ok(Some(true)),
            "0" | "false" | "no" | "off" => Ok(Some(false)),
            other => Err(serde::de::Error::custom(format!(
                "invalid boolean query value `{other}`"
            ))),
        },
    }
}
