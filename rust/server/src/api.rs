//! The HTTP API.

use std::convert::Infallible;
use std::fmt::Write as _;
use std::future::ready;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::rejection::{BytesRejection, PathRejection, QueryRejection};
use axum::extract::ws::WebSocketUpgrade;
use axum::extract::ws::rejection::WebSocketUpgradeRejection;
use axum::extract::{DefaultBodyLimit, Path, Query, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Extension, Json, Router};
use futures_util::StreamExt;
use futures_util::stream::{once, unfold};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use smortbox_agent::protocol::{
    BrowserAction, DesktopAction, FileEntry, MAX_FILE_BYTES, Process, Size,
};
use subtle::ConstantTimeEq;

use crate::archive::{
    ArchiveDownloadJson, ArchiveFileJson, ArchiveUploadJson, ArchiveUploadResult,
    DEFAULT_ARCHIVE_PATH, MAX_ARCHIVE_BYTES, base64_encode, normalize_base_path,
    prepare_json_upload, prepare_tar_upload,
};
use crate::live::{NewProcess, Output};
use crate::orchestrator::Orchestrator;
use crate::preview;
use crate::public_url::PublicUrl;
use crate::sandboxes::{
    BrowserReply, CommandResult, Error, Fork, MAX_STREAM_FILE_BYTES, NewCommand, NewSandbox,
    NewSnapshot, SandboxStats, Sandboxes, ServerInfo,
};
use crate::store::{OrgSecret, Port, Sandbox, Snapshot};
use crate::webhooks::Webhook;

const MIN_KEY_LEN: usize = 32;
const MAX_JSON_BYTES: usize = 256 * 1024;
const SSE_KEEPALIVE_INTERVAL: Duration = Duration::from_secs(15);

/// The admin key. It has no `Debug` or `Display`, so it can't end up in a log by accident.
#[derive(Clone)]
pub struct ApiKey(Arc<str>);

impl ApiKey {
    /// Returns `None` if the key is too short or can't be sent in a Bearer header.
    #[must_use]
    pub fn new(key: &str) -> Option<Self> {
        let usable = key.len() >= MIN_KEY_LEN && key.bytes().all(|byte| byte.is_ascii_graphic());
        usable.then(|| Self(key.into()))
    }

    #[must_use]
    pub fn matches(&self, given: &str) -> bool {
        self.0.as_bytes().ct_eq(given.as_bytes()).into()
    }
}

type Service<O> = State<Sandboxes<O>>;
type Id = Result<Path<String>, PathRejection>;
type FilePath = Result<Query<PathQuery>, QueryRejection>;
type Body = Result<Bytes, BytesRejection>;

impl Error {
    pub(crate) fn status(&self) -> StatusCode {
        match self {
            Self::Invalid { .. } => StatusCode::BAD_REQUEST,
            Self::NotFound(_) => StatusCode::NOT_FOUND,
            Self::LimitReached(_)
            | Self::SaveLimitReached(_)
            | Self::NoCapacity(_)
            | Self::Conflict { .. } => StatusCode::CONFLICT,
            Self::NotSupported(_) => StatusCode::NOT_IMPLEMENTED,
            Self::StartFailed { .. } | Self::StopFailed { .. } | Self::Backend(_) => {
                StatusCode::BAD_GATEWAY
            }
            Self::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }

    fn code(&self) -> &'static str {
        match self {
            Self::Invalid { code, .. } | Self::Conflict { code, .. } => code,
            Self::NotFound(_) => "not_found",
            Self::LimitReached(_) => "limit_reached",
            Self::SaveLimitReached(_) => "save_limit_reached",
            Self::NotSupported(_) => "not_supported",
            Self::NoCapacity(_) => "no_capacity",
            Self::StartFailed { .. } => "start_failed",
            Self::StopFailed { .. } => "stop_failed",
            Self::Backend(_) => "backend_failed",
            Self::Internal(_) => "internal",
        }
    }

    /// Hides the cause of internal errors.
    pub(crate) fn public_message(&self) -> String {
        match self {
            Self::Internal(_) => "something went wrong".into(),
            error => error.to_string(),
        }
    }
}

/// Builds the API. Only `/healthz` works without the key.
pub fn router<O: Orchestrator>(
    sandboxes: Sandboxes<O>,
    key: ApiKey,
    previews: PublicUrl,
) -> Router {
    let files = get(read_file::<O>)
        .put(write_file::<O>)
        .layer(DefaultBodyLimit::max(MAX_FILE_BYTES));
    let stream_files = get(read_file_content::<O>)
        .put(write_file_content::<O>)
        .layer(DefaultBodyLimit::max(MAX_STREAM_FILE_BYTES));
    let archive = get(download_archive::<O>)
        .post(upload_archive::<O>)
        .layer(DefaultBodyLimit::max(MAX_ARCHIVE_BYTES));
    let metrics = crate::metrics::Metrics::new();
    Router::new()
        .route("/v1/server", get(info::<O>))
        .route("/v1/events", get(events::<O>))
        .route("/v1/sandboxes", get(list::<O>).post(create::<O>))
        .route("/v1/sandboxes/{id}", get(show::<O>).delete(remove::<O>))
        .route("/v1/sandboxes/{id}/stats", get(stats::<O>))
        .route("/v1/sandboxes/{id}/archive", archive)
        .route("/v1/sandboxes/{id}/extend", post(extend::<O>))
        .route("/v1/sandboxes/{id}/pause", post(pause::<O>))
        .route("/v1/sandboxes/{id}/resume", post(resume::<O>))
        .route("/v1/sandboxes/{id}/fork", post(fork::<O>))
        .route("/v1/sandboxes/{id}/resize", post(resize::<O>))
        .route("/v1/sandboxes/{id}/restore", post(restore::<O>))
        .route("/v1/sandboxes/{id}/auto-suspend", post(auto_suspend::<O>))
        .route("/v1/sandboxes/{id}/snapshot", post(snapshot::<O>))
        .route("/v1/snapshots", get(list_snapshots::<O>))
        .route("/v1/snapshots/import", post(import_snapshot::<O>))
        .route(
            "/v1/snapshots/{id}",
            get(show_snapshot::<O>).delete(delete_snapshot::<O>),
        )
        .route(
            "/v1/sandboxes/{id}/processes",
            get(list_processes::<O>).post(start_process::<O>),
        )
        .route(
            "/v1/sandboxes/{id}/processes/{process}",
            get(read_process::<O>).delete(stop_process::<O>),
        )
        .route(
            "/v1/sandboxes/{id}/processes/{process}/follow",
            get(follow_process::<O>),
        )
        .route("/v1/sandboxes/{id}/terminal", get(terminal::<O>))
        .route(
            "/v1/sandboxes/{id}/ports",
            get(list_ports::<O>).post(share_port::<O>),
        )
        .route("/v1/sandboxes/{id}/ports/{port}", delete(unshare_port::<O>))
        .route("/v1/sandboxes/{id}/exec", post(exec::<O>))
        .route("/v1/sandboxes/{id}/files", files)
        .route("/v1/sandboxes/{id}/files/content", stream_files)
        .route("/v1/sandboxes/{id}/files/list", get(list_files::<O>))
        .route("/v1/sandboxes/{id}/desktop/start", post(desktop_start::<O>))
        .route("/v1/sandboxes/{id}/desktop/stop", post(desktop_stop::<O>))
        .route(
            "/v1/sandboxes/{id}/desktop/action",
            post(desktop_action::<O>),
        )
        .route(
            "/v1/sandboxes/{id}/desktop/screenshot",
            get(desktop_screenshot::<O>),
        )
        .merge(browser_routes::<O>())
        .route(
            "/v1/secrets",
            get(list_secrets::<O>).post(upsert_secret::<O>),
        )
        .route("/v1/secrets/{name}", delete(delete_secret::<O>))
        .route(
            "/v1/webhooks",
            get(list_webhooks::<O>).post(create_webhook::<O>),
        )
        .route("/v1/webhooks/{id}", delete(delete_webhook::<O>))
        .route("/metrics", get(prometheus_metrics::<O>))
        .route_layer(middleware::from_fn_with_state(key, require_key))
        .route("/healthz", get(|| async { "ok\n" }))
        .method_not_allowed_fallback(|| async { ApiError::MethodNotAllowed })
        .fallback(|| async { ApiError::from(Error::NotFound("route not found".into())) })
        .layer(DefaultBodyLimit::max(MAX_JSON_BYTES))
        .layer(Extension(previews))
        .layer(Extension(metrics.clone()))
        .layer(middleware::from_fn_with_state(
            metrics,
            crate::metrics::count_requests,
        ))
        .with_state(sandboxes)
}

fn browser_routes<O: Orchestrator>() -> Router<Sandboxes<O>> {
    let browser_ops = post(browser_op::<O>).layer(DefaultBodyLimit::max(MAX_FILE_BYTES));
    Router::new()
        .route("/v1/sandboxes/{id}/browser/start", post(browser_start::<O>))
        .route("/v1/sandboxes/{id}/browser/stop", post(browser_stop::<O>))
        .route(
            "/v1/sandboxes/{id}/browser/status",
            get(browser_status::<O>),
        )
        .route("/v1/sandboxes/{id}/browser/cdp", get(browser_cdp::<O>))
        .route(
            "/v1/sandboxes/{id}/browser/cdp/json/version",
            get(browser_cdp_version::<O>),
        )
        .route(
            "/v1/sandboxes/{id}/browser/cdp/json/list",
            get(browser_cdp_list::<O>),
        )
        .route("/v1/sandboxes/{id}/browser/{op}", browser_ops)
}

async fn require_key(State(key): State<ApiKey>, request: Request, next: Next) -> Response {
    match bearer(request.headers()) {
        Some(given) if key.matches(given) => next.run(request).await,
        _ => ApiError::Unauthorized.into_response(),
    }
}

fn bearer(headers: &HeaderMap) -> Option<&str> {
    if let Some(key) = headers.get("x-api-key").and_then(|v| v.to_str().ok()) {
        let trimmed = key.trim();
        if !trimmed.is_empty() {
            return Some(trimmed);
        }
    }
    let value = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = value.split_once(' ')?;
    scheme
        .eq_ignore_ascii_case("bearer")
        .then(|| token.trim_matches(' '))
}

/// Reads a JSON object. Serde would also accept an array, as fields in order.
fn parse<T: DeserializeOwned>(body: &[u8]) -> Result<T, ApiError> {
    let invalid = |message: String| {
        ApiError::from(Error::Invalid {
            code: "invalid_json",
            message,
        })
    };
    if body.trim_ascii_start().first() != Some(&b'{') {
        return Err(invalid("the body must be a JSON object".into()));
    }
    serde_json::from_slice(body).map_err(|error| invalid(error.to_string()))
}

/// Like [`parse`], but no body means all defaults.
fn parse_optional<T: DeserializeOwned + Default>(body: &[u8]) -> Result<T, ApiError> {
    if body.is_empty() {
        Ok(T::default())
    } else {
        parse(body)
    }
}

async fn info<O: Orchestrator>(State(api): Service<O>) -> Result<Json<ServerInfo>, ApiError> {
    Ok(Json(api.info().await?))
}

async fn list<O: Orchestrator>(State(api): Service<O>) -> Result<Json<Vec<Sandbox>>, ApiError> {
    Ok(Json(api.list().await?))
}

async fn show<O: Orchestrator>(State(api): Service<O>, id: Id) -> Result<Json<Sandbox>, ApiError> {
    let Path(id) = id?;
    Ok(Json(api.get(&id).await?))
}

async fn create<O: Orchestrator>(
    State(api): Service<O>,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, ApiError> {
    let idem_key = headers
        .get("idempotency-key")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    if let Some(key) = &idem_key
        && let Some(cached) = api
            .store()
            .get_idempotency(key.clone())
            .await
            .map_err(Error::from)?
    {
        let status = StatusCode::from_u16(cached.status).unwrap_or(StatusCode::CREATED);
        return Ok((
            status,
            [(header::CONTENT_TYPE, "application/json")],
            cached.body,
        )
            .into_response());
    }
    let new: NewSandbox = parse_optional(&body?)?;
    let created = api.create(new).await?;
    api.emit_webhook(
        "sandbox.started",
        serde_json::to_value(&created).unwrap_or_default(),
    )
    .await;
    if let Some(key) = idem_key
        && let Ok(json_body) = serde_json::to_string(&created)
    {
        let now = time::OffsetDateTime::now_utc()
            .format(&time::format_description::well_known::Rfc3339)
            .unwrap_or_default();
        let _ = api
            .store()
            .put_idempotency(
                key,
                "POST".into(),
                "/v1/sandboxes".into(),
                StatusCode::CREATED.as_u16(),
                json_body,
                now,
            )
            .await;
    }
    Ok((StatusCode::CREATED, Json(created)).into_response())
}

async fn remove<O: Orchestrator>(
    State(api): Service<O>,
    headers: HeaderMap,
    id: Id,
) -> Result<StatusCode, ApiError> {
    let Path(id) = id?;
    if let Some(confirm) = headers
        .get("x-confirm-delete")
        .and_then(|v| v.to_str().ok())
        && let Ok(found) = api.get(&id).await
    {
        let matches = confirm == found.id || (!found.name.is_empty() && confirm == found.name);
        if !matches {
            return Err(Error::Conflict {
                code: "delete_confirmation_required",
                message: "X-Confirm-Delete must match the sandbox ID or exact name".into(),
            }
            .into());
        }
    }
    api.delete(&id).await?;
    api.emit_webhook("sandbox.deleted", serde_json::json!({ "id": id }))
        .await;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExtendRequest {
    timeout_minutes: u32,
}

async fn extend<O: Orchestrator>(
    State(api): Service<O>,
    id: Id,
    body: Body,
) -> Result<Json<Sandbox>, ApiError> {
    let Path(id) = id?;
    let ExtendRequest { timeout_minutes } = parse(&body?)?;
    Ok(Json(api.extend(&id, timeout_minutes).await?))
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
struct ResumeRequest {
    timeout_minutes: Option<u32>,
}

async fn pause<O: Orchestrator>(State(api): Service<O>, id: Id) -> Result<Json<Sandbox>, ApiError> {
    let Path(id) = id?;
    Ok(Json(api.pause(&id).await?))
}

async fn resume<O: Orchestrator>(
    State(api): Service<O>,
    id: Id,
    body: Body,
) -> Result<Json<Sandbox>, ApiError> {
    let Path(id) = id?;
    let ResumeRequest { timeout_minutes } = parse_optional(&body?)?;
    Ok(Json(api.resume(&id, timeout_minutes).await?))
}

async fn fork<O: Orchestrator>(
    State(api): Service<O>,
    id: Id,
    body: Body,
) -> Result<(StatusCode, Json<Vec<Sandbox>>), ApiError> {
    let Path(id) = id?;
    let fork: Fork = parse_optional(&body?)?;
    Ok((StatusCode::CREATED, Json(api.fork(&id, fork).await?)))
}

async fn snapshot<O: Orchestrator>(
    State(api): Service<O>,
    id: Id,
    body: Body,
) -> Result<(StatusCode, Json<Snapshot>), ApiError> {
    let Path(id) = id?;
    let new: NewSnapshot = parse_optional(&body?)?;
    Ok((StatusCode::CREATED, Json(api.snapshot(&id, new).await?)))
}

async fn list_snapshots<O: Orchestrator>(
    State(api): Service<O>,
) -> Result<Json<Vec<Snapshot>>, ApiError> {
    Ok(Json(api.snapshots().await?))
}

async fn show_snapshot<O: Orchestrator>(
    State(api): Service<O>,
    id: Id,
) -> Result<Json<Snapshot>, ApiError> {
    let Path(id) = id?;
    Ok(Json(api.get_snapshot(&id).await?))
}

async fn delete_snapshot<O: Orchestrator>(
    State(api): Service<O>,
    headers: HeaderMap,
    id: Id,
) -> Result<StatusCode, ApiError> {
    let Path(id) = id?;
    if let Some(confirm) = headers
        .get("x-confirm-delete")
        .and_then(|v| v.to_str().ok())
        && let Ok(found) = api.get_snapshot(&id).await
    {
        let matches = confirm == found.id || (!found.name.is_empty() && confirm == found.name);
        if !matches {
            return Err(Error::Conflict {
                code: "delete_confirmation_required",
                message: "X-Confirm-Delete must match the snapshot ID or exact name".into(),
            }
            .into());
        }
    }
    api.delete_snapshot(&id).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ResizeRequest {
    cpus: Option<u32>,
    memory_mb: Option<u32>,
    #[serde(default)]
    restart: bool,
}

async fn resize<O: Orchestrator>(
    State(api): Service<O>,
    id: Id,
    body: Body,
) -> Result<Json<Sandbox>, ApiError> {
    let Path(id) = id?;
    let ResizeRequest {
        cpus,
        memory_mb,
        restart,
    } = parse(&body?)?;
    Ok(Json(api.resize(&id, cpus, memory_mb, restart).await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RestoreRequest {
    snapshot: String,
}

async fn restore<O: Orchestrator>(
    State(api): Service<O>,
    id: Id,
    body: Body,
) -> Result<Json<Sandbox>, ApiError> {
    let Path(id) = id?;
    let RestoreRequest { snapshot } = parse(&body?)?;
    Ok(Json(api.restore(&id, &snapshot).await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AutoSuspendRequest {
    idle_minutes: u32,
}

async fn auto_suspend<O: Orchestrator>(
    State(api): Service<O>,
    id: Id,
    body: Body,
) -> Result<Json<serde_json::Value>, ApiError> {
    let Path(id) = id?;
    let AutoSuspendRequest { idle_minutes } = parse(&body?)?;
    let minutes = api.set_auto_suspend(&id, idle_minutes).await?;
    Ok(Json(serde_json::json!({
        "sandbox_id": id,
        "idle_minutes": minutes,
    })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ImportSnapshotRequest {
    image: String,
    #[serde(default)]
    name: String,
}

async fn import_snapshot<O: Orchestrator>(
    State(api): Service<O>,
    body: Body,
) -> Result<(StatusCode, Json<Snapshot>), ApiError> {
    let ImportSnapshotRequest { image, name } = parse(&body?)?;
    Ok((
        StatusCode::CREATED,
        Json(api.import_snapshot(image, name).await?),
    ))
}

fn wants_auto_wake(headers: &HeaderMap) -> bool {
    headers
        .get("x-auto-wake")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
}

async fn exec<O: Orchestrator>(
    State(api): Service<O>,
    headers: HeaderMap,
    id: Id,
    body: Body,
) -> Result<Response, ApiError> {
    let Path(id) = id?;
    let mut command: NewCommand = parse(&body?)?;
    if wants_auto_wake(&headers) {
        command.auto_wake = true;
    }
    let wants_sse = headers
        .get(header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.contains("text/event-stream"));
    let result: CommandResult = api.exec(&id, command).await?;
    if wants_sse {
        let mut sse = String::new();
        if !result.stdout.is_empty() {
            let payload = serde_json::json!({ "data": result.stdout });
            let _ = write!(sse, "event: stdout\ndata: {payload}\n\n");
        }
        if !result.stderr.is_empty() {
            let payload = serde_json::json!({ "data": result.stderr });
            let _ = write!(sse, "event: stderr\ndata: {payload}\n\n");
        }
        let exit = serde_json::to_string(&result).unwrap_or_default();
        let _ = write!(sse, "event: exit\ndata: {exit}\n\n");
        return Ok((
            [
                (header::CONTENT_TYPE, "text/event-stream; charset=utf-8"),
                (header::CACHE_CONTROL, "no-cache"),
            ],
            sse,
        )
            .into_response());
    }
    Ok(Json(result).into_response())
}

type ProcessPath = Result<Path<(String, u32)>, PathRejection>;

async fn start_process<O: Orchestrator>(
    State(api): Service<O>,
    id: Id,
    body: Body,
) -> Result<(StatusCode, Json<Process>), ApiError> {
    let Path(id) = id?;
    let new: NewProcess = parse(&body?)?;
    let started = api.start_process(&id, new).await?;
    Ok((StatusCode::CREATED, Json(started)))
}

async fn list_processes<O: Orchestrator>(
    State(api): Service<O>,
    id: Id,
) -> Result<Json<Vec<Process>>, ApiError> {
    let Path(id) = id?;
    Ok(Json(api.processes(&id).await?))
}

#[derive(Deserialize)]
struct OutputQuery {
    #[serde(default)]
    offset: u64,
    #[serde(default)]
    wait_seconds: u32,
}

async fn read_process<O: Orchestrator>(
    State(api): Service<O>,
    path: ProcessPath,
    query: Result<Query<OutputQuery>, QueryRejection>,
) -> Result<Json<Output>, ApiError> {
    let Path((id, process)) = path?;
    let Query(OutputQuery {
        offset,
        wait_seconds,
    }) = query.map_err(|_| bad_query("offset and wait_seconds must be whole numbers"))?;
    let output = api.read_process(&id, process, offset, wait_seconds).await?;
    Ok(Json(output))
}

async fn follow_process<O: Orchestrator>(
    State(api): Service<O>,
    path: ProcessPath,
) -> Result<Response, ApiError> {
    let Path((id, process)) = path?;
    let output = api.follow_process(&id, process).await?;
    let headers = [
        (header::CONTENT_TYPE, "text/plain; charset=utf-8"),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
    ];
    Ok((headers, axum::body::Body::from_stream(output)).into_response())
}

async fn stop_process<O: Orchestrator>(
    State(api): Service<O>,
    path: ProcessPath,
) -> Result<Json<Process>, ApiError> {
    let Path((id, process)) = path?;
    Ok(Json(api.stop_process(&id, process).await?))
}

async fn terminal<O: Orchestrator>(
    State(api): Service<O>,
    id: Id,
    size: Result<Query<Size>, QueryRejection>,
    socket: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Result<Response, ApiError> {
    let Path(id) = id?;
    let Query(size) = size.map_err(|_| bad_query("add ?cols=80&rows=24"))?;
    let socket = socket.map_err(|_| bad_query("this route needs a WebSocket"))?;
    Ok(crate::terminal::upgrade(socket, &api, &id, size).await?)
}

#[derive(Serialize)]
struct SharedPort {
    port: u16,
    url: String,
}

impl SharedPort {
    fn new(shared: &Port, previews: &PublicUrl) -> Self {
        Self {
            port: shared.port,
            url: preview::link(previews, &shared.token),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ShareRequest {
    port: u16,
}

async fn share_port<O: Orchestrator>(
    State(api): Service<O>,
    Extension(previews): Extension<PublicUrl>,
    id: Id,
    body: Body,
) -> Result<(StatusCode, Json<SharedPort>), ApiError> {
    let Path(id) = id?;
    let ShareRequest { port } = parse(&body?)?;
    let shared = api.share_port(&id, port).await?;
    Ok((
        StatusCode::CREATED,
        Json(SharedPort::new(&shared, &previews)),
    ))
}

async fn list_ports<O: Orchestrator>(
    State(api): Service<O>,
    Extension(previews): Extension<PublicUrl>,
    id: Id,
) -> Result<Json<Vec<SharedPort>>, ApiError> {
    let Path(id) = id?;
    let shared = api.ports(&id).await?;
    let ports = shared.iter().map(|port| SharedPort::new(port, &previews));
    Ok(Json(ports.collect()))
}

async fn unshare_port<O: Orchestrator>(
    State(api): Service<O>,
    path: Result<Path<(String, u16)>, PathRejection>,
) -> Result<StatusCode, ApiError> {
    let Path((id, port)) = path?;
    api.unshare_port(&id, port).await?;
    Ok(StatusCode::NO_CONTENT)
}

fn bad_query(message: &str) -> ApiError {
    let message = message.to_owned();
    ApiError::Sandbox(Error::Invalid {
        code: "invalid_request",
        message,
    })
}

#[derive(Deserialize)]
struct PathQuery {
    path: String,
}

async fn read_file<O: Orchestrator>(
    State(api): Service<O>,
    id: Id,
    query: FilePath,
) -> Result<Response, ApiError> {
    let (Path(id), Query(PathQuery { path })) = (id?, query?);
    let body = api.read_file(&id, &path).await?;
    // The file comes from untrusted code, so a browser must never open it as a page.
    let headers = [
        (header::CONTENT_TYPE, "application/octet-stream"),
        (header::CONTENT_DISPOSITION, "attachment"),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
    ];
    Ok((headers, body).into_response())
}

async fn write_file<O: Orchestrator>(
    State(api): Service<O>,
    id: Id,
    query: FilePath,
    body: Body,
) -> Result<StatusCode, ApiError> {
    let (Path(id), Query(PathQuery { path })) = (id?, query?);
    api.write_file(&id, &path, &body?).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn list_files<O: Orchestrator>(
    State(api): Service<O>,
    id: Id,
    query: FilePath,
) -> Result<Json<Vec<FileEntry>>, ApiError> {
    let (Path(id), Query(PathQuery { path })) = (id?, query?);
    Ok(Json(api.list_files(&id, &path).await?))
}

async fn read_file_content<O: Orchestrator>(
    State(api): Service<O>,
    id: Id,
    query: FilePath,
) -> Result<Response, ApiError> {
    let (Path(id), Query(PathQuery { path })) = (id?, query?);
    let body = api.read_file_stream(&id, &path).await?;
    let headers = [
        (header::CONTENT_TYPE, "application/octet-stream"),
        (header::CONTENT_DISPOSITION, "attachment"),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
    ];
    Ok((headers, body).into_response())
}

async fn write_file_content<O: Orchestrator>(
    State(api): Service<O>,
    id: Id,
    query: FilePath,
    body: Body,
) -> Result<StatusCode, ApiError> {
    let (Path(id), Query(PathQuery { path })) = (id?, query?);
    api.write_file_stream(&id, &path, &body?).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Default, Deserialize)]
struct ArchiveQuery {
    path: Option<String>,
    format: Option<String>,
}

async fn upload_archive<O: Orchestrator>(
    State(api): Service<O>,
    headers: HeaderMap,
    id: Id,
    query: Result<Query<ArchiveQuery>, QueryRejection>,
    body: Body,
) -> Result<Json<ArchiveUploadResult>, ApiError> {
    let Path(id) = id?;
    let Query(query) = query.map_err(|_| bad_query("invalid archive query parameters"))?;
    let base_path = query.path.as_deref().unwrap_or(DEFAULT_ARCHIVE_PATH);
    let base = normalize_base_path(base_path).map_err(Error::from)?;
    let _ = api.get(&id).await?;
    let raw_body = body?;

    let media_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(|v| {
            v.split(';')
                .next()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase()
        });

    let batch = match media_type.as_deref() {
        Some(ct) if ct == "application/json" || ct.ends_with("+json") => {
            let payload: ArchiveUploadJson = parse(&raw_body)?;
            prepare_json_upload(&base, payload).map_err(Error::from)?
        }
        Some("application/x-tar" | "application/tar" | "application/octet-stream") => {
            prepare_tar_upload(&base, &raw_body).map_err(Error::from)?
        }
        None | Some("") => {
            if raw_body.trim_ascii_start().first() == Some(&b'{') {
                let payload: ArchiveUploadJson = parse(&raw_body)?;
                prepare_json_upload(&base, payload).map_err(Error::from)?
            } else {
                prepare_tar_upload(&base, &raw_body).map_err(Error::from)?
            }
        }
        Some(_) => {
            return Err(ApiError::from(Error::Invalid {
                code: "invalid_content_type",
                message: "Content-Type must be application/x-tar, application/octet-stream, or application/json".into(),
            }));
        }
    };

    let result = api
        .write_archive_batch(&id, batch, wants_auto_wake(&headers))
        .await?;
    Ok(Json(result))
}

async fn download_archive<O: Orchestrator>(
    State(api): Service<O>,
    headers: HeaderMap,
    id: Id,
    query: Result<Query<ArchiveQuery>, QueryRejection>,
) -> Result<Response, ApiError> {
    let Path(id) = id?;
    let Query(query) = query.map_err(|_| bad_query("invalid archive query parameters"))?;
    let base_path = query.path.as_deref().unwrap_or(DEFAULT_ARCHIVE_PATH);
    let wants_json = match query.format.as_deref() {
        Some("json") => true,
        Some("tar") => false,
        Some(_) => return Err(bad_query("format must be 'tar' or 'json'")),
        None => headers
            .get(header::ACCEPT)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|accept| {
                accept.contains("application/json") && !accept.contains("application/x-tar")
            }),
    };

    let (path, entries) = api
        .collect_archive(&id, base_path, wants_auto_wake(&headers))
        .await?;
    if wants_json {
        let files = entries
            .into_iter()
            .map(|entry| ArchiveFileJson {
                path: entry.path,
                size: entry.data.len() as u64,
                content_base64: base64_encode(&entry.data),
            })
            .collect();
        let headers = [
            (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
            (
                header::X_CONTENT_TYPE_OPTIONS,
                HeaderValue::from_static("nosniff"),
            ),
        ];
        return Ok((headers, Json(ArchiveDownloadJson { path, files })).into_response());
    }

    let tar_bytes = crate::archive::encode_tar(&entries).map_err(Error::from)?;
    let headers = [
        (
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/x-tar"),
        ),
        (
            header::CONTENT_DISPOSITION,
            HeaderValue::from_static("attachment; filename=\"workspace.tar\""),
        ),
        (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
        (
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        ),
    ];
    Ok((headers, tar_bytes).into_response())
}

async fn stats<O: Orchestrator>(
    State(api): Service<O>,
    id: Id,
) -> Result<Json<SandboxStats>, ApiError> {
    let Path(id) = id?;
    Ok(Json(api.stats(&id).await?))
}

#[derive(Default, Deserialize)]
struct EventsQuery {
    sandbox_id: Option<String>,
}

async fn events<O: Orchestrator>(
    State(api): Service<O>,
    query: Result<Query<EventsQuery>, QueryRejection>,
) -> Result<Response, ApiError> {
    let Query(EventsQuery { sandbox_id }) =
        query.map_err(|_| bad_query("invalid events query parameters"))?;
    let filter = sandbox_id.filter(|s| !s.is_empty());
    let rx = api.subscribe_events();
    let start = tokio::time::Instant::now() + SSE_KEEPALIVE_INTERVAL;
    let mut keepalive = tokio::time::interval_at(start, SSE_KEEPALIVE_INTERVAL);
    keepalive.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    let initial = once(ready(Ok::<Bytes, Infallible>(Bytes::from_static(
        b": connected\n\n",
    ))));
    let live = unfold(
        (rx, keepalive, filter),
        |(mut rx, mut keepalive, filter)| async move {
            loop {
                tokio::select! {
                    biased;
                    received = rx.recv() => {
                        match received {
                            Ok(event) => {
                                if let Some(ref wanted) = filter
                                    && event.sandbox_id.as_deref() != Some(wanted.as_str())
                                {
                                    continue;
                                }
                                if let Ok(payload) = serde_json::to_string(&event) {
                                    let frame = format!("event: {}\ndata: {payload}\n\n", event.event);
                                    return Some((Ok(Bytes::from(frame)), (rx, keepalive, filter)));
                                }
                            }
                            Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                                let frame = format!(": lagged {skipped}\n\n");
                                return Some((Ok(Bytes::from(frame)), (rx, keepalive, filter)));
                            }
                            Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                                return None;
                            }
                        }
                    }
                    _ = keepalive.tick() => {
                        return Some((
                            Ok(Bytes::from_static(b": keepalive\n\n")),
                            (rx, keepalive, filter),
                        ));
                    }
                }
            }
        },
    );
    let headers = [
        (
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/event-stream; charset=utf-8"),
        ),
        (header::CACHE_CONTROL, HeaderValue::from_static("no-cache")),
        (
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        ),
    ];
    Ok((headers, axum::body::Body::from_stream(initial.chain(live))).into_response())
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
struct DesktopStartRequest {
    width: Option<u16>,
    height: Option<u16>,
}

#[derive(Serialize)]
struct DesktopResult {
    ok: bool,
    details: String,
}

async fn desktop_start<O: Orchestrator>(
    State(api): Service<O>,
    id: Id,
    body: Body,
) -> Result<Json<DesktopResult>, ApiError> {
    let Path(id) = id?;
    let req: DesktopStartRequest = parse_optional(&body?)?;
    let (ok, details, _) = api
        .desktop_action(
            &id,
            DesktopAction::Start {
                width: req.width.unwrap_or(1280),
                height: req.height.unwrap_or(800),
            },
        )
        .await?;
    Ok(Json(DesktopResult { ok, details }))
}

async fn desktop_stop<O: Orchestrator>(
    State(api): Service<O>,
    id: Id,
) -> Result<Json<DesktopResult>, ApiError> {
    let Path(id) = id?;
    let (ok, details, _) = api.desktop_action(&id, DesktopAction::Stop).await?;
    Ok(Json(DesktopResult { ok, details }))
}

async fn desktop_action<O: Orchestrator>(
    State(api): Service<O>,
    id: Id,
    body: Body,
) -> Result<Json<DesktopResult>, ApiError> {
    let Path(id) = id?;
    let action: DesktopAction = parse(&body?)?;
    let (ok, details, _) = api.desktop_action(&id, action).await?;
    Ok(Json(DesktopResult { ok, details }))
}

async fn desktop_screenshot<O: Orchestrator>(
    State(api): Service<O>,
    id: Id,
) -> Result<Response, ApiError> {
    let Path(id) = id?;
    let (_, _, png) = api.desktop_action(&id, DesktopAction::Screenshot).await?;
    let headers = [
        (header::CONTENT_TYPE, "image/png"),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
    ];
    Ok((headers, png).into_response())
}

const BROWSER_OPS: &[&str] = &[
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

type BrowserOpPath = Result<Path<(String, String)>, PathRejection>;

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
struct BrowserStartRequest {
    modes: Vec<String>,
}

async fn browser_start<O: Orchestrator>(
    State(api): Service<O>,
    headers: HeaderMap,
    id: Id,
    body: Body,
) -> Result<Response, ApiError> {
    let Path(id) = id?;
    let req: BrowserStartRequest = parse_optional(&body?)?;
    for mode in &req.modes {
        if !matches!(mode.as_str(), "http" | "mcp" | "cdp") {
            return Err(ApiError::from(Error::Invalid {
                code: "invalid_browser_mode",
                message: format!("unsupported browser mode '{mode}'; expected http, mcp, or cdp"),
            }));
        }
    }
    let reply = api
        .browser_action(
            &id,
            BrowserAction::Start { modes: req.modes },
            &[],
            wants_auto_wake(&headers),
        )
        .await?;
    Ok(browser_lifecycle_response(reply))
}

async fn browser_stop<O: Orchestrator>(
    State(api): Service<O>,
    headers: HeaderMap,
    id: Id,
) -> Result<Response, ApiError> {
    let Path(id) = id?;
    let reply = api
        .browser_action(&id, BrowserAction::Stop, &[], wants_auto_wake(&headers))
        .await?;
    Ok(browser_lifecycle_response(reply))
}

async fn browser_status<O: Orchestrator>(
    State(api): Service<O>,
    headers: HeaderMap,
    id: Id,
) -> Result<Response, ApiError> {
    let Path(id) = id?;
    let reply = api
        .browser_action(&id, BrowserAction::Status, &[], wants_auto_wake(&headers))
        .await?;
    Ok(browser_lifecycle_response(reply))
}

async fn browser_cdp<O: Orchestrator>(
    State(api): Service<O>,
    headers: HeaderMap,
    id: Id,
    socket: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Result<Response, ApiError> {
    let Path(id) = id?;
    let socket = socket.map_err(|_| bad_query("this route needs a WebSocket"))?;
    Ok(crate::cdp::upgrade(socket, &api, &id, wants_auto_wake(&headers)).await?)
}

async fn browser_cdp_version<O: Orchestrator>(
    State(api): Service<O>,
    headers: HeaderMap,
    id: Id,
) -> Result<Response, ApiError> {
    let Path(id) = id?;
    Ok(crate::cdp::discovery(
        &api,
        &id,
        "/json/version",
        &headers,
        wants_auto_wake(&headers),
    )
    .await?)
}

async fn browser_cdp_list<O: Orchestrator>(
    State(api): Service<O>,
    headers: HeaderMap,
    id: Id,
) -> Result<Response, ApiError> {
    let Path(id) = id?;
    Ok(crate::cdp::discovery(&api, &id, "/json/list", &headers, wants_auto_wake(&headers)).await?)
}

async fn prometheus_metrics<O: Orchestrator>(
    State(api): Service<O>,
    Extension(metrics): Extension<crate::metrics::Metrics>,
) -> Result<Response, ApiError> {
    Ok(crate::metrics::render(&api, &metrics).await?)
}

async fn browser_op<O: Orchestrator>(
    State(api): Service<O>,
    headers: HeaderMap,
    path: BrowserOpPath,
    body: Body,
) -> Result<Response, ApiError> {
    let Path((id, op)) = path?;
    if !BROWSER_OPS.contains(&op.as_str()) {
        return Err(ApiError::from(Error::Invalid {
            code: "invalid_browser_op",
            message: format!("unsupported browser operation '{op}'"),
        }));
    }
    let raw_body = body?;
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map_or_else(
            || Some("application/json".to_owned()),
            |s| Some(s.to_owned()),
        );
    let action = BrowserAction::Request {
        method: "POST".into(),
        path: format!("/v1/{op}"),
        content_type,
    };
    let reply = api
        .browser_action(&id, action, &raw_body, wants_auto_wake(&headers))
        .await?;
    Ok(browser_raw_response(reply))
}

fn browser_lifecycle_response(reply: BrowserReply) -> Response {
    if !reply.body.is_empty() {
        return browser_raw_response(reply);
    }
    let status = StatusCode::from_u16(reply.status).unwrap_or(if reply.ok {
        StatusCode::OK
    } else {
        StatusCode::BAD_GATEWAY
    });
    let payload = serde_json::json!({
        "ok": reply.ok,
        "details": reply.details,
    });
    (
        status,
        [(
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        )],
        Json(payload),
    )
        .into_response()
}

fn browser_raw_response(reply: BrowserReply) -> Response {
    let status = StatusCode::from_u16(reply.status).unwrap_or(if reply.ok {
        StatusCode::OK
    } else {
        StatusCode::BAD_GATEWAY
    });
    let content_type = HeaderValue::from_str(&reply.content_type)
        .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream"));
    let headers = [
        (header::CONTENT_TYPE, content_type),
        (
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        ),
    ];
    (status, headers, reply.body).into_response()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UpsertSecretRequest {
    name: String,
    host: String,
    #[serde(default = "default_auth_header")]
    header: String,
    value: String,
}

fn default_auth_header() -> String {
    "Authorization".into()
}

async fn upsert_secret<O: Orchestrator>(
    State(api): Service<O>,
    body: Body,
) -> Result<(StatusCode, Json<OrgSecret>), ApiError> {
    let UpsertSecretRequest {
        name,
        host,
        header,
        value,
    } = parse(&body?)?;
    let saved = api.upsert_secret(name, host, header, value).await?;
    Ok((StatusCode::CREATED, Json(saved)))
}

async fn list_secrets<O: Orchestrator>(
    State(api): Service<O>,
) -> Result<Json<Vec<OrgSecret>>, ApiError> {
    Ok(Json(api.list_secrets().await?))
}

async fn delete_secret<O: Orchestrator>(
    State(api): Service<O>,
    name: Id,
) -> Result<StatusCode, ApiError> {
    let Path(name) = name?;
    api.delete_secret(&name).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateWebhookRequest {
    url: String,
    events: Vec<String>,
}

async fn create_webhook<O: Orchestrator>(
    State(api): Service<O>,
    body: Body,
) -> Result<(StatusCode, Json<Webhook>), ApiError> {
    let CreateWebhookRequest { url, events } = parse(&body?)?;
    let hook = api.create_webhook(url, events).await?;
    Ok((StatusCode::CREATED, Json(hook)))
}

async fn list_webhooks<O: Orchestrator>(
    State(api): Service<O>,
) -> Result<Json<Vec<Webhook>>, ApiError> {
    Ok(Json(api.list_webhooks().await?))
}

async fn delete_webhook<O: Orchestrator>(
    State(api): Service<O>,
    id: Id,
) -> Result<StatusCode, ApiError> {
    let Path(id) = id?;
    api.delete_webhook(&id).await?;
    Ok(StatusCode::NO_CONTENT)
}

enum ApiError {
    Unauthorized,
    MethodNotAllowed,
    BodyUnreadable(StatusCode),
    Sandbox(Error),
}

impl From<Error> for ApiError {
    fn from(error: Error) -> Self {
        Self::Sandbox(error)
    }
}

impl From<BytesRejection> for ApiError {
    fn from(rejection: BytesRejection) -> Self {
        Self::BodyUnreadable(rejection.status())
    }
}

impl From<PathRejection> for ApiError {
    fn from(_: PathRejection) -> Self {
        let message = "an ID or number in the address isn't valid".into();
        Self::Sandbox(Error::Invalid {
            code: "invalid_id",
            message,
        })
    }
}

impl From<QueryRejection> for ApiError {
    fn from(_: QueryRejection) -> Self {
        let message = "add ?path=/an/absolute/path".into();
        Self::Sandbox(Error::Invalid {
            code: "invalid_path",
            message,
        })
    }
}

#[derive(Serialize)]
struct ErrorBody<'a> {
    code: &'a str,
    message: &'a str,
}

fn answer(status: StatusCode, code: &str, message: &str) -> Response {
    (status, Json(ErrorBody { code, message })).into_response()
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let error = match self {
            Self::Unauthorized => {
                let message = "send Authorization: Bearer <key>";
                let answer = answer(StatusCode::UNAUTHORIZED, "unauthorized", message);
                return ([(header::WWW_AUTHENTICATE, "Bearer")], answer).into_response();
            }
            Self::MethodNotAllowed => {
                let message = "this route doesn't support that method";
                return answer(
                    StatusCode::METHOD_NOT_ALLOWED,
                    "method_not_allowed",
                    message,
                );
            }
            Self::BodyUnreadable(status) => {
                return answer(status, "invalid_body", "the request body couldn't be read");
            }
            Self::Sandbox(error) => error,
        };
        if let Error::Internal(cause) = &error {
            eprintln!("smortbox: {cause}");
        }
        answer(error.status(), error.code(), &error.public_message())
    }
}
