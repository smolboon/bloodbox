//! Durable `SQLite` store for threads, ordered event journals, encrypted named
//! cloud environments, and scheduled automations.

use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;
use std::str::FromStr;
use std::sync::{Arc, Mutex};

use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use crate::guard::ComputerAccess;
use crate::harness::HarnessKind;
use crate::signing::{CommitSigner, SigningError};

const REDACTED_PLACEHOLDER: &str = "***REDACTED***";

/// Execution environment mode for a thread or automation.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionMode {
    #[default]
    Local,
    Worktree,
    Cloud,
}

impl ExecutionMode {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Worktree => "worktree",
            Self::Cloud => "cloud",
        }
    }
}

impl fmt::Display for ExecutionMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ExecutionMode {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "local" => Ok(Self::Local),
            "worktree" => Ok(Self::Worktree),
            "cloud" => Ok(Self::Cloud),
            other => Err(format!("invalid execution mode: {other}")),
        }
    }
}

/// Reasoning effort tier persisted per thread.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EffortLevel {
    Low,
    #[default]
    Medium,
    High,
    Max,
}

impl EffortLevel {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Max => "max",
        }
    }
}

impl fmt::Display for EffortLevel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for EffortLevel {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "low" => Ok(Self::Low),
            "medium" => Ok(Self::Medium),
            "high" => Ok(Self::High),
            "max" => Ok(Self::Max),
            other => Err(format!("invalid effort level: {other}")),
        }
    }
}

/// Lifecycle state of a persisted thread.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThreadState {
    #[default]
    Idle,
    Running,
    Paused,
    Teleported,
    Closed,
}

impl ThreadState {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Running => "running",
            Self::Paused => "paused",
            Self::Teleported => "teleported",
            Self::Closed => "closed",
        }
    }
}

impl fmt::Display for ThreadState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ThreadState {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "idle" => Ok(Self::Idle),
            "running" => Ok(Self::Running),
            "paused" => Ok(Self::Paused),
            "teleported" => Ok(Self::Teleported),
            "closed" => Ok(Self::Closed),
            other => Err(format!("invalid thread state: {other}")),
        }
    }
}

/// Durable thread record stored in `SQLite`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ThreadRecord {
    pub id: String,
    pub title: String,
    pub harness: HarnessKind,
    pub mode: ExecutionMode,
    pub model: String,
    pub effort: EffortLevel,
    pub workspace_path: String,
    pub repo_root: Option<String>,
    pub git_branch: Option<String>,
    pub sandbox_id: Option<String>,
    pub environment_name: Option<String>,
    pub computer_access: ComputerAccess,
    pub parent_thread_id: Option<String>,
    pub is_side_chat: bool,
    #[serde(default)]
    pub archived: bool,
    pub state: ThreadState,
    pub native_session_id: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

/// Full-text search match across thread metadata and durable event journals.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ThreadSearchHit {
    pub thread: ThreadRecord,
    pub matched_fields: Vec<String>,
    pub matching_events_count: usize,
    pub snippet: Option<String>,
}

/// Parameters for inserting a new thread record.
#[derive(Debug, Clone)]
pub struct NewThreadInput {
    pub id: String,
    pub title: String,
    pub harness: HarnessKind,
    pub mode: ExecutionMode,
    pub model: String,
    pub effort: EffortLevel,
    pub workspace_path: String,
    pub repo_root: Option<String>,
    pub git_branch: Option<String>,
    pub sandbox_id: Option<String>,
    pub environment_name: Option<String>,
    pub computer_access: ComputerAccess,
    pub parent_thread_id: Option<String>,
    pub is_side_chat: bool,
    pub state: ThreadState,
    pub native_session_id: Option<String>,
}

/// Ordered durable event belonging to a thread.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct EventRecord {
    pub seq: i64,
    pub thread_id: String,
    pub kind: String,
    pub payload_json: String,
    pub created_at: String,
}

/// Redacted public view of a Named Cloud Environment (`Work`, `Client`, `Personal`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct EnvironmentRecord {
    pub name: String,
    pub description: String,
    pub default_computer_access: ComputerAccess,
    pub default_mode: ExecutionMode,
    pub env_vars: BTreeMap<String, String>,
    pub created_at: String,
    pub updated_at: String,
}

/// Decrypted Named Cloud Environment along with its redacted public view.
pub type ResolvedEnvironment = (EnvironmentRecord, BTreeMap<String, String>);

/// Input for creating or updating a Named Cloud Environment.
#[derive(Debug, Clone, Deserialize)]
pub struct UpsertEnvironmentInput {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub default_computer_access: ComputerAccess,
    #[serde(default)]
    pub default_mode: ExecutionMode,
    #[serde(default)]
    pub env_vars: BTreeMap<String, String>,
}

/// Persisted scheduled automation rule.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AutomationRecord {
    pub id: String,
    pub name: String,
    pub harness: HarnessKind,
    pub mode: ExecutionMode,
    pub model: String,
    pub effort: EffortLevel,
    pub prompt: String,
    pub workspace_path: String,
    pub environment_name: Option<String>,
    pub computer_access: ComputerAccess,
    pub interval_seconds: u64,
    pub enabled: bool,
    pub last_run_at: Option<String>,
    pub run_count: u64,
    pub created_at: String,
    pub updated_at: String,
}

/// Input for registering a new automation.
#[derive(Debug, Clone)]
pub struct NewAutomationInput {
    pub name: String,
    pub harness: HarnessKind,
    pub mode: ExecutionMode,
    pub model: String,
    pub effort: EffortLevel,
    pub prompt: String,
    pub workspace_path: String,
    pub environment_name: Option<String>,
    pub computer_access: ComputerAccess,
    pub interval_seconds: u64,
    pub enabled: bool,
}

/// Trigger source for a persisted automation execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutomationTrigger {
    Manual,
    Scheduled,
}

impl AutomationTrigger {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::Scheduled => "scheduled",
        }
    }
}

impl fmt::Display for AutomationTrigger {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for AutomationTrigger {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "manual" => Ok(Self::Manual),
            "scheduled" => Ok(Self::Scheduled),
            other => Err(format!("invalid automation trigger: {other}")),
        }
    }
}

/// Final outcome status for a persisted automation run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutomationRunStatus {
    Ok,
    Failed,
}

impl AutomationRunStatus {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Failed => "failed",
        }
    }
}

impl fmt::Display for AutomationRunStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for AutomationRunStatus {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "ok" => Ok(Self::Ok),
            "failed" => Ok(Self::Failed),
            other => Err(format!("invalid automation run status: {other}")),
        }
    }
}

/// Persisted execution history record for a scheduled or manual automation run.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AutomationRunRecord {
    pub id: String,
    pub automation_id: String,
    pub thread_id: Option<String>,
    pub trigger: AutomationTrigger,
    pub status: AutomationRunStatus,
    pub error: Option<String>,
    pub started_at: String,
    pub finished_at: String,
}

/// Input parameters for inserting a persisted [`AutomationRunRecord`].
#[derive(Debug, Clone)]
pub struct NewAutomationRunInput<'a> {
    pub automation_id: &'a str,
    pub thread_id: Option<&'a str>,
    pub trigger: AutomationTrigger,
    pub status: AutomationRunStatus,
    pub error: Option<&'a str>,
    pub started_at: &'a str,
    pub finished_at: &'a str,
}

/// Resolution status for a persisted Command Guard approval request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalStatus {
    Pending,
    Approved,
    Denied,
}

impl ApprovalStatus {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Approved => "approved",
            Self::Denied => "denied",
        }
    }
}

impl fmt::Display for ApprovalStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ApprovalStatus {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "pending" => Ok(Self::Pending),
            "approved" => Ok(Self::Approved),
            "denied" => Ok(Self::Denied),
            other => Err(format!("invalid approval status: {other}")),
        }
    }
}

/// Persisted Command Guard approval request belonging to a thread.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ApprovalRecord {
    pub id: String,
    pub thread_id: String,
    pub command: String,
    pub reason: String,
    pub rule: Option<String>,
    pub status: ApprovalStatus,
    pub output: Option<String>,
    pub exit_code: Option<i32>,
    pub created_at: String,
    pub resolved_at: Option<String>,
}

/// Redacted metadata for an encrypted BYOS provider credential (never includes plaintext secrets).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ByosCredentialRecord {
    pub provider: HarnessKind,
    pub label: String,
    pub auth_paths: Vec<String>,
    pub updated_at: String,
}

/// Storage kind of a persisted thread checkpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckpointKind {
    GitRef,
    WorkspaceBundle,
    VmSnapshot,
}

impl CheckpointKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::GitRef => "git_ref",
            Self::WorkspaceBundle => "workspace_bundle",
            Self::VmSnapshot => "vm_snapshot",
        }
    }
}

impl fmt::Display for CheckpointKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for CheckpointKind {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "git_ref" => Ok(Self::GitRef),
            "workspace_bundle" => Ok(Self::WorkspaceBundle),
            "vm_snapshot" => Ok(Self::VmSnapshot),
            other => Err(format!("invalid checkpoint kind: {other}")),
        }
    }
}

/// Persisted point-in-time checkpoint for a thread workspace or cloud microVM.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CheckpointRecord {
    pub id: String,
    pub thread_id: String,
    pub label: String,
    pub kind: CheckpointKind,
    pub ref_value: String,
    pub files_count: usize,
    pub created_at: String,
}

/// Input parameters for inserting a persisted [`CheckpointRecord`].
#[derive(Debug, Clone)]
pub struct NewCheckpointInput<'a> {
    pub thread_id: &'a str,
    pub label: &'a str,
    pub kind: CheckpointKind,
    pub ref_value: &'a str,
    pub files_count: usize,
}

/// Aggregated durable store metrics exposed via Prometheus `GET /metrics`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunnerMetricsSnapshot {
    pub threads_local: u64,
    pub threads_worktree: u64,
    pub threads_cloud: u64,
    pub archived_threads_total: u64,
    pub checkpoints_total: u64,
    pub approvals_pending: u64,
    pub automations_total: u64,
    pub automation_runs_total: u64,
}

/// Store error variants.
#[derive(Debug)]
pub enum StoreError {
    Database(rusqlite::Error),
    NotFound(String),
    Conflict(String),
    Encryption(SigningError),
    Serialization(serde_json::Error),
    LockPoisoned,
    InvalidData(String),
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Database(err) => write!(f, "database error: {err}"),
            Self::NotFound(what) => write!(f, "not found: {what}"),
            Self::Conflict(msg) => write!(f, "conflict: {msg}"),
            Self::Encryption(err) => write!(f, "environment encryption error: {err}"),
            Self::Serialization(err) => write!(f, "JSON serialization error: {err}"),
            Self::LockPoisoned => write!(f, "store lock poisoned"),
            Self::InvalidData(msg) => write!(f, "invalid stored data: {msg}"),
        }
    }
}

impl std::error::Error for StoreError {}

impl From<rusqlite::Error> for StoreError {
    fn from(value: rusqlite::Error) -> Self {
        Self::Database(value)
    }
}

impl From<SigningError> for StoreError {
    fn from(value: SigningError) -> Self {
        Self::Encryption(value)
    }
}

impl From<serde_json::Error> for StoreError {
    fn from(value: serde_json::Error) -> Self {
        Self::Serialization(value)
    }
}

/// Thread-safe handle to the durable `SQLite` database.
#[derive(Clone)]
pub struct Store {
    conn: Arc<Mutex<Connection>>,
    signer: CommitSigner,
}

impl fmt::Debug for Store {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Store").finish_non_exhaustive()
    }
}

impl Store {
    /// Opens or creates the `SQLite` database at `path` and runs schema migrations.
    ///
    /// # Errors
    /// Returns [`StoreError`] if opening or migrating the database fails.
    pub fn open(path: &Path, signer: CommitSigner) -> Result<Self, StoreError> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)
                .map_err(|e| StoreError::InvalidData(format!("cannot create db dir: {e}")))?;
        }
        let conn = Connection::open(path)?;
        configure_and_migrate(&conn)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            signer,
        })
    }

    /// Opens an ephemeral in-memory `SQLite` database (ideal for unit tests).
    ///
    /// # Errors
    /// Returns [`StoreError`] if initializing schema fails.
    pub fn open_in_memory(signer: CommitSigner) -> Result<Self, StoreError> {
        let conn = Connection::open_in_memory()?;
        configure_and_migrate(&conn)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            signer,
        })
    }

    fn with_conn<T>(&self, f: impl FnOnce(&Connection) -> Result<T, StoreError>) -> Result<T, StoreError> {
        let guard = self.conn.lock().map_err(|_| StoreError::LockPoisoned)?;
        f(&guard)
    }

    /// Inserts a new thread and returns the stored [`ThreadRecord`].
    ///
    /// # Errors
    /// Returns [`StoreError`] if the insert fails.
    pub fn create_thread(&self, input: &NewThreadInput) -> Result<ThreadRecord, StoreError> {
        let now = now_rfc3339();
        self.with_conn(|conn| {
            conn.execute(
                "INSERT INTO threads (
                    id, title, harness, mode, model, effort,
                    workspace_path, repo_root, git_branch, sandbox_id,
                    environment_name, computer_access, parent_thread_id,
                    is_side_chat, state, native_session_id, created_at, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)",
                params![
                    input.id,
                    input.title,
                    input.harness.as_str(),
                    input.mode.as_str(),
                    input.model,
                    input.effort.as_str(),
                    input.workspace_path,
                    input.repo_root,
                    input.git_branch,
                    input.sandbox_id,
                    input.environment_name,
                    input.computer_access.as_str(),
                    input.parent_thread_id,
                    i32::from(input.is_side_chat),
                    input.state.as_str(),
                    input.native_session_id,
                    now,
                    now,
                ],
            )?;
            get_thread_inner(conn, &input.id)?
                .ok_or_else(|| StoreError::NotFound(format!("thread {}", input.id)))
        })
    }

    /// Fetches a single thread by ID.
    ///
    /// # Errors
    /// Returns [`StoreError::NotFound`] if no thread exists with `id`.
    pub fn get_thread(&self, id: &str) -> Result<ThreadRecord, StoreError> {
        self.with_conn(|conn| {
            get_thread_inner(conn, id)?.ok_or_else(|| StoreError::NotFound(format!("thread {id}")))
        })
    }

    /// Lists threads ordered newest-first, optionally including hidden side chats.
    /// Archived threads are excluded by default; use [`Self::list_threads_filtered`] to include them.
    ///
    /// # Errors
    /// Returns [`StoreError`] on database query failure.
    pub fn list_threads(&self, include_side_chats: bool) -> Result<Vec<ThreadRecord>, StoreError> {
        self.list_threads_filtered(include_side_chats, false)
    }

    /// Lists threads ordered newest-first with optional inclusion of side chats and archived threads.
    ///
    /// # Errors
    /// Returns [`StoreError`] on database query failure.
    pub fn list_threads_filtered(
        &self,
        include_side_chats: bool,
        include_archived: bool,
    ) -> Result<Vec<ThreadRecord>, StoreError> {
        self.with_conn(|conn| {
            let sql = match (include_side_chats, include_archived) {
                (true, true) => "SELECT * FROM threads ORDER BY created_at DESC, rowid DESC",
                (true, false) => {
                    "SELECT * FROM threads WHERE archived = 0 ORDER BY created_at DESC, rowid DESC"
                }
                (false, true) => {
                    "SELECT * FROM threads WHERE is_side_chat = 0 ORDER BY created_at DESC, rowid DESC"
                }
                (false, false) => {
                    "SELECT * FROM threads WHERE is_side_chat = 0 AND archived = 0 ORDER BY created_at DESC, rowid DESC"
                }
            };
            let mut stmt = conn.prepare(sql)?;
            let rows = stmt.query_map([], thread_from_row)?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
    }

    /// Updates any combination of a thread's title, model, effort, computer access, and archive flag.
    ///
    /// # Errors
    /// Returns [`StoreError::NotFound`] if the thread does not exist, or [`StoreError::InvalidData`]
    /// if an explicit `title` or `model` is blank.
    pub fn update_thread(
        &self,
        id: &str,
        title: Option<&str>,
        model: Option<&str>,
        effort: Option<EffortLevel>,
        computer_access: Option<ComputerAccess>,
        archived: Option<bool>,
    ) -> Result<ThreadRecord, StoreError> {
        let cleaned_title = match title {
            Some(raw) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    return Err(StoreError::InvalidData(
                        "thread title must not be empty".to_owned(),
                    ));
                }
                Some(trimmed.to_owned())
            }
            None => None,
        };
        let cleaned_model = match model {
            Some(raw) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    return Err(StoreError::InvalidData(
                        "thread model must not be empty".to_owned(),
                    ));
                }
                Some(trimmed.to_owned())
            }
            None => None,
        };

        let now = now_rfc3339();
        self.with_conn(|conn| {
            let current = get_thread_inner(conn, id)?
                .ok_or_else(|| StoreError::NotFound(format!("thread {id}")))?;
            let next_title = cleaned_title.as_deref().unwrap_or(&current.title);
            let next_model = cleaned_model.as_deref().unwrap_or(&current.model);
            let next_effort = effort.unwrap_or(current.effort);
            let next_access = computer_access.unwrap_or(current.computer_access);
            let next_archived = archived.unwrap_or(current.archived);

            conn.execute(
                "UPDATE threads
                 SET title = ?1, model = ?2, effort = ?3, computer_access = ?4, archived = ?5, updated_at = ?6
                 WHERE id = ?7",
                params![
                    next_title,
                    next_model,
                    next_effort.as_str(),
                    next_access.as_str(),
                    i32::from(next_archived),
                    now,
                    id,
                ],
            )?;
            get_thread_inner(conn, id)?.ok_or_else(|| StoreError::NotFound(format!("thread {id}")))
        })
    }

    /// Searches across `threads.title`, `threads.git_branch`, `threads.harness`, and
    /// `events.payload_json`, returning matching threads with event counts and snippets.
    ///
    /// # Errors
    /// Returns [`StoreError`] on database query failure.
    pub fn search_threads(
        &self,
        query: &str,
        include_archived: bool,
        limit: usize,
    ) -> Result<Vec<ThreadSearchHit>, StoreError> {
        let trimmed = query.trim();
        if trimmed.is_empty() || limit == 0 {
            return Ok(Vec::new());
        }

        let needle_lower = trimmed.to_ascii_lowercase();
        let like_pattern = escape_like_pattern(&needle_lower);
        let limit_i64 = i64::try_from(limit).unwrap_or(i64::MAX);

        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT t.*
                 FROM threads t
                 WHERE (?2 = 1 OR t.archived = 0)
                   AND (
                       LOWER(t.title) LIKE ?1 ESCAPE '\\'
                       OR LOWER(COALESCE(t.git_branch, '')) LIKE ?1 ESCAPE '\\'
                       OR LOWER(t.harness) LIKE ?1 ESCAPE '\\'
                       OR EXISTS (
                           SELECT 1 FROM events e
                           WHERE e.thread_id = t.id
                             AND LOWER(e.payload_json) LIKE ?1 ESCAPE '\\'
                       )
                   )
                 ORDER BY
                   CASE
                     WHEN LOWER(t.title) LIKE ?1 ESCAPE '\\' THEN 0
                     WHEN LOWER(COALESCE(t.git_branch, '')) LIKE ?1 ESCAPE '\\'
                       OR LOWER(t.harness) LIKE ?1 ESCAPE '\\' THEN 1
                     ELSE 2
                   END ASC,
                   t.updated_at DESC,
                   t.rowid DESC
                 LIMIT ?3",
            )?;
            let rows = stmt.query_map(
                params![like_pattern, i32::from(include_archived), limit_i64],
                thread_from_row,
            )?;

            let mut hits = Vec::new();
            for row in rows {
                let thread = row?;
                let hit = build_search_hit(conn, thread, &needle_lower, &like_pattern)?;
                hits.push(hit);
            }
            Ok(hits)
        })
    }

    /// Updates a thread's lifecycle state and optionally its native session ID or model/effort.
    ///
    /// # Errors
    /// Returns [`StoreError`] if the thread does not exist or the update fails.
    pub fn update_thread_state(
        &self,
        id: &str,
        state: ThreadState,
        native_session_id: Option<&str>,
    ) -> Result<ThreadRecord, StoreError> {
        let now = now_rfc3339();
        self.with_conn(|conn| {
            let changed = if let Some(sid) = native_session_id {
                conn.execute(
                    "UPDATE threads SET state = ?1, native_session_id = ?2, updated_at = ?3 WHERE id = ?4",
                    params![state.as_str(), sid, now, id],
                )?
            } else {
                conn.execute(
                    "UPDATE threads SET state = ?1, updated_at = ?2 WHERE id = ?3",
                    params![state.as_str(), now, id],
                )?
            };
            if changed == 0 {
                return Err(StoreError::NotFound(format!("thread {id}")));
            }
            get_thread_inner(conn, id)?.ok_or_else(|| StoreError::NotFound(format!("thread {id}")))
        })
    }

    /// Updates a thread's model and/or effort tier.
    ///
    /// # Errors
    /// Returns [`StoreError`] if the thread does not exist or the update fails.
    pub fn update_thread_model_effort(
        &self,
        id: &str,
        model: Option<&str>,
        effort: Option<EffortLevel>,
    ) -> Result<ThreadRecord, StoreError> {
        let now = now_rfc3339();
        self.with_conn(|conn| {
            let current = get_thread_inner(conn, id)?
                .ok_or_else(|| StoreError::NotFound(format!("thread {id}")))?;
            let next_model = model.unwrap_or(&current.model);
            let next_effort = effort.unwrap_or(current.effort);
            conn.execute(
                "UPDATE threads SET model = ?1, effort = ?2, updated_at = ?3 WHERE id = ?4",
                params![next_model, next_effort.as_str(), now, id],
            )?;
            get_thread_inner(conn, id)?.ok_or_else(|| StoreError::NotFound(format!("thread {id}")))
        })
    }

    /// Deletes a thread and cascades removal of its event journal.
    ///
    /// # Errors
    /// Returns [`StoreError::NotFound`] if the thread does not exist.
    pub fn delete_thread(&self, id: &str) -> Result<ThreadRecord, StoreError> {
        self.with_conn(|conn| {
            let existing = get_thread_inner(conn, id)?
                .ok_or_else(|| StoreError::NotFound(format!("thread {id}")))?;
            conn.execute("DELETE FROM threads WHERE id = ?1", params![id])?;
            Ok(existing)
        })
    }

    /// Appends a durable event to a thread's ordered journal.
    ///
    /// # Errors
    /// Returns [`StoreError`] if serialization or the insert fails.
    pub fn append_event(
        &self,
        thread_id: &str,
        kind: &str,
        payload: &Value,
    ) -> Result<EventRecord, StoreError> {
        let payload_json = serde_json::to_string(payload)?;
        let created_at = now_rfc3339();
        self.append_raw_event(thread_id, kind, &payload_json, &created_at)
    }

    /// Appends a pre-serialized event (used when replaying Teleport or Side Chat journals).
    ///
    /// # Errors
    /// Returns [`StoreError`] if the database insert fails.
    pub fn append_raw_event(
        &self,
        thread_id: &str,
        kind: &str,
        payload_json: &str,
        created_at: &str,
    ) -> Result<EventRecord, StoreError> {
        self.with_conn(|conn| {
            conn.execute(
                "INSERT INTO events (thread_id, kind, payload_json, created_at)
                 VALUES (?1, ?2, ?3, ?4)",
                params![thread_id, kind, payload_json, created_at],
            )?;
            let seq = conn.last_insert_rowid();
            conn.execute(
                "UPDATE threads SET updated_at = ?1 WHERE id = ?2",
                params![now_rfc3339(), thread_id],
            )?;
            Ok(EventRecord {
                seq,
                thread_id: thread_id.to_owned(),
                kind: kind.to_owned(),
                payload_json: payload_json.to_owned(),
                created_at: created_at.to_owned(),
            })
        })
    }

    /// Lists ordered journal events for `thread_id`, optionally after `after_seq` and up to `up_to_seq`.
    ///
    /// # Errors
    /// Returns [`StoreError`] if the query fails.
    pub fn list_events(
        &self,
        thread_id: &str,
        after_seq: Option<i64>,
        up_to_seq: Option<i64>,
    ) -> Result<Vec<EventRecord>, StoreError> {
        self.with_conn(|conn| {
            let min_seq = after_seq.unwrap_or(0);
            let max_seq = up_to_seq.unwrap_or(i64::MAX);
            let mut stmt = conn.prepare(
                "SELECT seq, thread_id, kind, payload_json, created_at
                 FROM events
                 WHERE thread_id = ?1 AND seq > ?2 AND seq <= ?3
                 ORDER BY seq ASC",
            )?;
            let rows = stmt.query_map(params![thread_id, min_seq, max_seq], |row| {
                Ok(EventRecord {
                    seq: row.get("seq")?,
                    thread_id: row.get("thread_id")?,
                    kind: row.get("kind")?,
                    payload_json: row.get("payload_json")?,
                    created_at: row.get("created_at")?,
                })
            })?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
    }

    /// Creates or updates a Named Cloud Environment, encrypting env vars at rest.
    ///
    /// # Errors
    /// Returns [`StoreError`] if encryption or `SQLite` upsert fails.
    pub fn upsert_environment(
        &self,
        input: &UpsertEnvironmentInput,
    ) -> Result<EnvironmentRecord, StoreError> {
        let name = input.name.trim();
        if name.is_empty() {
            return Err(StoreError::InvalidData(
                "environment name must not be empty".to_owned(),
            ));
        }

        let json_bytes = serde_json::to_vec(&input.env_vars)?;
        let encrypted = self.signer.encrypt_secret_blob(&json_bytes)?;
        let now = now_rfc3339();

        self.with_conn(|conn| {
            conn.execute(
                "INSERT INTO environments (
                    name, description, default_computer_access, default_mode,
                    env_vars_encrypted, created_at, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT(name) DO UPDATE SET
                    description = excluded.description,
                    default_computer_access = excluded.default_computer_access,
                    default_mode = excluded.default_mode,
                    env_vars_encrypted = excluded.env_vars_encrypted,
                    updated_at = excluded.updated_at",
                params![
                    name,
                    input.description,
                    input.default_computer_access.as_str(),
                    input.default_mode.as_str(),
                    encrypted,
                    now,
                    now,
                ],
            )?;
            get_environment_inner(conn, &self.signer, name)?
                .map(|(rec, _)| rec)
                .ok_or_else(|| StoreError::NotFound(format!("environment {name}")))
        })
    }

    /// Lists all Named Cloud Environments with redacted env variable values.
    ///
    /// # Errors
    /// Returns [`StoreError`] if reading or decrypting environment metadata fails.
    pub fn list_environments(&self) -> Result<Vec<EnvironmentRecord>, StoreError> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare("SELECT * FROM environments ORDER BY name ASC")?;
            let rows = stmt.query_map([], |row| {
                let name: String = row.get("name")?;
                let description: String = row.get("description")?;
                let access_raw: String = row.get("default_computer_access")?;
                let mode_raw: String = row.get("default_mode")?;
                let encrypted: String = row.get("env_vars_encrypted")?;
                let created_at: String = row.get("created_at")?;
                let updated_at: String = row.get("updated_at")?;
                Ok((
                    name,
                    description,
                    access_raw,
                    mode_raw,
                    encrypted,
                    created_at,
                    updated_at,
                ))
            })?;

            let mut out = Vec::new();
            for row in rows {
                let (name, description, access_raw, mode_raw, encrypted, created_at, updated_at) =
                    row?;
                let (rec, _) = decode_environment_row(
                    &self.signer,
                    name,
                    description,
                    &access_raw,
                    &mode_raw,
                    &encrypted,
                    created_at,
                    updated_at,
                )?;
                out.push(rec);
            }
            Ok(out)
        })
    }

    /// Resolves a Named Cloud Environment's decrypted env vars and defaults for harness execution.
    ///
    /// # Errors
    /// Returns [`StoreError`] if the database lookup or decryption fails.
    pub fn resolve_environment(
        &self,
        name: &str,
    ) -> Result<Option<ResolvedEnvironment>, StoreError> {
        self.with_conn(|conn| get_environment_inner(conn, &self.signer, name))
    }

    /// Persists a new scheduled automation.
    ///
    /// # Errors
    /// Returns [`StoreError`] if inserting the automation fails.
    pub fn create_automation(
        &self,
        input: &NewAutomationInput,
    ) -> Result<AutomationRecord, StoreError> {
        let id = generate_id("auto");
        let now = now_rfc3339();
        let interval = i64::try_from(input.interval_seconds.max(1)).unwrap_or(i64::MAX);

        self.with_conn(|conn| {
            conn.execute(
                "INSERT INTO automations (
                    id, name, harness, mode, model, effort, prompt,
                    workspace_path, environment_name, computer_access,
                    interval_seconds, enabled, last_run_at, run_count,
                    created_at, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, NULL, 0, ?13, ?14)",
                params![
                    id,
                    input.name,
                    input.harness.as_str(),
                    input.mode.as_str(),
                    input.model,
                    input.effort.as_str(),
                    input.prompt,
                    input.workspace_path,
                    input.environment_name,
                    input.computer_access.as_str(),
                    interval,
                    i32::from(input.enabled),
                    now,
                    now,
                ],
            )?;
            get_automation_inner(conn, &id)?
                .ok_or_else(|| StoreError::NotFound(format!("automation {id}")))
        })
    }

    /// Fetches a single automation by ID.
    ///
    /// # Errors
    /// Returns [`StoreError::NotFound`] if the automation does not exist.
    pub fn get_automation(&self, id: &str) -> Result<AutomationRecord, StoreError> {
        self.with_conn(|conn| {
            get_automation_inner(conn, id)?
                .ok_or_else(|| StoreError::NotFound(format!("automation {id}")))
        })
    }

    /// Lists all scheduled automations.
    ///
    /// # Errors
    /// Returns [`StoreError`] on query failure.
    pub fn list_automations(&self) -> Result<Vec<AutomationRecord>, StoreError> {
        self.with_conn(|conn| {
            let mut stmt = conn
                .prepare("SELECT * FROM automations ORDER BY created_at DESC, rowid DESC")?;
            let rows = stmt.query_map([], automation_from_row)?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
    }

    /// Deletes an automation by ID.
    ///
    /// # Errors
    /// Returns [`StoreError::NotFound`] if no automation matches `id`.
    pub fn delete_automation(&self, id: &str) -> Result<(), StoreError> {
        self.with_conn(|conn| {
            let deleted = conn.execute("DELETE FROM automations WHERE id = ?1", params![id])?;
            if deleted == 0 {
                return Err(StoreError::NotFound(format!("automation {id}")));
            }
            Ok(())
        })
    }

    /// Records a completed automation run, incrementing `run_count` and updating `last_run_at`.
    ///
    /// # Errors
    /// Returns [`StoreError`] if the automation does not exist or the update fails.
    pub fn record_automation_run(&self, id: &str) -> Result<AutomationRecord, StoreError> {
        let now = now_rfc3339();
        self.with_conn(|conn| {
            let changed = conn.execute(
                "UPDATE automations
                 SET last_run_at = ?1, run_count = run_count + 1, updated_at = ?1
                 WHERE id = ?2",
                params![now, id],
            )?;
            if changed == 0 {
                return Err(StoreError::NotFound(format!("automation {id}")));
            }
            get_automation_inner(conn, id)?
                .ok_or_else(|| StoreError::NotFound(format!("automation {id}")))
        })
    }

    /// Inserts a persisted execution record into `automation_runs`.
    ///
    /// # Errors
    /// Returns [`StoreError`] if the database insert fails.
    pub fn insert_automation_run(
        &self,
        input: &NewAutomationRunInput<'_>,
    ) -> Result<AutomationRunRecord, StoreError> {
        let id = generate_id("run");
        self.with_conn(|conn| {
            conn.execute(
                "INSERT INTO automation_runs (
                    id, automation_id, thread_id, trigger, status, error, started_at, finished_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    id,
                    input.automation_id,
                    input.thread_id,
                    input.trigger.as_str(),
                    input.status.as_str(),
                    input.error,
                    input.started_at,
                    input.finished_at,
                ],
            )?;
            let mut stmt = conn.prepare("SELECT * FROM automation_runs WHERE id = ?1")?;
            let rec = stmt.query_row(params![id], automation_run_from_row)?;
            Ok(rec)
        })
    }

    /// Lists newest-first persisted runs for `automation_id`, capped at `limit`.
    ///
    /// # Errors
    /// Returns [`StoreError::NotFound`] if the automation does not exist, or [`StoreError`] on query failure.
    pub fn list_automation_runs(
        &self,
        automation_id: &str,
        limit: usize,
    ) -> Result<Vec<AutomationRunRecord>, StoreError> {
        let limit_i64 = i64::try_from(limit.max(1)).unwrap_or(i64::MAX);
        self.with_conn(|conn| {
            let _ = get_automation_inner(conn, automation_id)?
                .ok_or_else(|| StoreError::NotFound(format!("automation {automation_id}")))?;
            let mut stmt = conn.prepare(
                "SELECT * FROM automation_runs
                 WHERE automation_id = ?1
                 ORDER BY started_at DESC, rowid DESC
                 LIMIT ?2",
            )?;
            let rows = stmt.query_map(params![automation_id, limit_i64], automation_run_from_row)?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
    }

    /// Creates a persisted `pending` Command Guard approval record for `thread_id`.
    ///
    /// # Errors
    /// Returns [`StoreError`] if inserting the approval fails.
    pub fn create_pending_approval(
        &self,
        thread_id: &str,
        command: &str,
        reason: &str,
        rule: Option<&str>,
    ) -> Result<ApprovalRecord, StoreError> {
        let id = generate_id("apr");
        let now = now_rfc3339();
        self.with_conn(|conn| {
            conn.execute(
                "INSERT INTO pending_approvals (
                    id, thread_id, command, reason, rule, status,
                    output, exit_code, created_at, resolved_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL, NULL, ?7, NULL)",
                params![
                    id,
                    thread_id,
                    command,
                    reason,
                    rule,
                    ApprovalStatus::Pending.as_str(),
                    now,
                ],
            )?;
            get_approval_inner(conn, &id)?
                .ok_or_else(|| StoreError::NotFound(format!("approval {id}")))
        })
    }

    /// Fetches a single approval record by ID.
    ///
    /// # Errors
    /// Returns [`StoreError::NotFound`] if no approval exists with `id`.
    pub fn get_approval(&self, id: &str) -> Result<ApprovalRecord, StoreError> {
        self.with_conn(|conn| {
            get_approval_inner(conn, id)?
                .ok_or_else(|| StoreError::NotFound(format!("approval {id}")))
        })
    }

    /// Lists all Command Guard approvals for `thread_id`, ordered newest first.
    ///
    /// # Errors
    /// Returns [`StoreError`] on database query failure.
    pub fn list_approvals(&self, thread_id: &str) -> Result<Vec<ApprovalRecord>, StoreError> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT * FROM pending_approvals
                 WHERE thread_id = ?1
                 ORDER BY created_at DESC, rowid DESC",
            )?;
            let rows = stmt.query_map(params![thread_id], approval_from_row)?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
    }

    /// Atomically transitions a `pending` approval for `thread_id` to `Approved` or `Denied`.
    ///
    /// # Errors
    /// Returns [`StoreError::NotFound`] if the approval does not exist under `thread_id`,
    /// or [`StoreError::Conflict`] if the approval has already been resolved.
    pub fn transition_pending_approval(
        &self,
        thread_id: &str,
        approval_id: &str,
        target_status: ApprovalStatus,
    ) -> Result<ApprovalRecord, StoreError> {
        if target_status == ApprovalStatus::Pending {
            return Err(StoreError::InvalidData(
                "cannot resolve approval back to pending".to_owned(),
            ));
        }
        let now = now_rfc3339();
        self.with_conn(|conn| {
            let existing = get_approval_inner(conn, approval_id)?
                .filter(|rec| rec.thread_id == thread_id)
                .ok_or_else(|| StoreError::NotFound(format!("approval {approval_id}")))?;
            if existing.status != ApprovalStatus::Pending {
                return Err(StoreError::Conflict(format!(
                    "approval {approval_id} is already `{}`",
                    existing.status
                )));
            }
            let changed = conn.execute(
                "UPDATE pending_approvals
                 SET status = ?1, resolved_at = ?2
                 WHERE id = ?3 AND thread_id = ?4 AND status = 'pending'",
                params![target_status.as_str(), now, approval_id, thread_id],
            )?;
            if changed == 0 {
                return Err(StoreError::Conflict(format!(
                    "approval {approval_id} was already resolved"
                )));
            }
            get_approval_inner(conn, approval_id)?
                .ok_or_else(|| StoreError::NotFound(format!("approval {approval_id}")))
        })
    }

    /// Persists the captured execution output and exit code onto a resolved approval record.
    ///
    /// # Errors
    /// Returns [`StoreError`] if the approval does not exist or the update fails.
    pub fn record_approval_execution(
        &self,
        approval_id: &str,
        output: &str,
        exit_code: Option<i32>,
    ) -> Result<ApprovalRecord, StoreError> {
        let now = now_rfc3339();
        self.with_conn(|conn| {
            let changed = conn.execute(
                "UPDATE pending_approvals
                 SET output = ?1, exit_code = ?2, resolved_at = COALESCE(resolved_at, ?3)
                 WHERE id = ?4",
                params![output, exit_code, now, approval_id],
            )?;
            if changed == 0 {
                return Err(StoreError::NotFound(format!("approval {approval_id}")));
            }
            get_approval_inner(conn, approval_id)?
                .ok_or_else(|| StoreError::NotFound(format!("approval {approval_id}")))
        })
    }

    /// Encrypts and stores BYOS provider credentials in the `byos_credentials` vault table.
    ///
    /// # Errors
    /// Returns [`StoreError`] if `credentials` is not a JSON object, encryption fails, or `SQLite` upsert fails.
    pub fn upsert_byos_credential(
        &self,
        provider: HarnessKind,
        label: Option<&str>,
        credentials: &Value,
    ) -> Result<ByosCredentialRecord, StoreError> {
        if !credentials.is_object() {
            return Err(StoreError::InvalidData(
                "credentials payload must be a JSON object".to_owned(),
            ));
        }

        let resolved_label = label
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map_or_else(|| provider.display_name().to_owned(), ToOwned::to_owned);
        let plaintext = serde_json::to_vec(credentials)?;
        let aad = byos_credential_aad(provider);
        let (ciphertext, nonce) = self.signer.encrypt_vault_bytes(&plaintext, aad.as_bytes())?;
        let now = now_rfc3339();

        self.with_conn(|conn| {
            conn.execute(
                "INSERT INTO byos_credentials (
                    provider, label, payload_enc, payload_nonce, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(provider) DO UPDATE SET
                    label = excluded.label,
                    payload_enc = excluded.payload_enc,
                    payload_nonce = excluded.payload_nonce,
                    updated_at = excluded.updated_at",
                params![
                    provider.as_str(),
                    resolved_label,
                    ciphertext,
                    nonce.as_slice(),
                    now,
                ],
            )?;
            Ok(ByosCredentialRecord {
                provider,
                label: resolved_label,
                auth_paths: provider.auth_paths(),
                updated_at: now,
            })
        })
    }

    /// Lists stored BYOS credential metadata (never returning plaintext secrets).
    ///
    /// # Errors
    /// Returns [`StoreError`] if the database query fails.
    pub fn list_byos_credentials(&self) -> Result<Vec<ByosCredentialRecord>, StoreError> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT provider, label, updated_at FROM byos_credentials ORDER BY provider ASC",
            )?;
            let rows = stmt.query_map([], |row| {
                let provider_raw: String = row.get("provider")?;
                let provider: HarnessKind = parse_sql_enum(&provider_raw, "provider")?;
                Ok(ByosCredentialRecord {
                    provider,
                    label: row.get("label")?,
                    auth_paths: provider.auth_paths(),
                    updated_at: row.get("updated_at")?,
                })
            })?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
    }

    /// Decrypts and returns the stored BYOS credentials for `provider`, if present.
    ///
    /// # Errors
    /// Returns [`StoreError`] if reading, decrypting, or JSON decoding fails.
    pub fn resolve_byos_credential(
        &self,
        provider: HarnessKind,
    ) -> Result<Option<(ByosCredentialRecord, Value)>, StoreError> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT provider, label, payload_enc, payload_nonce, updated_at
                 FROM byos_credentials
                 WHERE provider = ?1",
            )?;
            let raw = stmt
                .query_row(params![provider.as_str()], |row| {
                    Ok((
                        row.get::<_, String>("label")?,
                        row.get::<_, Vec<u8>>("payload_enc")?,
                        row.get::<_, Vec<u8>>("payload_nonce")?,
                        row.get::<_, String>("updated_at")?,
                    ))
                })
                .optional()?;

            let Some((label, payload_enc, payload_nonce, updated_at)) = raw else {
                return Ok(None);
            };
            let aad = byos_credential_aad(provider);
            let plaintext =
                self.signer
                    .decrypt_vault_bytes(&payload_enc, &payload_nonce, aad.as_bytes())?;
            let value: Value = serde_json::from_slice(&plaintext)?;
            let meta = ByosCredentialRecord {
                provider,
                label,
                auth_paths: provider.auth_paths(),
                updated_at,
            };
            Ok(Some((meta, value)))
        })
    }

    /// Deletes the stored BYOS credential for `provider`.
    ///
    /// # Errors
    /// Returns [`StoreError::NotFound`] if no credential is stored for `provider`.
    pub fn delete_byos_credential(&self, provider: HarnessKind) -> Result<(), StoreError> {
        self.with_conn(|conn| {
            let deleted = conn.execute(
                "DELETE FROM byos_credentials WHERE provider = ?1",
                params![provider.as_str()],
            )?;
            if deleted == 0 {
                return Err(StoreError::NotFound(format!(
                    "credential {}",
                    provider.as_str()
                )));
            }
            Ok(())
        })
    }

    /// Persists a new checkpoint record for `input.thread_id`.
    ///
    /// # Errors
    /// Returns [`StoreError::NotFound`] if the thread does not exist, or [`StoreError`] on DB failure.
    pub fn insert_checkpoint(
        &self,
        input: &NewCheckpointInput<'_>,
    ) -> Result<CheckpointRecord, StoreError> {
        let id = generate_id("chk");
        let created_at = now_rfc3339();
        let files_count = i64::try_from(input.files_count).unwrap_or(i64::MAX);
        self.with_conn(|conn| {
            let _ = get_thread_inner(conn, input.thread_id)?
                .ok_or_else(|| StoreError::NotFound(format!("thread {}", input.thread_id)))?;
            conn.execute(
                "INSERT INTO checkpoints (
                    id, thread_id, label, kind, ref_value, files_count, created_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    id,
                    input.thread_id,
                    input.label,
                    input.kind.as_str(),
                    input.ref_value,
                    files_count,
                    created_at,
                ],
            )?;
            get_checkpoint_inner(conn, input.thread_id, &id)?
                .ok_or_else(|| StoreError::NotFound(format!("checkpoint {id}")))
        })
    }

    /// Lists newest-first checkpoints belonging to `thread_id`, capped at `limit`.
    ///
    /// # Errors
    /// Returns [`StoreError::NotFound`] if the thread does not exist, or [`StoreError`] on query failure.
    pub fn list_checkpoints(
        &self,
        thread_id: &str,
        limit: usize,
    ) -> Result<Vec<CheckpointRecord>, StoreError> {
        let limit_i64 = i64::try_from(limit.max(1)).unwrap_or(i64::MAX);
        self.with_conn(|conn| {
            let _ = get_thread_inner(conn, thread_id)?
                .ok_or_else(|| StoreError::NotFound(format!("thread {thread_id}")))?;
            let mut stmt = conn.prepare(
                "SELECT id, thread_id, label, kind, ref_value, files_count, created_at
                 FROM checkpoints
                 WHERE thread_id = ?1
                 ORDER BY created_at DESC, rowid DESC
                 LIMIT ?2",
            )?;
            let rows = stmt.query_map(params![thread_id, limit_i64], checkpoint_from_row)?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
    }

    /// Fetches a single checkpoint by `checkpoint_id` scoped to `thread_id`.
    ///
    /// # Errors
    /// Returns [`StoreError::NotFound`] if no matching checkpoint exists.
    pub fn get_checkpoint(
        &self,
        thread_id: &str,
        checkpoint_id: &str,
    ) -> Result<CheckpointRecord, StoreError> {
        self.with_conn(|conn| {
            get_checkpoint_inner(conn, thread_id, checkpoint_id)?
                .ok_or_else(|| StoreError::NotFound(format!("checkpoint {checkpoint_id}")))
        })
    }

    /// Computes an atomic snapshot of durable runner counts for Prometheus `GET /metrics`.
    ///
    /// # Errors
    /// Returns [`StoreError`] if any database aggregation query fails.
    pub fn metrics_snapshot(&self) -> Result<RunnerMetricsSnapshot, StoreError> {
        self.with_conn(|conn| {
            let mut snap = RunnerMetricsSnapshot::default();
            {
                let mut stmt = conn.prepare("SELECT mode, COUNT(*) FROM threads GROUP BY mode")?;
                let rows = stmt.query_map([], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
                })?;
                for row in rows {
                    let (mode, count) = row?;
                    let count_u64 = u64::try_from(count.max(0)).unwrap_or(0);
                    match mode.as_str() {
                        "local" => snap.threads_local = count_u64,
                        "worktree" => snap.threads_worktree = count_u64,
                        "cloud" => snap.threads_cloud = count_u64,
                        _ => {}
                    }
                }
            }
            snap.archived_threads_total =
                query_count(conn, "SELECT COUNT(*) FROM threads WHERE archived != 0")?;
            snap.checkpoints_total = query_count(conn, "SELECT COUNT(*) FROM checkpoints")?;
            snap.approvals_pending = query_count(
                conn,
                "SELECT COUNT(*) FROM pending_approvals WHERE status = 'pending'",
            )?;
            snap.automations_total = query_count(conn, "SELECT COUNT(*) FROM automations")?;
            snap.automation_runs_total =
                query_count(conn, "SELECT COUNT(*) FROM automation_runs")?;
            Ok(snap)
        })
    }
}

const INITIAL_SCHEMA_SQL: &str = "
    PRAGMA journal_mode = WAL;
    PRAGMA foreign_keys = ON;
    PRAGMA busy_timeout = 5000;

    CREATE TABLE IF NOT EXISTS threads (
        id TEXT PRIMARY KEY,
        title TEXT NOT NULL,
        harness TEXT NOT NULL,
        mode TEXT NOT NULL,
        model TEXT NOT NULL,
        effort TEXT NOT NULL,
        workspace_path TEXT NOT NULL,
        repo_root TEXT,
        git_branch TEXT,
        sandbox_id TEXT,
        environment_name TEXT,
        computer_access TEXT NOT NULL,
        parent_thread_id TEXT,
        is_side_chat INTEGER NOT NULL DEFAULT 0,
        archived INTEGER NOT NULL DEFAULT 0,
        state TEXT NOT NULL,
        native_session_id TEXT,
        created_at TEXT NOT NULL,
        updated_at TEXT NOT NULL
    );

    CREATE TABLE IF NOT EXISTS events (
        seq INTEGER PRIMARY KEY AUTOINCREMENT,
        thread_id TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
        kind TEXT NOT NULL,
        payload_json TEXT NOT NULL,
        created_at TEXT NOT NULL
    );

    CREATE INDEX IF NOT EXISTS idx_events_thread_seq
        ON events(thread_id, seq);

    CREATE TABLE IF NOT EXISTS environments (
        name TEXT PRIMARY KEY,
        description TEXT NOT NULL,
        default_computer_access TEXT NOT NULL,
        default_mode TEXT NOT NULL,
        env_vars_encrypted TEXT NOT NULL,
        created_at TEXT NOT NULL,
        updated_at TEXT NOT NULL
    );

    CREATE TABLE IF NOT EXISTS automations (
        id TEXT PRIMARY KEY,
        name TEXT NOT NULL,
        harness TEXT NOT NULL,
        mode TEXT NOT NULL,
        model TEXT NOT NULL,
        effort TEXT NOT NULL,
        prompt TEXT NOT NULL,
        workspace_path TEXT NOT NULL,
        environment_name TEXT,
        computer_access TEXT NOT NULL,
        interval_seconds INTEGER NOT NULL,
        enabled INTEGER NOT NULL DEFAULT 1,
        last_run_at TEXT,
        run_count INTEGER NOT NULL DEFAULT 0,
        created_at TEXT NOT NULL,
        updated_at TEXT NOT NULL
    );

    CREATE TABLE IF NOT EXISTS automation_runs (
        id TEXT PRIMARY KEY,
        automation_id TEXT NOT NULL REFERENCES automations(id) ON DELETE CASCADE,
        thread_id TEXT,
        trigger TEXT NOT NULL,
        status TEXT NOT NULL,
        error TEXT,
        started_at TEXT NOT NULL,
        finished_at TEXT NOT NULL
    );

    CREATE INDEX IF NOT EXISTS idx_automation_runs_automation_started
        ON automation_runs(automation_id, started_at DESC);

    CREATE TABLE IF NOT EXISTS pending_approvals (
        id TEXT PRIMARY KEY,
        thread_id TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
        command TEXT NOT NULL,
        reason TEXT NOT NULL,
        rule TEXT,
        status TEXT NOT NULL,
        output TEXT,
        exit_code INTEGER,
        created_at TEXT NOT NULL,
        resolved_at TEXT
    );

    CREATE INDEX IF NOT EXISTS idx_pending_approvals_thread_created
        ON pending_approvals(thread_id, created_at DESC);

    CREATE TABLE IF NOT EXISTS byos_credentials (
        provider TEXT PRIMARY KEY,
        label TEXT NOT NULL,
        payload_enc BLOB NOT NULL,
        payload_nonce BLOB NOT NULL,
        updated_at TEXT NOT NULL
    );

    CREATE TABLE IF NOT EXISTS checkpoints (
        id TEXT PRIMARY KEY,
        thread_id TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
        label TEXT NOT NULL,
        kind TEXT NOT NULL,
        ref_value TEXT NOT NULL,
        files_count INTEGER NOT NULL DEFAULT 0,
        created_at TEXT NOT NULL
    );

    CREATE INDEX IF NOT EXISTS idx_checkpoints_thread_created
        ON checkpoints(thread_id, created_at DESC);
";

fn configure_and_migrate(conn: &Connection) -> Result<(), StoreError> {
    conn.execute_batch(INITIAL_SCHEMA_SQL)?;
    ensure_threads_archived_column(conn)?;
    conn.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_threads_archived_created
             ON threads(archived, created_at DESC);",
    )?;
    Ok(())
}

fn ensure_threads_archived_column(conn: &Connection) -> Result<(), StoreError> {
    let mut stmt = conn.prepare("PRAGMA table_info(threads)")?;
    let cols = stmt.query_map([], |row| row.get::<_, String>(1))?;
    let mut has_archived = false;
    for col in cols {
        if col? == "archived" {
            has_archived = true;
            break;
        }
    }
    if !has_archived {
        conn.execute(
            "ALTER TABLE threads ADD COLUMN archived INTEGER NOT NULL DEFAULT 0",
            [],
        )?;
    }
    Ok(())
}

fn byos_credential_aad(provider: HarnessKind) -> String {
    format!("smortbox-byos-v1:{}", provider.as_str())
}

fn get_approval_inner(conn: &Connection, id: &str) -> Result<Option<ApprovalRecord>, StoreError> {
    let mut stmt = conn.prepare("SELECT * FROM pending_approvals WHERE id = ?1")?;
    let rec = stmt
        .query_row(params![id], approval_from_row)
        .optional()?;
    Ok(rec)
}

fn get_checkpoint_inner(
    conn: &Connection,
    thread_id: &str,
    checkpoint_id: &str,
) -> Result<Option<CheckpointRecord>, StoreError> {
    let mut stmt = conn.prepare(
        "SELECT id, thread_id, label, kind, ref_value, files_count, created_at
         FROM checkpoints
         WHERE id = ?1 AND thread_id = ?2",
    )?;
    let rec = stmt
        .query_row(params![checkpoint_id, thread_id], checkpoint_from_row)
        .optional()?;
    Ok(rec)
}

fn checkpoint_from_row(row: &Row<'_>) -> rusqlite::Result<CheckpointRecord> {
    let kind_str: String = row.get("kind")?;
    let files_raw: i64 = row.get("files_count")?;
    Ok(CheckpointRecord {
        id: row.get("id")?,
        thread_id: row.get("thread_id")?,
        label: row.get("label")?,
        kind: parse_sql_enum(&kind_str, "kind")?,
        ref_value: row.get("ref_value")?,
        files_count: usize::try_from(files_raw.max(0)).unwrap_or(0),
        created_at: row.get("created_at")?,
    })
}

fn query_count(conn: &Connection, sql: &str) -> Result<u64, StoreError> {
    let raw: i64 = conn.query_row(sql, [], |row| row.get(0))?;
    Ok(u64::try_from(raw.max(0)).unwrap_or(0))
}

fn approval_from_row(row: &Row<'_>) -> rusqlite::Result<ApprovalRecord> {
    let status_str: String = row.get("status")?;
    Ok(ApprovalRecord {
        id: row.get("id")?,
        thread_id: row.get("thread_id")?,
        command: row.get("command")?,
        reason: row.get("reason")?,
        rule: row.get("rule")?,
        status: parse_sql_enum(&status_str, "status")?,
        output: row.get("output")?,
        exit_code: row.get("exit_code")?,
        created_at: row.get("created_at")?,
        resolved_at: row.get("resolved_at")?,
    })
}

fn get_thread_inner(conn: &Connection, id: &str) -> Result<Option<ThreadRecord>, StoreError> {
    let mut stmt = conn.prepare("SELECT * FROM threads WHERE id = ?1")?;
    let rec = stmt.query_row(params![id], thread_from_row).optional()?;
    Ok(rec)
}

fn get_automation_inner(
    conn: &Connection,
    id: &str,
) -> Result<Option<AutomationRecord>, StoreError> {
    let mut stmt = conn.prepare("SELECT * FROM automations WHERE id = ?1")?;
    let rec = stmt
        .query_row(params![id], automation_from_row)
        .optional()?;
    Ok(rec)
}

fn get_environment_inner(
    conn: &Connection,
    signer: &CommitSigner,
    name: &str,
) -> Result<Option<ResolvedEnvironment>, StoreError> {
    let mut stmt = conn.prepare("SELECT * FROM environments WHERE name = ?1")?;
    let raw = stmt
        .query_row(params![name], |row| {
            Ok((
                row.get::<_, String>("name")?,
                row.get::<_, String>("description")?,
                row.get::<_, String>("default_computer_access")?,
                row.get::<_, String>("default_mode")?,
                row.get::<_, String>("env_vars_encrypted")?,
                row.get::<_, String>("created_at")?,
                row.get::<_, String>("updated_at")?,
            ))
        })
        .optional()?;

    match raw {
        Some((name, description, access_raw, mode_raw, encrypted, created_at, updated_at)) => {
            decode_environment_row(
                signer,
                name,
                description,
                &access_raw,
                &mode_raw,
                &encrypted,
                created_at,
                updated_at,
            )
            .map(Some)
        }
        None => Ok(None),
    }
}

#[allow(clippy::too_many_arguments)]
fn decode_environment_row(
    signer: &CommitSigner,
    name: String,
    description: String,
    access_raw: &str,
    mode_raw: &str,
    encrypted: &str,
    created_at: String,
    updated_at: String,
) -> Result<ResolvedEnvironment, StoreError> {
    let default_computer_access = ComputerAccess::from_str(access_raw)
        .map_err(StoreError::InvalidData)?;
    let default_mode = ExecutionMode::from_str(mode_raw).map_err(StoreError::InvalidData)?;
    let decrypted_bytes = signer.decrypt_secret_blob(encrypted)?;
    let decrypted_map: BTreeMap<String, String> = serde_json::from_slice(&decrypted_bytes)?;

    let redacted_map: BTreeMap<String, String> = decrypted_map
        .keys()
        .map(|k| (k.clone(), REDACTED_PLACEHOLDER.to_owned()))
        .collect();

    let rec = EnvironmentRecord {
        name,
        description,
        default_computer_access,
        default_mode,
        env_vars: redacted_map,
        created_at,
        updated_at,
    };
    Ok((rec, decrypted_map))
}

fn thread_from_row(row: &Row<'_>) -> rusqlite::Result<ThreadRecord> {
    let harness_str: String = row.get("harness")?;
    let mode_str: String = row.get("mode")?;
    let effort_str: String = row.get("effort")?;
    let access_str: String = row.get("computer_access")?;
    let state_str: String = row.get("state")?;
    let is_side_chat: i64 = row.get("is_side_chat")?;
    let archived_raw: i64 = row.get("archived")?;

    Ok(ThreadRecord {
        id: row.get("id")?,
        title: row.get("title")?,
        harness: parse_sql_enum(&harness_str, "harness")?,
        mode: parse_sql_enum(&mode_str, "mode")?,
        model: row.get("model")?,
        effort: parse_sql_enum(&effort_str, "effort")?,
        workspace_path: row.get("workspace_path")?,
        repo_root: row.get("repo_root")?,
        git_branch: row.get("git_branch")?,
        sandbox_id: row.get("sandbox_id")?,
        environment_name: row.get("environment_name")?,
        computer_access: parse_sql_enum(&access_str, "computer_access")?,
        parent_thread_id: row.get("parent_thread_id")?,
        is_side_chat: is_side_chat != 0,
        archived: archived_raw != 0,
        state: parse_sql_enum(&state_str, "state")?,
        native_session_id: row.get("native_session_id")?,
        created_at: row.get("created_at")?,
        updated_at: row.get("updated_at")?,
    })
}

fn automation_run_from_row(row: &Row<'_>) -> rusqlite::Result<AutomationRunRecord> {
    let trigger_str: String = row.get("trigger")?;
    let status_str: String = row.get("status")?;
    Ok(AutomationRunRecord {
        id: row.get("id")?,
        automation_id: row.get("automation_id")?,
        thread_id: row.get("thread_id")?,
        trigger: parse_sql_enum(&trigger_str, "trigger")?,
        status: parse_sql_enum(&status_str, "status")?,
        error: row.get("error")?,
        started_at: row.get("started_at")?,
        finished_at: row.get("finished_at")?,
    })
}

fn build_search_hit(
    conn: &Connection,
    thread: ThreadRecord,
    needle_lower: &str,
    like_pattern: &str,
) -> Result<ThreadSearchHit, StoreError> {
    let mut matched_fields = Vec::new();
    if thread.title.to_ascii_lowercase().contains(needle_lower) {
        matched_fields.push("title".to_owned());
    }
    if thread
        .git_branch
        .as_deref()
        .is_some_and(|b| b.to_ascii_lowercase().contains(needle_lower))
    {
        matched_fields.push("git_branch".to_owned());
    }
    if thread.harness.as_str().contains(needle_lower) {
        matched_fields.push("harness".to_owned());
    }

    let count_raw: i64 = conn.query_row(
        "SELECT COUNT(*) FROM events WHERE thread_id = ?1 AND LOWER(payload_json) LIKE ?2 ESCAPE '\\'",
        params![thread.id, like_pattern],
        |row| row.get(0),
    )?;
    let matching_events_count = usize::try_from(count_raw.max(0)).unwrap_or(0);

    let snippet = if matching_events_count > 0 {
        matched_fields.push("events".to_owned());
        let latest_payload: Option<String> = conn
            .query_row(
                "SELECT payload_json FROM events
                 WHERE thread_id = ?1 AND LOWER(payload_json) LIKE ?2 ESCAPE '\\'
                 ORDER BY seq DESC
                 LIMIT 1",
                params![thread.id, like_pattern],
                |row| row.get(0),
            )
            .optional()?;
        latest_payload.map(|raw| extract_event_snippet(&raw, needle_lower))
    } else {
        None
    };

    Ok(ThreadSearchHit {
        thread,
        matched_fields,
        matching_events_count,
        snippet,
    })
}

fn escape_like_pattern(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 2);
    out.push('%');
    for ch in raw.chars() {
        match ch {
            '\\' | '%' | '_' => {
                out.push('\\');
                out.push(ch);
            }
            other => out.push(other),
        }
    }
    out.push('%');
    out
}

fn extract_event_snippet(payload_json: &str, needle_lower: &str) -> String {
    let source = serde_json::from_str::<Value>(payload_json)
        .ok()
        .and_then(|val| find_matching_json_string(&val, needle_lower))
        .unwrap_or_else(|| payload_json.to_owned());
    build_match_snippet(&source, needle_lower, 160)
}

fn find_matching_json_string(val: &Value, needle_lower: &str) -> Option<String> {
    const PREFERRED_KEYS: &[&str] = &[
        "prompt", "text", "output", "command", "summary", "message", "reason", "title", "url",
    ];
    if let Value::Object(map) = val {
        for key in PREFERRED_KEYS {
            if let Some(Value::String(s)) = map.get(*key)
                && s.to_ascii_lowercase().contains(needle_lower)
            {
                return Some(s.clone());
            }
        }
        for v in map.values() {
            if let Some(found) = find_matching_json_string(v, needle_lower) {
                return Some(found);
            }
        }
    } else if let Value::Array(items) = val {
        for item in items {
            if let Some(found) = find_matching_json_string(item, needle_lower) {
                return Some(found);
            }
        }
    } else if let Value::String(s) = val
        && s.to_ascii_lowercase().contains(needle_lower)
    {
        return Some(s.clone());
    }
    None
}

fn build_match_snippet(text: &str, needle_lower: &str, max_chars: usize) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let chars: Vec<char> = collapsed.chars().collect();
    if chars.len() <= max_chars {
        return collapsed;
    }

    let lower_chars: Vec<char> = collapsed.to_ascii_lowercase().chars().collect();
    let needle_chars: Vec<char> = needle_lower.chars().collect();
    let match_pos = if needle_chars.is_empty() || needle_chars.len() > lower_chars.len() {
        0
    } else {
        lower_chars
            .windows(needle_chars.len())
            .position(|w| w == needle_chars.as_slice())
            .unwrap_or(0)
    };

    let half = max_chars / 2;
    let start = match_pos.saturating_sub(half);
    let end = (start + max_chars).min(chars.len());
    let adjusted_start = end.saturating_sub(max_chars);

    let mut out = String::new();
    if adjusted_start > 0 {
        out.push_str("...");
    }
    for ch in &chars[adjusted_start..end] {
        out.push(*ch);
    }
    if end < chars.len() {
        out.push_str("...");
    }
    out
}

fn automation_from_row(row: &Row<'_>) -> rusqlite::Result<AutomationRecord> {
    let harness_str: String = row.get("harness")?;
    let mode_str: String = row.get("mode")?;
    let effort_str: String = row.get("effort")?;
    let access_str: String = row.get("computer_access")?;
    let interval_raw: i64 = row.get("interval_seconds")?;
    let enabled_raw: i64 = row.get("enabled")?;
    let run_count_raw: i64 = row.get("run_count")?;

    Ok(AutomationRecord {
        id: row.get("id")?,
        name: row.get("name")?,
        harness: parse_sql_enum(&harness_str, "harness")?,
        mode: parse_sql_enum(&mode_str, "mode")?,
        model: row.get("model")?,
        effort: parse_sql_enum(&effort_str, "effort")?,
        prompt: row.get("prompt")?,
        workspace_path: row.get("workspace_path")?,
        environment_name: row.get("environment_name")?,
        computer_access: parse_sql_enum(&access_str, "computer_access")?,
        interval_seconds: u64::try_from(interval_raw.max(1)).unwrap_or(60),
        enabled: enabled_raw != 0,
        last_run_at: row.get("last_run_at")?,
        run_count: u64::try_from(run_count_raw.max(0)).unwrap_or(0),
        created_at: row.get("created_at")?,
        updated_at: row.get("updated_at")?,
    })
}

fn parse_sql_enum<T: FromStr<Err = String>>(raw: &str, col: &str) -> rusqlite::Result<T> {
    T::from_str(raw).map_err(|msg| {
        rusqlite::Error::FromSqlConversionFailure(
            0,
            rusqlite::types::Type::Text,
            Box::new(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("column {col}: {msg}"),
            )),
        )
    })
}

/// Returns the current UTC timestamp formatted as RFC 3339.
#[must_use]
pub fn now_rfc3339() -> String {
    OffsetDateTime::now_utc()
        .format(&Rfc3339)
        .unwrap_or_else(|_| "1970-01-01T00:00:00Z".to_owned())
}

/// Generates a cryptographically random prefixed identifier such as `thr_a1b2c3d4e5f60718`.
#[must_use]
pub fn generate_id(prefix: &str) -> String {
    let mut bytes = [0u8; 8];
    if getrandom::fill(&mut bytes).is_err() {
        let nanos = OffsetDateTime::now_utc().unix_timestamp_nanos();
        bytes.copy_from_slice(&nanos.to_le_bytes()[..8]);
    }
    let mut hex = String::with_capacity(prefix.len() + 1 + 16);
    hex.push_str(prefix);
    hex.push('_');
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(hex, "{b:02x}");
    }
    hex
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrates_legacy_threads_table_missing_archived_column() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::TempDir::new()?;
        let db_path = dir.path().join("legacy.sqlite");
        {
            let conn = Connection::open(&db_path)?;
            conn.execute_batch(
                "CREATE TABLE threads (
                    id TEXT PRIMARY KEY,
                    title TEXT NOT NULL,
                    harness TEXT NOT NULL,
                    mode TEXT NOT NULL,
                    model TEXT NOT NULL,
                    effort TEXT NOT NULL,
                    workspace_path TEXT NOT NULL,
                    repo_root TEXT,
                    git_branch TEXT,
                    sandbox_id TEXT,
                    environment_name TEXT,
                    computer_access TEXT NOT NULL,
                    parent_thread_id TEXT,
                    is_side_chat INTEGER NOT NULL DEFAULT 0,
                    state TEXT NOT NULL,
                    native_session_id TEXT,
                    created_at TEXT NOT NULL,
                    updated_at TEXT NOT NULL
                 );
                 INSERT INTO threads (
                    id, title, harness, mode, model, effort, workspace_path,
                    computer_access, is_side_chat, state, created_at, updated_at
                 ) VALUES (
                    'thr_legacy', 'Legacy Thread', 'mock', 'local', 'mock-v1', 'medium', '.',
                    'ask', 0, 'idle', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z'
                 );",
            )?;
        }

        let signer = CommitSigner::generate_ephemeral("test@local")?;
        let store = Store::open(&db_path, signer)?;
        let legacy = store.get_thread("thr_legacy")?;
        assert!(!legacy.archived);
        let archived = store.update_thread("thr_legacy", None, None, None, None, Some(true))?;
        assert!(archived.archived);
        Ok(())
    }

    #[test]
    fn checkpoints_crud_and_metrics_snapshot_roundtrip() -> Result<(), Box<dyn std::error::Error>> {
        let signer = CommitSigner::generate_ephemeral("test@local")?;
        let store = Store::open_in_memory(signer)?;
        let thread = store.create_thread(&NewThreadInput {
            id: generate_id("thr"),
            title: "Checkpoint Store Test".to_owned(),
            harness: HarnessKind::Mock,
            mode: ExecutionMode::Local,
            model: "mock-v1".to_owned(),
            effort: EffortLevel::Medium,
            workspace_path: ".".to_owned(),
            repo_root: None,
            git_branch: None,
            sandbox_id: None,
            environment_name: None,
            computer_access: ComputerAccess::Ask,
            parent_thread_id: None,
            is_side_chat: false,
            state: ThreadState::Idle,
            native_session_id: None,
        })?;

        let chk1 = store.insert_checkpoint(&NewCheckpointInput {
            thread_id: &thread.id,
            label: "first",
            kind: CheckpointKind::WorkspaceBundle,
            ref_value: r#"{"files":[]}"#,
            files_count: 3,
        })?;
        let chk2 = store.insert_checkpoint(&NewCheckpointInput {
            thread_id: &thread.id,
            label: "second",
            kind: CheckpointKind::VmSnapshot,
            ref_value: "snap_123",
            files_count: 0,
        })?;

        assert!(chk1.id.starts_with("chk_"));
        assert_eq!(store.get_checkpoint(&thread.id, &chk1.id)?, chk1);
        let listed = store.list_checkpoints(&thread.id, 10)?;
        assert_eq!(listed.len(), 2);
        assert_eq!(listed[0].id, chk2.id);
        assert_eq!(listed[1].id, chk1.id);

        let snap = store.metrics_snapshot()?;
        assert_eq!(snap.threads_local, 1);
        assert_eq!(snap.checkpoints_total, 2);
        Ok(())
    }
}
