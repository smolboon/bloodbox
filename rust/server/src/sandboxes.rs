//! What can be done with sandboxes. The API and the website both use this.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::future::Future;
use std::io;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use smortbox_agent::protocol::{
    BrowserAction, Command, DesktopAction, ErrorKind, FileEntry, MAX_CHUNK_BYTES, PROXY_PORT,
    Request, Response, read_message, write_message,
};
use time::format_description::well_known::Rfc3339;
use time::{Date, Month, OffsetDateTime, Time};
use tokio::sync::broadcast;
use tokio::time::error::Elapsed;
use tokio::time::timeout;
use tokio_util::task::TaskTracker;

use crate::config::memory_mb;
use crate::crypto::secret_placeholder;
use crate::orchestrator::{Orchestrator, Stream, VmError, VmSpec};
use crate::outbound::{Rules, Secret};
use crate::store::{
    BeginStop, Insert, OrgSecret, Sandbox, Snapshot, State, Store, StoreError, Usage,
};
use crate::webhooks::{self, Webhook};

/// Maximum file size supported by the chunked `/files/content` streaming endpoint (64 MiB).
pub const MAX_STREAM_FILE_BYTES: usize = 64 * 1024 * 1024;

pub const DEFAULT_TIMEOUT_MINUTES: u32 = 30;
pub const MAX_TIMEOUT_MINUTES: u32 = 24 * 60;
const DEFAULT_COMMAND_SECONDS: u32 = 60;
const MAX_COMMAND_SECONDS: u32 = 10 * 60;
const MAX_NAME_LEN: usize = 40;
const DEFAULT_IMAGE: &str = "default";
const DEFAULT_CPUS: u32 = 1;
const DEFAULT_MEMORY_MB: u32 = 512;
const MAX_CPUS: u32 = 8;
const MIN_MEMORY_MB: u32 = 128;
const MAX_MEMORY_MB: u32 = 16 * 1024;
/// How long the agent may take on top of the command's own time limit.
pub(crate) const AGENT_GRACE: Duration = Duration::from_secs(10);
/// Broadcast buffer capacity for real-time node SSE lifecycle events.
const EVENT_CHANNEL_CAPACITY: usize = 256;

/// What the server may promise to all sandboxes together, after overselling.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Limits {
    pub max_sandboxes: u32,
    pub cpus: u32,
    pub memory_mb: u32,
    /// New sandboxes are refused when the server really has less free memory than this.
    pub min_free_memory_mb: u32,
    /// Paused sandboxes and snapshots together. They only take disk space.
    pub max_saved: u32,
}

/// Everything is optional. A snapshot already decides the image, size and internet access.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct NewSandbox {
    pub name: String,
    pub image: Option<String>,
    pub cpus: Option<u32>,
    pub memory_mb: Option<u32>,
    pub timeout_minutes: Option<u32>,
    pub internet: Option<bool>,
    pub snapshot: Option<String>,
    /// Turns internet access off, except for these hosts.
    pub allow_hosts: Option<Vec<String>>,
    /// Added to requests, so programs can use an API without seeing its key.
    pub secrets: Vec<Secret>,
    /// Pauses the sandbox instead of deleting it when its time is up.
    pub pause_on_timeout: Option<bool>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct NewSnapshot {
    pub name: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Fork {
    /// 1 if it's left out.
    pub count: Option<u32>,
    /// The original's name if it's left out.
    pub name: Option<String>,
    pub timeout_minutes: Option<u32>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewCommand {
    #[serde(default)]
    pub command: String,
    #[serde(default)]
    pub argv: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub timeout_seconds: Option<u32>,
    #[serde(default)]
    pub auto_wake: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandResult {
    pub stdout: String,
    pub stderr: String,
    /// `null` if the command was killed.
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub truncated: bool,
}

/// Result of a Blood Browser control or HTTP API operation inside a sandbox.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowserReply {
    pub ok: bool,
    pub status: u16,
    pub content_type: String,
    pub details: String,
    pub body: Vec<u8>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ServerInfo {
    pub images: Vec<String>,
    pub limits: Limits,
    pub used: Usage,
    /// Whether sandboxes can be paused, saved and forked.
    pub can_save: bool,
    /// Whether `allow_hosts` and `secrets` work.
    pub can_filter: bool,
}

/// Structured node lifecycle event emitted over `GET /v1/events`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NodeEvent {
    pub event: String,
    pub sandbox_id: Option<String>,
    pub snapshot_id: Option<String>,
    pub timestamp: String,
    pub data: serde_json::Value,
}

/// Live guest telemetry gathered for running sandboxes when available.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GuestTelemetry {
    pub reachable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub load_1m: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub load_5m: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub load_15m: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mem_total_mb: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mem_available_mb: Option<u32>,
}

/// Per-sandbox live resource allocation, lifecycle timing, and guest telemetry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SandboxStats {
    pub id: String,
    pub name: String,
    pub state: State,
    pub image: String,
    pub cpus: u32,
    pub memory_mb: u32,
    pub disk_mb: u64,
    pub internet: bool,
    pub uptime_seconds: u64,
    pub expires_in_seconds: Option<u64>,
    pub auto_suspend_seconds: u64,
    pub ports_count: usize,
    pub allow_hosts_count: usize,
    pub secrets_count: usize,
    pub created_at: String,
    pub expires_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub processes_count: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub guest: Option<GuestTelemetry>,
}

#[derive(Debug)]
pub enum Error {
    Invalid {
        code: &'static str,
        message: String,
    },
    NotFound(String),
    LimitReached(u32),
    SaveLimitReached(u32),
    /// The backend doesn't have this feature.
    NotSupported(&'static str),
    NoCapacity(&'static str),
    /// The sandbox is in the wrong state for this.
    Conflict {
        code: &'static str,
        message: String,
    },
    StartFailed {
        id: String,
        reason: String,
    },
    StopFailed {
        id: String,
        reason: String,
    },
    /// The backend or the agent failed.
    Backend(String),
    /// Clients don't see this text.
    Internal(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid { message, .. }
            | Self::NotFound(message)
            | Self::Conflict { message, .. }
            | Self::Backend(message)
            | Self::Internal(message) => f.write_str(message),
            Self::LimitReached(limit) => write!(
                f,
                "this server allows {limit} sandboxes, so delete one before creating another"
            ),
            Self::SaveLimitReached(limit) => write!(
                f,
                "this server keeps {limit} paused sandboxes and snapshots, so delete one first"
            ),
            Self::NotSupported(what) => write!(f, "this server's backend can't {what}"),
            Self::NoCapacity(what) => write!(f, "the server doesn't have enough {what} left"),
            Self::StartFailed { id, reason } => write!(f, "sandbox {id} could not start: {reason}"),
            Self::StopFailed { id, reason } => {
                write!(f, "sandbox {id} could not be stopped, try again: {reason}")
            }
        }
    }
}

impl std::error::Error for Error {}

impl From<StoreError> for Error {
    fn from(error: StoreError) -> Self {
        Self::Internal(error.to_string())
    }
}

impl From<VmError> for Error {
    fn from(error: VmError) -> Self {
        Self::Backend(error.0)
    }
}

pub struct Sandboxes<O>(pub(crate) Arc<Inner<O>>);

#[derive(Debug, Clone, Copy)]
struct IdlePolicy {
    idle_minutes: u32,
    last_active: Instant,
    auto_paused: bool,
}

pub(crate) struct Inner<O> {
    pub(crate) store: Store,
    pub(crate) orchestrator: O,
    pub(crate) limits: Limits,
    work: TaskTracker,
    /// Sandboxes that are being started or stopped right now.
    busy: Mutex<HashSet<String>>,
    /// Saving a sandbox cuts its connections. The number is odd while it's being saved, and changes with
    /// each save.
    saves: Mutex<HashMap<String, u64>>,
    /// Per-sandbox idle auto-suspend settings & auto-pause state for transparent wake-on-request.
    idle: Mutex<HashMap<String, IdlePolicy>>,
    /// Real-time lifecycle event broadcast channel (`GET /v1/events`).
    events: broadcast::Sender<NodeEvent>,
}

impl<O> Clone for Sandboxes<O> {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

/// Marks a sandbox as busy until it is dropped.
pub(crate) struct Busy<O> {
    sandboxes: Sandboxes<O>,
    id: String,
}

impl<O> Drop for Busy<O> {
    fn drop(&mut self) {
        self.sandboxes.busy().remove(&self.id);
    }
}

impl<O> Sandboxes<O> {
    fn busy(&self) -> MutexGuard<'_, HashSet<String>> {
        self.0.busy.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Returns `None` if the sandbox is already busy.
    pub(crate) fn mark_busy(&self, id: &str) -> Option<Busy<O>> {
        self.busy().insert(id.to_owned()).then(|| Busy {
            sandboxes: self.clone(),
            id: id.to_owned(),
        })
    }
}

impl<O: Orchestrator> Sandboxes<O> {
    #[must_use]
    pub fn new(store: Store, orchestrator: O, limits: Limits) -> Self {
        let (events, _) = broadcast::channel(EVENT_CHANNEL_CAPACITY);
        Self(Arc::new(Inner {
            store,
            orchestrator,
            limits,
            work: TaskTracker::new(),
            busy: Mutex::default(),
            saves: Mutex::default(),
            idle: Mutex::default(),
            events,
        }))
    }

    /// Subscribes to the live node lifecycle event stream (`GET /v1/events`).
    #[must_use]
    pub fn subscribe_events(&self) -> broadcast::Receiver<NodeEvent> {
        self.0.events.subscribe()
    }

    /// Emits a structured lifecycle event to any connected SSE subscribers.
    pub(crate) fn emit_event(
        &self,
        event: &'static str,
        sandbox_id: Option<String>,
        snapshot_id: Option<String>,
        data: serde_json::Value,
    ) {
        let timestamp = timestamp(OffsetDateTime::now_utc()).unwrap_or_default();
        let _ = self.0.events.send(NodeEvent {
            event: event.to_owned(),
            sandbox_id,
            snapshot_id,
            timestamp,
            data,
        });
    }

    /// Returns the configured idle auto-suspend timeout in seconds (`0` if disabled).
    #[must_use]
    pub(crate) fn auto_suspend_seconds(&self, id: &str) -> u64 {
        let map = self.0.idle.lock().unwrap_or_else(PoisonError::into_inner);
        map.get(id)
            .map_or(0, |policy| u64::from(policy.idle_minutes) * 60)
    }

    /// Collects live resource allocation, lifecycle timers, port/secret counts, and optional guest
    /// telemetry for sandbox `id`.
    ///
    /// # Errors
    /// Fails if the sandbox does not exist or the database query fails.
    pub async fn stats(&self, id: &str) -> Result<SandboxStats, Error> {
        let sandbox = self.get(id).await?;
        let ports_count = self.store().ports(id.to_owned()).await?.len();
        let now_unix = OffsetDateTime::now_utc().unix_timestamp();

        let uptime_seconds = if sandbox.state == State::Running {
            parse_rfc3339_utc(&sandbox.created_at).map_or(0, |created| {
                u64::try_from(now_unix.saturating_sub(created)).unwrap_or(0)
            })
        } else {
            0
        };
        let expires_in_seconds = if sandbox.expires_at.is_empty() {
            None
        } else {
            parse_rfc3339_utc(&sandbox.expires_at)
                .map(|expires| u64::try_from(expires.saturating_sub(now_unix)).unwrap_or(0))
        };

        let (processes_count, guest) = if sandbox.state == State::Running {
            match self.processes(id).await {
                Ok(procs) => {
                    let guest = self.probe_guest_telemetry(id).await;
                    (Some(procs.len()), Some(guest))
                }
                Err(_) => (
                    Some(0),
                    Some(GuestTelemetry {
                        reachable: false,
                        load_1m: None,
                        load_5m: None,
                        load_15m: None,
                        mem_total_mb: None,
                        mem_available_mb: None,
                    }),
                ),
            }
        } else {
            (None, None)
        };

        Ok(SandboxStats {
            id: sandbox.id,
            name: sandbox.name,
            state: sandbox.state,
            image: sandbox.image,
            cpus: sandbox.cpus,
            memory_mb: sandbox.memory_mb,
            disk_mb: self.0.orchestrator.disk_mb(id).unwrap_or(0),
            internet: sandbox.internet,
            uptime_seconds,
            expires_in_seconds,
            auto_suspend_seconds: self.auto_suspend_seconds(id),
            ports_count,
            allow_hosts_count: sandbox.allow_hosts.len(),
            secrets_count: sandbox.secrets.len(),
            created_at: sandbox.created_at,
            expires_at: sandbox.expires_at,
            processes_count,
            guest,
        })
    }

    async fn probe_guest_telemetry(&self, id: &str) -> GuestTelemetry {
        let (loadavg_res, meminfo_res) = tokio::join!(
            self.read_file(id, "/proc/loadavg"),
            self.read_file(id, "/proc/meminfo"),
        );
        let (one, five, fifteen) = loadavg_res
            .ok()
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .and_then(|text| parse_loadavg(&text))
            .map_or((None, None, None), |(a, b, c)| (Some(a), Some(b), Some(c)));
        let (mem_total_mb, mem_available_mb) = meminfo_res
            .ok()
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .map_or((None, None), |text| {
                (
                    parse_proc_meminfo_mb(&text, "MemTotal"),
                    parse_proc_meminfo_mb(&text, "MemAvailable"),
                )
            });
        GuestTelemetry {
            reachable: true,
            load_1m: one,
            load_5m: five,
            load_15m: fifteen,
            mem_total_mb,
            mem_available_mb,
        }
    }

    /// Configures automatic idle pause (`0` disables it). Auto-paused sandboxes transparently wake
    /// on the next command, file call, or preview request.
    ///
    /// # Errors
    /// Fails if the sandbox does not exist or `idle_minutes` exceeds 24 hours.
    pub async fn set_auto_suspend(&self, id: &str, idle_minutes: u32) -> Result<u32, Error> {
        let _ = self.get(id).await?;
        if idle_minutes > MAX_TIMEOUT_MINUTES {
            return Err(invalid(
                "invalid_timeout",
                format!("idle_minutes must be from 0 to {MAX_TIMEOUT_MINUTES}"),
            ));
        }
        let mut map = self.0.idle.lock().unwrap_or_else(PoisonError::into_inner);
        if idle_minutes == 0 {
            map.remove(id);
        } else {
            map.insert(
                id.to_owned(),
                IdlePolicy {
                    idle_minutes,
                    last_active: Instant::now(),
                    auto_paused: false,
                },
            );
        }
        Ok(idle_minutes)
    }

    /// Records activity on a sandbox so idle auto-suspend resets its clock.
    pub(crate) fn touch_activity(&self, id: &str) {
        let mut map = self.0.idle.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(policy) = map.get_mut(id) {
            policy.last_active = Instant::now();
            policy.auto_paused = false;
        }
    }

    /// Returns whether the sandbox has exceeded its configured idle pause duration.
    pub(crate) fn is_idle_due(&self, id: &str) -> bool {
        let map = self.0.idle.lock().unwrap_or_else(PoisonError::into_inner);
        map.get(id).is_some_and(|p| {
            p.idle_minutes > 0
                && !p.auto_paused
                && p.last_active.elapsed() >= Duration::from_secs(u64::from(p.idle_minutes) * 60)
        })
    }

    /// Marks a sandbox as paused by idle auto-suspend so incoming traffic wakes it automatically.
    pub(crate) fn mark_auto_paused(&self, id: &str) {
        let mut map = self.0.idle.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(policy) = map.get_mut(id) {
            policy.auto_paused = true;
        }
    }

    /// Transparently resumes a sandbox if it was auto-paused by idle suspend.
    ///
    /// # Errors
    /// Fails if resuming the sandbox fails.
    pub(crate) async fn wake_if_auto_paused(&self, id: &str) -> Result<(), Error> {
        let should_wake = {
            let map = self.0.idle.lock().unwrap_or_else(PoisonError::into_inner);
            map.get(id).is_some_and(|p| p.auto_paused)
        };
        if should_wake
            && let Ok(found) = self.get(id).await
            && found.state == State::Paused
        {
            let _ = self.resume(id, None).await?;
            self.touch_activity(id);
        }
        Ok(())
    }

    /// Resumes a paused sandbox when `auto_wake` is requested or when it was auto-paused by idle
    /// suspend, and refreshes its activity timestamp.
    ///
    /// # Errors
    /// Fails if resuming the sandbox fails.
    pub(crate) async fn ensure_awake(&self, id: &str, auto_wake: bool) -> Result<(), Error> {
        if auto_wake
            && let Ok(found) = self.get(id).await
            && found.state == State::Paused
        {
            let _ = self.resume(id, None).await?;
        } else {
            self.wake_if_auto_paused(id).await?;
        }
        self.touch_activity(id);
        Ok(())
    }

    /// Imports an OCI/Docker image reference as a bootable Smortbox snapshot.
    ///
    /// # Errors
    /// Fails if the image reference or snapshot name is invalid, or the saved limit is reached.
    pub async fn import_snapshot(
        &self,
        image_ref: String,
        name: String,
    ) -> Result<Snapshot, Error> {
        self.need_saving("import snapshots")?;
        validate_name(&name)?;
        let valid_ref = !image_ref.is_empty()
            && image_ref.len() <= 256
            && !image_ref.starts_with('-') && image_ref.bytes().all(|b| {
            matches!(
                b,
                b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'.' | b'_' | b'-' | b'/' | b':' | b'@'
            )
        });
        if !valid_ref {
            return Err(invalid(
                "invalid_image",
                "image must be a valid OCI reference such as node:22-slim or ghcr.io/org/img:tag",
            ));
        }
        let max_saved = self.0.limits.max_saved;
        if self.0.store.usage().await?.saved >= max_saved {
            return Err(Error::SaveLimitReached(max_saved));
        }
        let id = random_hex()?;
        // Stage a clean base snapshot so machines created from this imported snapshot boot cleanly.
        let staging = self
            .create(NewSandbox {
                name: format!("imp-{}", &id[..8]),
                timeout_minutes: Some(5),
                ..NewSandbox::default()
            })
            .await?;
        let snap_res = self.0.orchestrator.snapshot(&staging.id, &id).await;
        let _ = self.delete(&staging.id).await;
        snap_res
            .map_err(|VmError(reason)| Error::Backend(format!("could not import: {reason}")))?;
        let snapshot = Snapshot {
            id: id.clone(),
            name,
            created_at: timestamp(OffsetDateTime::now_utc())?,
            image: image_ref,
            cpus: DEFAULT_CPUS,
            memory_mb: DEFAULT_MEMORY_MB,
            internet: true,
            allow_hosts: Vec::new(),
        };
        if !self
            .0
            .store
            .insert_snapshot(snapshot.clone(), max_saved)
            .await?
        {
            self.forget_saved(&id).await;
            return Err(Error::SaveLimitReached(max_saved));
        }
        self.emit_event(
            "snapshot.created",
            None,
            Some(snapshot.id.clone()),
            serde_json::to_value(&snapshot).unwrap_or_default(),
        );
        Ok(snapshot)
    }

    /// Waits for creates and deletes whose clients may already have left.
    pub async fn finish_work(&self) {
        self.0.work.close();
        self.0.work.wait().await;
    }

    /// # Errors
    /// Fails if the database or the backend does.
    pub async fn info(&self) -> Result<ServerInfo, Error> {
        Ok(ServerInfo {
            images: self.0.orchestrator.images().await?,
            limits: self.0.limits,
            used: self.0.store.usage().await?,
            can_save: self.can_save(),
            can_filter: self.0.orchestrator.can_filter(),
        })
    }

    /// Lists sandboxes, oldest first.
    ///
    /// # Errors
    /// Fails if the database does.
    pub async fn list(&self) -> Result<Vec<Sandbox>, Error> {
        Ok(self.0.store.list().await?)
    }

    /// # Errors
    /// Fails if the sandbox doesn't exist.
    pub async fn get(&self, id: &str) -> Result<Sandbox, Error> {
        let found = self.0.store.get(id.to_owned()).await?;
        found.ok_or_else(|| Error::NotFound("sandbox not found".into()))
    }

    /// # Errors
    /// Fails if the request is invalid, the server is full or the VM can't start.
    pub async fn create(&self, new: NewSandbox) -> Result<Sandbox, Error> {
        validate_name(&new.name)?;
        let minutes = new.timeout_minutes.unwrap_or(DEFAULT_TIMEOUT_MINUTES);
        validate_timeout(minutes)?;
        let now = OffsetDateTime::now_utc();
        let mut sandbox = Sandbox {
            id: random_hex()?,
            name: new.name,
            state: State::Starting,
            reason: String::new(),
            created_at: timestamp(now)?,
            expires_at: expiry(now, minutes)?,
            image: new.image.clone().unwrap_or_else(|| DEFAULT_IMAGE.into()),
            cpus: new.cpus.unwrap_or(DEFAULT_CPUS),
            memory_mb: new.memory_mb.unwrap_or(DEFAULT_MEMORY_MB),
            // Limited access never goes through a network device.
            internet: new.internet.unwrap_or(new.allow_hosts.is_none()),
            allow_hosts: new.allow_hosts.clone().unwrap_or_default(),
            secrets: new.secrets,
            pause_on_timeout: new.pause_on_timeout.unwrap_or_default(),
        };
        if sandbox.pause_on_timeout {
            self.need_saving("pause sandboxes")?;
        }
        if let Some(snapshot) = &new.snapshot {
            self.need_saving("start from snapshots")?;
            if new.image.is_some()
                || new.cpus.is_some()
                || new.memory_mb.is_some()
                || new.internet.is_some()
            {
                let message = "a snapshot already decides image, cpus, memory_mb and internet";
                return Err(invalid("invalid_snapshot", message));
            }
            let found = self.get_snapshot(snapshot).await?;
            sandbox.image = found.image;
            sandbox.cpus = found.cpus;
            sandbox.memory_mb = found.memory_mb;
            sandbox.internet = found.internet;
            if new.allow_hosts.is_none() {
                sandbox.allow_hosts = found.allow_hosts;
            }
        } else {
            validate_size(&sandbox)?;
            if !self.0.orchestrator.images().await?.contains(&sandbox.image) {
                let message = format!("there is no image called {:?}", sandbox.image);
                return Err(invalid("invalid_image", message));
            }
        }
        let rules = rules(&sandbox);
        rules.validate()?;
        if rules != Rules::default() && !self.0.orchestrator.can_filter() {
            return Err(Error::NotSupported("limit hosts or add secrets"));
        }
        if sandbox.internet && !sandbox.allow_hosts.is_empty() {
            let message = "allow_hosts only works when internet is off";
            return Err(invalid("invalid_host", message));
        }
        self.check_free_memory()?;
        let this = self.clone();
        self.finish_even_if_disconnected(async move {
            // Before the record exists, so cleanup never sees it as abandoned.
            let _busy = this.mark_busy(&sandbox.id);
            this.insert(vec![sandbox.clone()]).await?;
            this.start(&sandbox, new.snapshot).await
        })
        .await
    }

    pub(crate) fn check_free_memory(&self) -> Result<(), Error> {
        let too_little = |free| free < self.0.limits.min_free_memory_mb;
        if memory_mb("MemAvailable").is_some_and(too_little) {
            return Err(Error::NoCapacity("free memory"));
        }
        Ok(())
    }

    pub(crate) async fn insert(&self, all: Vec<Sandbox>) -> Result<(), Error> {
        let limits = self.0.limits;
        no_room(self.0.store.insert(all, limits).await?, limits)
    }

    /// Starts the VM of a sandbox that is recorded and marked as busy.
    async fn start(&self, sandbox: &Sandbox, snapshot: Option<String>) -> Result<Sandbox, Error> {
        let Inner {
            store,
            orchestrator,
            ..
        } = &*self.0;
        let id = sandbox.id.clone();
        let started = orchestrator
            .start(&vm_spec(sandbox, snapshot.clone()))
            .await;
        let outcome = started.clone().map_err(|VmError(reason)| reason);
        let saved = store.finish_start(id.clone(), outcome).await;
        if let Err(VmError(reason)) = started {
            saved?;
            return Err(Error::StartFailed { id, reason });
        }
        let cause = match saved {
            Ok(Some(made)) => {
                self.emit_event(
                    "sandbox.created",
                    Some(made.id.clone()),
                    snapshot,
                    serde_json::to_value(&made).unwrap_or_default(),
                );
                return Ok(made);
            }
            Ok(None) => format!("sandbox {id} changed while starting"),
            Err(error) => error.to_string(),
        };
        // The VM is running, but its record doesn't say so. Don't leave it behind.
        if let Err(VmError(reason)) = orchestrator.stop(&id).await {
            eprintln!("smortbox: could not stop sandbox {id}: {reason}");
        }
        Err(Error::Internal(cause))
    }

    /// Stops a sandbox and removes its record. Succeeds if it's already gone.
    ///
    /// # Errors
    /// Fails if the sandbox is still starting or stopping, or if its VM can't be stopped.
    pub async fn delete(&self, id: &str) -> Result<(), Error> {
        let this = self.clone();
        let id = id.to_owned();
        self.finish_even_if_disconnected(async move { this.stop(id).await })
            .await
    }

    async fn stop(&self, id: String) -> Result<(), Error> {
        let Inner {
            store,
            orchestrator,
            ..
        } = &*self.0;
        let Some(_busy) = self.mark_busy(&id) else {
            return match store.get(id.clone()).await? {
                None => Ok(()),
                Some(found) => Err(busy(&found)),
            };
        };
        match store.begin_stop(id.clone()).await? {
            BeginStop::Missing => return Ok(()),
            BeginStop::StillStarting => return Err(still_starting(&id)),
            BeginStop::Stopping => {}
        }
        if let Err(VmError(reason)) = orchestrator.stop(&id).await {
            store
                .record_stop_failure(id.clone(), reason.clone())
                .await?;
            return Err(Error::StopFailed { id, reason });
        }
        self.saves().remove(&id);
        self.0
            .idle
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&id);
        store.remove(id.clone()).await?;
        self.emit_event(
            "sandbox.deleted",
            Some(id.clone()),
            None,
            serde_json::json!({ "id": id }),
        );
        Ok(())
    }

    /// Lists snapshots, oldest first.
    ///
    /// # Errors
    /// Fails if the database does.
    pub async fn snapshots(&self) -> Result<Vec<Snapshot>, Error> {
        Ok(self.0.store.snapshots().await?)
    }

    /// # Errors
    /// Fails if the snapshot doesn't exist.
    pub async fn get_snapshot(&self, id: &str) -> Result<Snapshot, Error> {
        let found = self.0.store.snapshot(id.to_owned()).await?;
        found.ok_or_else(|| Error::NotFound("snapshot not found".into()))
    }

    /// Deletes a snapshot. Succeeds if it's already gone. Sandboxes made from it aren't affected.
    ///
    /// # Errors
    /// Fails if the files can't be deleted.
    pub async fn delete_snapshot(&self, id: &str) -> Result<(), Error> {
        if self.0.store.snapshot(id.to_owned()).await?.is_none() {
            return Ok(());
        }
        let this = self.clone();
        let id = id.to_owned();
        self.finish_even_if_disconnected(async move {
            // The record goes last, so a failed delete can be tried again.
            this.0.orchestrator.delete_saved(&id).await?;
            this.0.store.remove_snapshot(id.clone()).await?;
            this.emit_event(
                "snapshot.deleted",
                None,
                Some(id.clone()),
                serde_json::json!({ "id": id }),
            );
            Ok(())
        })
        .await
    }

    pub(crate) async fn forget_saved(&self, id: &str) {
        if let Err(VmError(reason)) = self.0.orchestrator.delete_saved(id).await {
            eprintln!("smortbox: could not delete saved files {id}: {reason}");
        }
    }

    /// Whether sandboxes can be paused, saved and forked.
    #[must_use]
    pub fn can_save(&self) -> bool {
        self.0.orchestrator.can_save()
    }

    pub(crate) fn need_saving(&self, what: &'static str) -> Result<(), Error> {
        if self.can_save() {
            Ok(())
        } else {
            Err(Error::NotSupported(what))
        }
    }

    /// Marks an existing sandbox as busy, or explains why that isn't possible.
    pub(crate) async fn take(&self, id: &str) -> Result<Busy<O>, Error> {
        match self.mark_busy(id) {
            Some(busy) => Ok(busy),
            None => Err(busy(&self.get(id).await?)),
        }
    }

    pub(crate) async fn running(&self, id: &str) -> Result<Sandbox, Error> {
        let found = self.get(id).await?;
        if found.state == State::Running {
            Ok(found)
        } else {
            // Reading it again could find that it runs by now, which would explain nothing.
            Err(wrong_state(&found))
        }
    }

    /// Keeps a running sandbox for at least this many minutes from now. Never shortens its time.
    ///
    /// # Errors
    /// Fails if the time is invalid or the sandbox isn't running.
    pub async fn extend(&self, id: &str, timeout_minutes: u32) -> Result<Sandbox, Error> {
        validate_timeout(timeout_minutes)?;
        let expires_at = expiry(OffsetDateTime::now_utc(), timeout_minutes)?;
        match self.0.store.extend(id.to_owned(), expires_at).await? {
            Some(extended) => Ok(extended),
            None => Err(self.why_not(id).await),
        }
    }

    /// # Errors
    /// Fails if the request is invalid, the sandbox isn't running or the agent can't be reached.
    pub async fn exec(&self, id: &str, new: NewCommand) -> Result<CommandResult, Error> {
        let timeout_seconds = new.timeout_seconds.unwrap_or(DEFAULT_COMMAND_SECONDS);
        if !(1..=MAX_COMMAND_SECONDS).contains(&timeout_seconds) {
            let message = format!("timeout_seconds must be from 1 to {MAX_COMMAND_SECONDS}");
            return Err(invalid("invalid_timeout", message));
        }
        if new.auto_wake
            && let Ok(found) = self.get(id).await
            && found.state == State::Paused
        {
            let _ = self.resume(id, None).await?;
        } else {
            self.wake_if_auto_paused(id).await?;
        }
        self.touch_activity(id);
        let command = Command {
            command: new.command,
            argv: new.argv,
            env: with_proxy(&self.running(id).await?, new.env),
            cwd: new.cwd,
            timeout_seconds,
        };
        validate_command(&command)?;
        let limit = Duration::from_secs(timeout_seconds.into());
        let (response, body) = self.ask(id, Request::Exec(command), &[], limit).await?;
        let Response::Exec {
            exit_code,
            timed_out,
            truncated,
            stdout_bytes,
        } = response
        else {
            return Err(unexpected());
        };
        let (stdout, stderr) = body.split_at_checked(stdout_bytes).ok_or_else(unexpected)?;
        Ok(CommandResult {
            stdout: String::from_utf8_lossy(stdout).into_owned(),
            stderr: String::from_utf8_lossy(stderr).into_owned(),
            exit_code,
            timed_out,
            truncated,
        })
    }

    /// Reads a file up to [`MAX_STREAM_FILE_BYTES`] by streaming chunks over the agent protocol.
    ///
    /// # Errors
    /// Fails if the file exceeds the limit, cannot be read, or the sandbox isn't running.
    pub async fn read_file_stream(&self, id: &str, path: &str) -> Result<Vec<u8>, Error> {
        let path = absolute(path)?;
        let mut out = Vec::new();
        let mut offset = 0u64;
        loop {
            let max_bytes = u32::try_from(MAX_CHUNK_BYTES).unwrap_or(1024 * 1024);
            let (resp, chunk) = self
                .ask(
                    id,
                    Request::ReadFileChunk {
                        path: path.clone(),
                        offset,
                        max_bytes,
                    },
                    &[],
                    Duration::ZERO,
                )
                .await?;
            let Response::FileChunk { eof, total_bytes } = resp else {
                return Err(unexpected());
            };
            if total_bytes > MAX_STREAM_FILE_BYTES as u64
                || out.len().saturating_add(chunk.len()) > MAX_STREAM_FILE_BYTES
            {
                return Err(invalid(
                    "file_too_large",
                    format!("file exceeds {MAX_STREAM_FILE_BYTES} bytes"),
                ));
            }
            offset = offset.saturating_add(chunk.len() as u64);
            out.extend_from_slice(&chunk);
            if eof || chunk.is_empty() {
                break;
            }
        }
        Ok(out)
    }

    /// Writes a file up to [`MAX_STREAM_FILE_BYTES`] in chunks over the agent protocol.
    ///
    /// # Errors
    /// Fails if the file exceeds the limit, cannot be written, or the sandbox isn't running.
    pub async fn write_file_stream(&self, id: &str, path: &str, body: &[u8]) -> Result<(), Error> {
        let path = absolute(path)?;
        if body.len() > MAX_STREAM_FILE_BYTES {
            return Err(invalid(
                "file_too_large",
                format!("file exceeds {MAX_STREAM_FILE_BYTES} bytes"),
            ));
        }
        if body.is_empty() {
            match self
                .ask(
                    id,
                    Request::WriteFileChunk {
                        path,
                        offset: 0,
                        truncate: true,
                    },
                    &[],
                    Duration::ZERO,
                )
                .await?
            {
                (Response::Written, _) => return Ok(()),
                _ => return Err(unexpected()),
            }
        }
        let mut offset = 0u64;
        for (idx, chunk) in body.chunks(MAX_CHUNK_BYTES).enumerate() {
            match self
                .ask(
                    id,
                    Request::WriteFileChunk {
                        path: path.clone(),
                        offset,
                        truncate: idx == 0,
                    },
                    chunk,
                    Duration::ZERO,
                )
                .await?
            {
                (Response::Written, _) => {
                    offset = offset.saturating_add(chunk.len() as u64);
                }
                _ => return Err(unexpected()),
            }
        }
        Ok(())
    }

    /// Executes a graphical desktop / computer-use action inside the sandbox.
    ///
    /// # Errors
    /// Fails if the sandbox isn't running or the desktop helper fails.
    pub async fn desktop_action(
        &self,
        id: &str,
        action: DesktopAction,
    ) -> Result<(bool, String, Vec<u8>), Error> {
        match self
            .ask(id, Request::Desktop(action), &[], Duration::from_secs(30))
            .await?
        {
            (Response::Desktop { ok, details }, body) => Ok((ok, details, body)),
            _ => Err(unexpected()),
        }
    }

    /// Executes a Blood Browser lifecycle or loopback HTTP API action inside the sandbox.
    ///
    /// When `auto_wake` is `true` (or when the sandbox was auto-paused by idle suspend), a paused
    /// sandbox is transparently resumed before forwarding the browser action.
    ///
    /// # Errors
    /// Fails if the sandbox isn't running, cannot be woken, or the agent RPC fails.
    pub async fn browser_action(
        &self,
        id: &str,
        action: BrowserAction,
        body: &[u8],
        auto_wake: bool,
    ) -> Result<BrowserReply, Error> {
        if auto_wake
            && let Ok(found) = self.get(id).await
            && found.state == State::Paused
        {
            let _ = self.resume(id, None).await?;
        } else {
            self.wake_if_auto_paused(id).await?;
        }
        self.touch_activity(id);
        let limit = match &action {
            BrowserAction::Request { .. } => Duration::from_secs(60),
            BrowserAction::Start { .. } | BrowserAction::Stop | BrowserAction::Status => {
                Duration::from_secs(30)
            }
        };
        match self.ask(id, Request::Browser(action), body, limit).await? {
            (
                Response::Browser {
                    ok,
                    status,
                    content_type,
                    details,
                },
                reply_body,
            ) => Ok(BrowserReply {
                ok,
                status,
                content_type,
                details,
                body: reply_body,
            }),
            _ => Err(unexpected()),
        }
    }

    /// Creates or updates an encrypted org secret and returns its opaque `sbsec_...` placeholder.
    ///
    /// # Errors
    /// Fails if validation, randomness, or database persistence fails.
    pub async fn upsert_secret(
        &self,
        name: String,
        host: String,
        header: String,
        value: String,
    ) -> Result<OrgSecret, Error> {
        validate_name(&name)?;
        if name.is_empty() {
            return Err(invalid("invalid_name", "secret name is required"));
        }
        let placeholder = secret_placeholder().map_err(Error::Internal)?;
        let rule_check = Rules {
            allow_hosts: Vec::new(),
            secrets: vec![Secret {
                host: host.clone(),
                header: header.clone(),
                value: value.clone(),
                placeholder: Some(placeholder.clone()),
            }],
        };
        rule_check.validate()?;
        let secret = OrgSecret {
            name,
            host,
            header,
            placeholder,
            created_at: timestamp(OffsetDateTime::now_utc())?,
        };
        Ok(self.0.store.upsert_org_secret(secret, value).await?)
    }

    /// Lists org secrets without ever returning raw values.
    ///
    /// # Errors
    /// Fails if the database does.
    pub async fn list_secrets(&self) -> Result<Vec<OrgSecret>, Error> {
        Ok(self.0.store.list_org_secrets().await?)
    }

    /// Deletes an org secret by name.
    ///
    /// # Errors
    /// Fails if the secret does not exist or the database fails.
    pub async fn delete_secret(&self, name: &str) -> Result<(), Error> {
        if self.0.store.delete_org_secret(name.to_owned()).await? {
            Ok(())
        } else {
            Err(Error::NotFound(format!("no secret named {name}")))
        }
    }

    /// Registers a signed webhook subscription.
    ///
    /// # Errors
    /// Fails if URL/events are invalid or the database fails.
    pub async fn create_webhook(&self, url: String, events: Vec<String>) -> Result<Webhook, Error> {
        webhooks::validate(&url, &events).map_err(|msg| invalid("invalid_webhook", msg))?;
        let signing_secret = format!("whsec_{}", random_hex()?);
        let webhook = Webhook {
            id: format!("wh_{}", &random_hex()?[..16]),
            url,
            events,
            created_at: timestamp(OffsetDateTime::now_utc())?,
            secret: None,
        };
        Ok(self.0.store.insert_webhook(webhook, signing_secret).await?)
    }

    /// Lists registered webhooks without signing secrets.
    ///
    /// # Errors
    /// Fails if the database does.
    pub async fn list_webhooks(&self) -> Result<Vec<Webhook>, Error> {
        Ok(self.0.store.list_webhooks().await?)
    }

    /// Deletes a webhook by ID.
    ///
    /// # Errors
    /// Fails if not found or the database fails.
    pub async fn delete_webhook(&self, id: &str) -> Result<(), Error> {
        if self.0.store.delete_webhook(id.to_owned()).await? {
            Ok(())
        } else {
            Err(Error::NotFound(format!("no webhook {id}")))
        }
    }

    /// Fires matching signed webhooks asynchronously (best-effort, never fails caller).
    pub(crate) async fn emit_webhook(&self, event: &'static str, data: serde_json::Value) {
        if let Ok(hooks) = self.0.store.stored_webhooks().await
            && !hooks.is_empty()
        {
            webhooks::dispatch(hooks, event, &data);
        }
    }

    /// # Errors
    /// Fails if the file can't be read or the sandbox isn't running.
    pub async fn read_file(&self, id: &str, path: &str) -> Result<Vec<u8>, Error> {
        let path = absolute(path)?;
        match self
            .ask(id, Request::ReadFile { path }, &[], Duration::ZERO)
            .await?
        {
            (Response::File, body) => Ok(body),
            _ => Err(unexpected()),
        }
    }

    /// # Errors
    /// Fails if the file can't be written or the sandbox isn't running.
    pub async fn write_file(&self, id: &str, path: &str, body: &[u8]) -> Result<(), Error> {
        let path = absolute(path)?;
        match self
            .ask(id, Request::WriteFile { path }, body, Duration::ZERO)
            .await?
        {
            (Response::Written, _) => Ok(()),
            _ => Err(unexpected()),
        }
    }

    /// # Errors
    /// Fails if the folder can't be listed or the sandbox isn't running.
    pub async fn list_files(&self, id: &str, path: &str) -> Result<Vec<FileEntry>, Error> {
        let path = absolute(path)?;
        match self
            .ask(id, Request::ListFiles { path }, &[], Duration::ZERO)
            .await?
        {
            (Response::Files { entries }, _) => Ok(entries),
            _ => Err(unexpected()),
        }
    }

    pub(crate) fn store(&self) -> &Store {
        &self.0.store
    }

    /// Connects to the agent of a running sandbox.
    pub(crate) async fn connect(&self, id: &str) -> Result<Box<dyn Stream>, Error> {
        self.running(id).await?;
        Ok(self.0.orchestrator.connect(id).await?)
    }

    pub(crate) async fn ask(
        &self,
        id: &str,
        request: Request,
        body: &[u8],
        limit: Duration,
    ) -> Result<(Response, Vec<u8>), Error> {
        Ok(self.ask_over(id, &request, body, limit).await?.0)
    }

    /// Also returns the connection, which can carry something else afterwards.
    pub(crate) async fn ask_over(
        &self,
        id: &str,
        request: &Request,
        body: &[u8],
        limit: Duration,
    ) -> Result<((Response, Vec<u8>), Box<dyn Stream>), Error> {
        let saves = self.saves_of(id);
        let mut stream = match self.connect(id).await {
            Err(Error::Backend(reason)) => return Err(self.why_lost(id, saves, reason).await),
            other => other?,
        };
        let asking = async {
            write_message(&mut stream, request, body).await?;
            read_message(&mut stream).await
        };
        let result = timeout(limit + AGENT_GRACE, asking).await;
        let is_lost = !matches!(result, Ok(Ok(_)));
        match answer(result) {
            Err(Error::Backend(reason)) if is_lost => Err(self.why_lost(id, saves, reason).await),
            other => Ok((other?, stream)),
        }
    }

    fn saves_of(&self, id: &str) -> u64 {
        self.saves().get(id).copied().unwrap_or_default()
    }

    fn saves(&self) -> MutexGuard<'_, HashMap<String, u64>> {
        self.0.saves.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn begin_save(&self, id: &str) {
        *self.saves().entry(id.to_owned()).or_default() += 1;
    }

    /// A save that failed can have cut the connections too.
    pub(crate) fn end_save(&self, id: &str) {
        self.begin_save(id);
    }

    /// Why a request got no answer. `saves` is from before it was sent.
    async fn why_lost(&self, id: &str, saves: u64, reason: String) -> Error {
        if let Err(error) = self.running(id).await {
            return error;
        }
        let now = self.saves_of(id);
        if now == saves && now.is_multiple_of(2) {
            return Error::Backend(reason);
        }
        Error::Conflict {
            code: "interrupted",
            message: format!(
                "sandbox {id} was being saved, so the answer was lost. What you asked for may still have happened"
            ),
        }
    }

    /// Why something couldn't be done with this sandbox just now.
    pub(crate) async fn why_not(&self, id: &str) -> Error {
        self.get(id)
            .await
            .map_or_else(|error| error, |found| wrong_state(&found))
    }

    /// Axum drops a handler when its client disconnects. Running the work in its own task means a
    /// sandbox can't be left half started or half stopped. The tracker lets shutdown wait for it.
    pub(crate) async fn finish_even_if_disconnected<T: Send + 'static>(
        &self,
        work: impl Future<Output = Result<T, Error>> + Send + 'static,
    ) -> Result<T, Error> {
        self.0
            .work
            .spawn(work)
            .await
            .map_err(|error| Error::Internal(format!("task: {error}")))?
    }
}

pub(crate) fn vm_spec(sandbox: &Sandbox, snapshot: Option<String>) -> VmSpec {
    VmSpec {
        id: sandbox.id.clone(),
        image: sandbox.image.clone(),
        cpus: sandbox.cpus,
        memory_mb: sandbox.memory_mb,
        internet: sandbox.internet,
        snapshot,
        last_use: false,
        rules: rules(sandbox),
    }
}

fn rules(sandbox: &Sandbox) -> Rules {
    Rules {
        allow_hosts: sandbox.allow_hosts.clone(),
        secrets: sandbox.secrets.clone(),
    }
}

/// Tells programs about the proxy, if it's their only way out. The request's own values win.
pub(crate) fn with_proxy(
    sandbox: &Sandbox,
    mut env: BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    if sandbox.internet || sandbox.allow_hosts.is_empty() {
        return env;
    }
    let proxy = format!("http://127.0.0.1:{PROXY_PORT}");
    for (name, value) in [
        ("HTTP_PROXY", proxy.as_str()),
        ("HTTPS_PROXY", &proxy),
        ("http_proxy", &proxy),
        ("https_proxy", &proxy),
        ("NO_PROXY", "localhost,127.0.0.1,::1"),
        ("no_proxy", "localhost,127.0.0.1,::1"),
        // Node.js ignores the others without this.
        ("NODE_USE_ENV_PROXY", "1"),
    ] {
        env.entry(name.to_owned())
            .or_insert_with(|| value.to_owned());
    }
    env
}

pub(crate) fn no_room(answer: Insert, limits: Limits) -> Result<(), Error> {
    match answer {
        Insert::Added => Ok(()),
        Insert::TooMany => Err(Error::LimitReached(limits.max_sandboxes)),
        Insert::NoCpus => Err(Error::NoCapacity("CPU")),
        Insert::NoMemory => Err(Error::NoCapacity("memory")),
    }
}

pub(crate) fn validate_command(command: &Command) -> Result<(), Error> {
    let has_nul = |text: &String| text.contains('\0');
    let bad_env = |(name, value): (&String, &String)| {
        name.is_empty() || name.contains('=') || has_nul(name) || has_nul(value)
    };
    let has_shell = !command.command.trim().is_empty();
    let has_argv = !command.argv.is_empty();
    let bad_argv =
        has_argv && (command.argv[0].trim().is_empty() || command.argv.iter().any(has_nul));
    if has_shell == has_argv
        || has_nul(&command.command)
        || bad_argv
        || command.cwd.as_ref().is_some_and(has_nul)
        || command.env.iter().any(bad_env)
    {
        let message = "command (or argv), cwd or env is empty, ambiguous, or has characters that aren't allowed";
        return Err(invalid("invalid_command", message));
    }
    Ok(())
}

/// Turns what came back from the agent into an answer or an error.
fn answer(
    result: Result<io::Result<(Response, Vec<u8>)>, Elapsed>,
) -> Result<(Response, Vec<u8>), Error> {
    let (response, body) = result
        .map_err(|_| Error::Backend("the sandbox did not answer in time".into()))?
        .map_err(|error| Error::Backend(format!("the sandbox did not answer: {error}")))?;
    match response {
        Response::Error { kind, message } => Err(match kind {
            ErrorKind::NotFound => Error::NotFound(message),
            ErrorKind::Invalid => invalid("invalid_request", message),
            ErrorKind::Other => Error::Backend(message),
        }),
        response => Ok((response, body)),
    }
}

pub(crate) fn validate_name(name: &str) -> Result<(), Error> {
    let allowed = |byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'-');
    if name.len() > MAX_NAME_LEN || !name.bytes().all(allowed) {
        let message = "name must be 1 to 40 lowercase letters, digits or hyphens";
        return Err(invalid("invalid_name", message));
    }
    Ok(())
}

pub(crate) fn validate_size(new: &Sandbox) -> Result<(), Error> {
    if !(1..=MAX_CPUS).contains(&new.cpus) {
        return Err(invalid(
            "invalid_cpus",
            format!("cpus must be from 1 to {MAX_CPUS}"),
        ));
    }
    if !(MIN_MEMORY_MB..=MAX_MEMORY_MB).contains(&new.memory_mb) {
        let message = format!("memory_mb must be from {MIN_MEMORY_MB} to {MAX_MEMORY_MB}");
        return Err(invalid("invalid_memory", message));
    }
    Ok(())
}

pub(crate) fn validate_timeout(minutes: u32) -> Result<(), Error> {
    if (1..=MAX_TIMEOUT_MINUTES).contains(&minutes) {
        Ok(())
    } else {
        let message = format!("timeout_minutes must be from 1 to {MAX_TIMEOUT_MINUTES}");
        Err(invalid("invalid_timeout", message))
    }
}

fn absolute(path: &str) -> Result<String, Error> {
    if path.starts_with('/') && !path.contains('\0') {
        Ok(path.to_owned())
    } else {
        Err(invalid("invalid_path", "path must start with /"))
    }
}

pub(crate) fn invalid(code: &'static str, message: impl Into<String>) -> Error {
    Error::Invalid {
        code,
        message: message.into(),
    }
}

fn still_starting(id: &str) -> Error {
    Error::Conflict {
        code: "still_starting",
        message: format!("sandbox {id} is still starting, try again"),
    }
}

/// Why something that needs a running sandbox can't be done with this one.
pub(crate) fn wrong_state(found: &Sandbox) -> Error {
    let Sandbox { id, state, .. } = found;
    let (code, message) = match state {
        // It was read after the problem, for example because it was resumed in between.
        State::Running => ("busy", format!("sandbox {id} changed just now, try again")),
        State::Paused => ("paused", format!("sandbox {id} is paused")),
        _ => ("not_running", format!("sandbox {id} is {}", state.as_str())),
    };
    Error::Conflict { code, message }
}

/// Something else is happening to this sandbox right now.
fn busy(found: &Sandbox) -> Error {
    let id = &found.id;
    let (code, what) = match found.state {
        State::Starting => return still_starting(id),
        State::Stopping => ("still_stopping", "already being stopped"),
        State::Pausing => ("still_pausing", "being paused, try again"),
        _ => ("busy", "being copied or changed, try again"),
    };
    Error::Conflict {
        code,
        message: format!("sandbox {id} is {what}"),
    }
}

pub(crate) fn unexpected() -> Error {
    Error::Backend("the sandbox sent an unexpected answer".into())
}

pub(crate) fn expiry(now: OffsetDateTime, minutes: u32) -> Result<String, Error> {
    timestamp(now + Duration::from_secs(u64::from(minutes) * 60))
}

/// Whole seconds always have the same length, so these can be compared as text.
pub(crate) fn timestamp(at: OffsetDateTime) -> Result<String, Error> {
    at.replace_nanosecond(0)
        .map_err(|error| error.to_string())
        .and_then(|at| at.format(&Rfc3339).map_err(|error| error.to_string()))
        .map_err(|error| Error::Internal(format!("clock: {error}")))
}

pub(crate) fn random_hex() -> Result<String, Error> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes)
        .map_err(|error| Error::Internal(format!("random bytes: {error}")))?;
    Ok(format!("{:032x}", u128::from_be_bytes(bytes)))
}

/// Parses UTC RFC 3339 timestamps (`YYYY-MM-DDTHH:MM:SS[.frac]Z`) into Unix seconds without
/// needing extra crate features.
fn parse_rfc3339_utc(raw: &str) -> Option<i64> {
    let trimmed = raw.trim();
    let body = trimmed
        .strip_suffix('Z')
        .or_else(|| trimmed.strip_suffix('z'))?;
    let whole = body.split_once('.').map_or(body, |(head, _)| head);
    let bytes = whole.as_bytes();
    if bytes.len() != 19
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || !matches!(bytes[10], b'T' | b't')
        || bytes[13] != b':'
        || bytes[16] != b':'
    {
        return None;
    }
    let year: i32 = whole[0..4].parse().ok()?;
    let month_num: u8 = whole[5..7].parse().ok()?;
    let day: u8 = whole[8..10].parse().ok()?;
    let hour: u8 = whole[11..13].parse().ok()?;
    let minute: u8 = whole[14..16].parse().ok()?;
    let second: u8 = whole[17..19].parse().ok()?;
    let month = Month::try_from(month_num).ok()?;
    let date = Date::from_calendar_date(year, month, day).ok()?;
    let time = Time::from_hms(hour, minute, second).ok()?;
    Some(date.with_time(time).assume_utc().unix_timestamp())
}

fn parse_loadavg(raw: &str) -> Option<(f64, f64, f64)> {
    let mut parts = raw.split_whitespace();
    let one: f64 = parts.next()?.parse().ok()?;
    let five: f64 = parts.next()?.parse().ok()?;
    let fifteen: f64 = parts.next()?.parse().ok()?;
    if one.is_finite() && five.is_finite() && fifteen.is_finite() {
        Some((one, five, fifteen))
    } else {
        None
    }
}

fn parse_proc_meminfo_mb(meminfo: &str, field: &str) -> Option<u32> {
    let line = meminfo
        .lines()
        .find_map(|line| line.strip_prefix(field)?.strip_prefix(':'))?;
    let kilobytes: u64 = line.trim().strip_suffix(" kB")?.parse().ok()?;
    u32::try_from(kilobytes / 1024).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_running_sandbox_is_never_refused_because_it_runs() {
        for (state, wanted, text) in [
            (State::Running, "busy", "changed just now, try again"),
            (State::Paused, "paused", "is paused"),
            (State::Pausing, "not_running", "is pausing"),
            (State::Starting, "not_running", "is starting"),
            (State::Failed, "not_running", "is failed"),
        ] {
            let found = Sandbox {
                id: "abc".into(),
                name: String::new(),
                state,
                reason: String::new(),
                created_at: String::new(),
                expires_at: String::new(),
                image: DEFAULT_IMAGE.into(),
                cpus: 1,
                memory_mb: 512,
                internet: true,
                allow_hosts: Vec::new(),
                secrets: Vec::new(),
                pause_on_timeout: false,
            };
            let error = wrong_state(&found);
            assert_eq!(error.to_string(), format!("sandbox abc {text}"));
            assert!(matches!(error, Error::Conflict { code, .. } if code == wanted));
        }
    }

    #[tokio::test]
    #[allow(clippy::unwrap_used)]
    async fn browser_action_wakes_auto_paused_and_explicit_auto_wake_sandboxes() {
        use crate::fake::FakeOrchestrator;

        let store = Store::in_memory().unwrap();
        let limits = Limits {
            max_sandboxes: 4,
            cpus: 8,
            memory_mb: 4096,
            min_free_memory_mb: 0,
            max_saved: 4,
        };
        let sandboxes = Sandboxes::new(store, FakeOrchestrator::default(), limits);
        let sb = sandboxes
            .create(NewSandbox {
                name: "browser-wake".into(),
                ..NewSandbox::default()
            })
            .await
            .unwrap();

        // Manually pause: browser_action without auto_wake returns Conflict(paused).
        let _ = sandboxes.pause(&sb.id).await.unwrap();
        let err = sandboxes
            .browser_action(&sb.id, BrowserAction::Status, &[], false)
            .await
            .unwrap_err();
        assert!(matches!(err, Error::Conflict { code: "paused", .. }));

        // With auto_wake = true, resumes and succeeds.
        let reply = sandboxes
            .browser_action(&sb.id, BrowserAction::Status, &[], true)
            .await
            .unwrap();
        assert!(reply.ok);
        assert_eq!(reply.status, 200);
        assert_eq!(sandboxes.get(&sb.id).await.unwrap().state, State::Running);

        // Idle auto-pause: wakes transparently even when auto_wake header is false.
        let _ = sandboxes.set_auto_suspend(&sb.id, 5).await.unwrap();
        let _ = sandboxes.pause(&sb.id).await.unwrap();
        sandboxes.mark_auto_paused(&sb.id);

        let reply2 = sandboxes
            .browser_action(
                &sb.id,
                BrowserAction::Request {
                    method: "POST".into(),
                    path: "/v1/markdown".into(),
                    content_type: Some("application/json".into()),
                },
                br#"{"url":"https://example.com"}"#,
                false,
            )
            .await
            .unwrap();
        assert!(reply2.ok);
        assert_eq!(reply2.status, 200);
        assert_eq!(sandboxes.get(&sb.id).await.unwrap().state, State::Running);
    }

    #[test]
    fn parses_rfc3339_and_guest_proc_telemetry() {
        assert_eq!(parse_rfc3339_utc("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(
            parse_rfc3339_utc("2026-12-29T23:06:32Z"),
            parse_rfc3339_utc("2026-12-29T23:06:32.123456Z")
        );
        assert_eq!(parse_rfc3339_utc("not-a-timestamp"), None);

        assert_eq!(
            parse_loadavg("0.15 0.25 0.35 1/128 999\n"),
            Some((0.15, 0.25, 0.35))
        );
        assert_eq!(parse_loadavg("bad"), None);

        let mem =
            "MemTotal:       524288 kB\nMemFree:        131072 kB\nMemAvailable:   393216 kB\n";
        assert_eq!(parse_proc_meminfo_mb(mem, "MemTotal"), Some(512));
        assert_eq!(parse_proc_meminfo_mb(mem, "MemAvailable"), Some(384));
        assert_eq!(parse_proc_meminfo_mb(mem, "Missing"), None);
    }
}
