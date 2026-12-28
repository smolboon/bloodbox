//! Live Teleport (`Local <-> Cloud`) engine and pre-sleep credential wipe hook.
//!
//! Exports a live thread's metadata, full durable event journal, native session
//! identifier, and uncommitted Git [`WorkspacePatch`], then reconstructs the
//! thread seamlessly in a new execution mode (`local`, `worktree`, or `cloud`)
//! either in-process or on a remote `smortbox-runner` node over HTTP (`ureq`).

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::git::{
    GitError, UntrackedFile, WorkspacePatch, apply_workspace_patch, capture_workspace_patch,
    collect_dirty_files, create_worktree, inspect_repo, is_git_repo, validate_relative_path,
};
use crate::harness::HarnessKind;
use crate::sandbox_client::{SandboxClient, SandboxClientError, is_loopback_url};
use crate::store::{
    EventRecord, ExecutionMode, NewThreadInput, Store, StoreError, ThreadRecord, ThreadState,
    generate_id, now_rfc3339,
};

const MAX_SANDBOX_WALK_DEPTH: usize = 32;
const MAX_SANDBOX_PULL_FILES: usize = 500;
const SANDBOX_WORK_DIR: &str = "/work";

/// Known transient BYOS auth files wiped from sandbox tmpfs prior to sleep/snapshot.
const TRANSIENT_AUTH_FILES: &[&str] = &[
    ".claude.json",
    ".claude/.credentials.json",
    ".codex/auth.json",
    ".config/opencode/auth.json",
    ".local/share/opencode/auth.json",
    ".pi/agent/auth.json",
    ".gemini/oauth_creds.json",
    ".gemini/google_accounts.json",
    ".cursor/auth.json",
    ".hermes/auth.json",
    ".mock/auth.json",
    ".netrc",
    ".git-credentials",
    "auth.json",
    "credentials.json",
];

/// Portable bundle transferring an active thread across `Local`, `Worktree`, and `Cloud`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TeleportBundle {
    pub version: u32,
    pub thread: ThreadRecord,
    pub events: Vec<EventRecord>,
    pub workspace_patch: Option<WorkspacePatch>,
    #[serde(default)]
    pub sandbox_files: Vec<UntrackedFile>,
    pub native_session_id: Option<String>,
    pub exported_at: String,
}

/// Options controlling how a [`TeleportBundle`] is imported on the destination runner.
#[derive(Debug, Clone)]
pub struct ImportOptions {
    pub target_mode: ExecutionMode,
    pub target_workspace_path: Option<PathBuf>,
    pub target_sandbox_id: Option<String>,
    pub target_environment_name: Option<String>,
    pub default_workspace: PathBuf,
    pub worktrees_dir: PathBuf,
}

/// Request body sent over HTTP to a remote `POST /v1/threads/import` endpoint.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoteImportPayload {
    pub bundle: TeleportBundle,
    pub target_mode: ExecutionMode,
    pub target_workspace_path: Option<String>,
    pub target_sandbox_id: Option<String>,
    pub target_environment_name: Option<String>,
}

/// Report returned by [`prepare_sleep`] after wiping transient BYOS auth files.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SleepPrepReport {
    pub thread_id: String,
    pub state: ThreadState,
    pub wiped_files: Vec<String>,
    pub wiped_count: usize,
    pub paused_at: String,
}

/// Errors returned by Live Teleport and pre-sleep operations.
#[derive(Debug)]
pub enum TeleportError {
    Store(StoreError),
    Git(GitError),
    Io(std::io::Error),
    Remote(String),
    Sandbox(SandboxClientError),
    InvalidState(String),
}

impl fmt::Display for TeleportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Store(err) => write!(f, "teleport store error: {err}"),
            Self::Git(err) => write!(f, "teleport git error: {err}"),
            Self::Io(err) => write!(f, "teleport I/O error: {err}"),
            Self::Remote(msg) => write!(f, "remote teleport failed: {msg}"),
            Self::Sandbox(err) => write!(f, "sandbox teleport error: {err}"),
            Self::InvalidState(msg) => write!(f, "invalid teleport state: {msg}"),
        }
    }
}

impl std::error::Error for TeleportError {}

impl From<StoreError> for TeleportError {
    fn from(value: StoreError) -> Self {
        Self::Store(value)
    }
}

impl From<GitError> for TeleportError {
    fn from(value: GitError) -> Self {
        Self::Git(value)
    }
}

impl From<std::io::Error> for TeleportError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
}

impl From<SandboxClientError> for TeleportError {
    fn from(value: SandboxClientError) -> Self {
        Self::Sandbox(value)
    }
}

/// Freezes `thread_id`, captures its Git [`WorkspacePatch`], and packages its full event journal.
///
/// # Errors
/// Returns [`TeleportError`] if the thread cannot be loaded, is closed, or Git capture fails.
pub fn export_bundle(store: &Store, thread_id: &str) -> Result<TeleportBundle, TeleportError> {
    export_bundle_with_sandbox(store, thread_id, None)
}

/// Freezes `thread_id`, captures either a local Git [`WorkspacePatch`] or live `/work` files
/// from a bound `smortbox` cloud sandbox, and packages the thread's full event journal.
///
/// # Errors
/// Returns [`TeleportError`] if the thread cannot be loaded, is closed, or capture/sandbox pull fails.
pub fn export_bundle_with_sandbox(
    store: &Store,
    thread_id: &str,
    sandbox_client: Option<&SandboxClient>,
) -> Result<TeleportBundle, TeleportError> {
    let thread = store.get_thread(thread_id)?;
    if thread.state == ThreadState::Closed {
        return Err(TeleportError::InvalidState(format!(
            "thread {thread_id} is closed and cannot be teleported"
        )));
    }

    let workspace = PathBuf::from(&thread.workspace_path);
    let mut sandbox_files = Vec::new();
    let workspace_patch = if thread.mode == ExecutionMode::Cloud
        && let Some(sid) = thread.sandbox_id.as_deref()
        && let Some(client) = sandbox_client
    {
        sandbox_files = pull_sandbox_directory(client, sid, SANDBOX_WORK_DIR)?;
        if thread.workspace_path != SANDBOX_WORK_DIR && is_git_repo(&workspace) {
            Some(capture_workspace_patch(&workspace)?)
        } else {
            None
        }
    } else if is_git_repo(&workspace) {
        Some(capture_workspace_patch(&workspace)?)
    } else {
        None
    };

    let exported_at = now_rfc3339();
    let frozen = store.update_thread_state(
        thread_id,
        ThreadState::Teleported,
        thread.native_session_id.as_deref(),
    )?;

    let patch_meta = workspace_patch.as_ref().map(|p| {
        json!({
            "branch": p.branch,
            "base_commit": p.base_commit,
            "staged_bytes": p.staged_diff.len(),
            "unstaged_bytes": p.unstaged_diff.len(),
            "untracked_files": p.untracked_files.len(),
        })
    });
    let _ = store.append_event(
        thread_id,
        "teleport.exported",
        &json!({
            "source_thread_id": frozen.id,
            "source_mode": frozen.mode,
            "source_sandbox_id": frozen.sandbox_id,
            "exported_at": exported_at,
            "patch": patch_meta,
            "pulled_sandbox_files": sandbox_files.len(),
        }),
    )?;

    let events = store.list_events(thread_id, None, None)?;

    Ok(TeleportBundle {
        version: 1,
        native_session_id: frozen.native_session_id.clone(),
        thread: frozen,
        events,
        workspace_patch,
        sandbox_files,
        exported_at,
    })
}

/// Recursively pulls files from `root_dir` inside a live `smortbox` sandbox via `list_files` + `read_file`.
///
/// # Errors
/// Returns [`TeleportError`] if sandbox listing/reading fails or returns an unsafe relative path.
pub fn pull_sandbox_directory(
    client: &SandboxClient,
    sandbox_id: &str,
    root_dir: &str,
) -> Result<Vec<UntrackedFile>, TeleportError> {
    let normalized_root = root_dir.trim_end_matches('/');
    let root = if normalized_root.is_empty() {
        "/"
    } else {
        normalized_root
    };
    let mut files = Vec::new();
    walk_sandbox_dir(client, sandbox_id, root, root, 0, &mut files)?;
    Ok(files)
}

fn walk_sandbox_dir(
    client: &SandboxClient,
    sandbox_id: &str,
    root: &str,
    current_dir: &str,
    depth: usize,
    out: &mut Vec<UntrackedFile>,
) -> Result<(), TeleportError> {
    if depth > MAX_SANDBOX_WALK_DEPTH || out.len() >= MAX_SANDBOX_PULL_FILES {
        return Ok(());
    }

    let entries = match client.list_files(sandbox_id, current_dir) {
        Ok(entries) => entries,
        Err(SandboxClientError::Http { status: 404, .. }) if current_dir == root => {
            return Ok(());
        }
        Err(err) => return Err(TeleportError::Sandbox(err)),
    };

    for entry in entries {
        if out.len() >= MAX_SANDBOX_PULL_FILES {
            break;
        }
        let name = entry.name.trim();
        if name.is_empty() || name == "." || name == ".." || name == ".git" {
            continue;
        }
        let full_path = if current_dir == "/" {
            format!("/{name}")
        } else {
            format!("{current_dir}/{name}")
        };

        if entry.is_dir {
            walk_sandbox_dir(client, sandbox_id, root, &full_path, depth + 1, out)?;
        } else {
            let rel = full_path
                .strip_prefix(root)
                .unwrap_or(&full_path)
                .trim_start_matches('/')
                .to_owned();
            validate_relative_path(&rel)?;
            let bytes = client.read_file(sandbox_id, &full_path)?;
            out.push(UntrackedFile {
                path: rel,
                content_base64: STANDARD.encode(bytes),
                executable: false,
            });
        }
    }

    Ok(())
}

/// Syncs modified (staged/unstaged) and untracked workspace files into `/work` inside a live sandbox.
///
/// # Errors
/// Returns [`TeleportError`] if collecting local files, decoding patch files, or uploading fails.
pub fn sync_workspace_to_sandbox(
    client: &SandboxClient,
    sandbox_id: &str,
    source_workspace: &Path,
    patch: Option<&WorkspacePatch>,
    sandbox_files: &[UntrackedFile],
) -> Result<Vec<String>, TeleportError> {
    let mut to_upload: BTreeMap<String, Vec<u8>> = BTreeMap::new();

    if is_git_repo(source_workspace) {
        for (rel_path, bytes) in collect_dirty_files(source_workspace)? {
            to_upload.insert(rel_path, bytes);
        }
    }

    if let Some(patch) = patch {
        for file in &patch.untracked_files {
            if !to_upload.contains_key(&file.path) {
                validate_relative_path(&file.path)?;
                let bytes = STANDARD
                    .decode(&file.content_base64)
                    .map_err(|e| GitError::Decode(format!("invalid base64 for {}: {e}", file.path)))?;
                to_upload.insert(file.path.clone(), bytes);
            }
        }
    }

    for file in sandbox_files {
        validate_relative_path(&file.path)?;
        let bytes = STANDARD
            .decode(&file.content_base64)
            .map_err(|e| GitError::Decode(format!("invalid base64 for {}: {e}", file.path)))?;
        to_upload.insert(file.path.clone(), bytes);
    }

    let mut synced = Vec::with_capacity(to_upload.len());
    for (rel_path, bytes) in to_upload {
        validate_relative_path(&rel_path)?;
        let remote_path = format!("{SANDBOX_WORK_DIR}/{rel_path}");
        client.write_file(sandbox_id, &remote_path, &bytes)?;
        synced.push(rel_path);
    }
    Ok(synced)
}

/// Restores a [`TeleportBundle`] into a destination execution mode, reconstructing
/// both the Git working tree (modified + untracked files) and the full `SQLite` event journal.
///
/// # Errors
/// Returns [`TeleportError`] if workspace materialization, patch application, or `SQLite` replay fails.
pub fn import_bundle(
    store: &Store,
    bundle: &TeleportBundle,
    options: &ImportOptions,
) -> Result<ThreadRecord, TeleportError> {
    import_bundle_with_sandbox(store, bundle, options, None)
}

/// Restores a [`TeleportBundle`] into a destination execution mode with optional live `smortbox`
/// sandbox provisioning & `/work` synchronization when targeting [`ExecutionMode::Cloud`].
///
/// # Errors
/// Returns [`TeleportError`] if sandbox provisioning, file sync, workspace materialization,
/// patch application, or `SQLite` replay fails.
pub fn import_bundle_with_sandbox(
    store: &Store,
    bundle: &TeleportBundle,
    options: &ImportOptions,
    sandbox_client: Option<&SandboxClient>,
) -> Result<ThreadRecord, TeleportError> {
    let new_thread_id = generate_id("thr");

    if options.target_mode == ExecutionMode::Cloud
        && let Some(client) = sandbox_client
    {
        return import_into_live_cloud_sandbox(store, bundle, options, client, &new_thread_id);
    }

    let base_target = options
        .target_workspace_path
        .clone()
        .unwrap_or_else(|| options.default_workspace.clone());

    let (resolved_workspace, repo_root, git_branch) =
        materialize_target_workspace(&new_thread_id, &base_target, bundle, options)?;

    if let Some(patch) = &bundle.workspace_patch {
        apply_workspace_patch(&resolved_workspace, patch)?;
    }

    write_sandbox_files_to_workspace(&resolved_workspace, &bundle.sandbox_files)?;

    let effective_branch = if is_git_repo(&resolved_workspace) {
        inspect_repo(&resolved_workspace)
            .ok()
            .map(|info| info.branch)
            .or(git_branch)
    } else {
        git_branch
    };

    let target_env = options
        .target_environment_name
        .clone()
        .or_else(|| bundle.thread.environment_name.clone());

    let sandbox_id = if options.target_mode == ExecutionMode::Cloud {
        options
            .target_sandbox_id
            .clone()
            .or_else(|| bundle.thread.sandbox_id.clone())
    } else {
        options.target_sandbox_id.clone()
    };

    let new_thread = store.create_thread(&NewThreadInput {
        id: new_thread_id,
        title: bundle.thread.title.clone(),
        harness: bundle.thread.harness,
        mode: options.target_mode,
        model: bundle.thread.model.clone(),
        effort: bundle.thread.effort,
        workspace_path: resolved_workspace.to_string_lossy().into_owned(),
        repo_root: repo_root.map(|p| p.to_string_lossy().into_owned()),
        git_branch: effective_branch,
        sandbox_id,
        environment_name: target_env,
        computer_access: bundle.thread.computer_access,
        parent_thread_id: Some(bundle.thread.id.clone()),
        is_side_chat: bundle.thread.is_side_chat,
        state: ThreadState::Idle,
        native_session_id: bundle
            .native_session_id
            .clone()
            .or_else(|| bundle.thread.native_session_id.clone()),
    })?;

    replay_events(store, &new_thread.id, &bundle.events)?;

    let untracked_count = bundle
        .workspace_patch
        .as_ref()
        .map_or(0, |p| p.untracked_files.len());
    let has_diff = bundle.workspace_patch.as_ref().is_some_and(|p| {
        !p.staged_diff.trim().is_empty() || !p.unstaged_diff.trim().is_empty()
    });

    store.append_event(
        &new_thread.id,
        "teleport.imported",
        &json!({
            "source_thread_id": bundle.thread.id,
            "source_mode": bundle.thread.mode,
            "target_mode": new_thread.mode,
            "replayed_events": bundle.events.len(),
            "applied_diff": has_diff,
            "restored_untracked_files": untracked_count,
            "restored_sandbox_files": bundle.sandbox_files.len(),
            "native_session_id": new_thread.native_session_id,
        }),
    )?;

    Ok(new_thread)
}

fn import_into_live_cloud_sandbox(
    store: &Store,
    bundle: &TeleportBundle,
    options: &ImportOptions,
    client: &SandboxClient,
    new_thread_id: &str,
) -> Result<ThreadRecord, TeleportError> {
    let sandbox_id = if let Some(existing) = options
        .target_sandbox_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        existing.to_owned()
    } else {
        let created = client.create_sandbox(&format!("tp-{new_thread_id}"), None, None, None)?;
        created.id
    };

    let source_workspace = PathBuf::from(&bundle.thread.workspace_path);
    let synced_files = sync_workspace_to_sandbox(
        client,
        &sandbox_id,
        &source_workspace,
        bundle.workspace_patch.as_ref(),
        &bundle.sandbox_files,
    )?;

    let resolved_workspace = match &options.target_workspace_path {
        Some(explicit) if !explicit.to_string_lossy().starts_with(SANDBOX_WORK_DIR)
            && is_git_repo(explicit) =>
        {
            if let Some(patch) = &bundle.workspace_patch {
                apply_workspace_patch(explicit, patch)?;
            }
            write_sandbox_files_to_workspace(explicit, &bundle.sandbox_files)?;
            explicit.to_string_lossy().into_owned()
        }
        Some(explicit) => explicit.to_string_lossy().into_owned(),
        None => SANDBOX_WORK_DIR.to_owned(),
    };

    let effective_branch = bundle
        .workspace_patch
        .as_ref()
        .map(|p| p.branch.clone())
        .or_else(|| bundle.thread.git_branch.clone());

    let target_env = options
        .target_environment_name
        .clone()
        .or_else(|| bundle.thread.environment_name.clone());

    let new_thread = store.create_thread(&NewThreadInput {
        id: new_thread_id.to_owned(),
        title: bundle.thread.title.clone(),
        harness: bundle.thread.harness,
        mode: ExecutionMode::Cloud,
        model: bundle.thread.model.clone(),
        effort: bundle.thread.effort,
        workspace_path: resolved_workspace,
        repo_root: None,
        git_branch: effective_branch,
        sandbox_id: Some(sandbox_id.clone()),
        environment_name: target_env,
        computer_access: bundle.thread.computer_access,
        parent_thread_id: Some(bundle.thread.id.clone()),
        is_side_chat: bundle.thread.is_side_chat,
        state: ThreadState::Idle,
        native_session_id: bundle
            .native_session_id
            .clone()
            .or_else(|| bundle.thread.native_session_id.clone()),
    })?;

    replay_events(store, &new_thread.id, &bundle.events)?;

    store.append_event(
        &new_thread.id,
        "teleport.imported",
        &json!({
            "source_thread_id": bundle.thread.id,
            "source_mode": bundle.thread.mode,
            "target_mode": new_thread.mode,
            "sandbox_id": sandbox_id,
            "synced_files": synced_files,
            "synced_files_count": synced_files.len(),
            "replayed_events": bundle.events.len(),
            "native_session_id": new_thread.native_session_id,
        }),
    )?;

    Ok(new_thread)
}

fn replay_events(
    store: &Store,
    target_thread_id: &str,
    events: &[EventRecord],
) -> Result<(), TeleportError> {
    for ev in events {
        store.append_raw_event(target_thread_id, &ev.kind, &ev.payload_json, &ev.created_at)?;
    }
    Ok(())
}

fn write_sandbox_files_to_workspace(
    target_workspace: &Path,
    files: &[UntrackedFile],
) -> Result<(), TeleportError> {
    for file in files {
        validate_relative_path(&file.path)?;
        let dest = target_workspace.join(&file.path);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }
        let bytes = STANDARD
            .decode(&file.content_base64)
            .map_err(|e| GitError::Decode(format!("invalid base64 for {}: {e}", file.path)))?;
        fs::write(&dest, bytes)?;
    }
    Ok(())
}

fn materialize_target_workspace(
    new_thread_id: &str,
    base_target: &Path,
    bundle: &TeleportBundle,
    options: &ImportOptions,
) -> Result<(PathBuf, Option<PathBuf>, Option<String>), TeleportError> {
    if options.target_mode == ExecutionMode::Worktree && is_git_repo(base_target) {
        let requested_branch = bundle
            .workspace_patch
            .as_ref()
            .map(|p| p.branch.as_str())
            .or(bundle.thread.git_branch.as_deref());
        let base_commit = bundle
            .workspace_patch
            .as_ref()
            .map(|p| p.base_commit.as_str());
        let wt = create_worktree(
            base_target,
            &options.worktrees_dir,
            new_thread_id,
            requested_branch,
            base_commit,
        )?;
        return Ok((wt.path, Some(wt.repo_root), Some(wt.branch)));
    }

    if !base_target.exists() {
        fs::create_dir_all(base_target)?;
    }

    let branch = if is_git_repo(base_target) {
        inspect_repo(base_target).ok().map(|i| i.branch)
    } else {
        bundle.thread.git_branch.clone()
    };

    Ok((base_target.to_path_buf(), None, branch))
}

/// Pushes a [`TeleportBundle`] over HTTP to a remote `smortbox-runner` node's `/v1/threads/import`.
///
/// # Errors
/// Returns [`TeleportError::Remote`] if the HTTP transfer or response decoding fails.
pub fn push_bundle_remote(
    target_base_url: &str,
    payload: &RemoteImportPayload,
) -> Result<ThreadRecord, TeleportError> {
    let url = format!("{}/v1/threads/import", target_base_url.trim_end_matches('/'));
    let body = serde_json::to_vec(payload)
        .map_err(|e| TeleportError::Remote(format!("failed to serialize bundle: {e}")))?;

    let agent = if is_loopback_url(&url) {
        ureq::Agent::new_with_config(ureq::Agent::config_builder().proxy(None).build())
    } else {
        ureq::Agent::new_with_defaults()
    };

    let mut response = agent
        .post(&url)
        .header("content-type", "application/json")
        .send(&body[..])
        .map_err(|e| TeleportError::Remote(format!("HTTP POST to {url} failed: {e}")))?;

    let resp_bytes = response
        .body_mut()
        .read_to_vec()
        .map_err(|e| TeleportError::Remote(format!("failed reading response body: {e}")))?;

    serde_json::from_slice(&resp_bytes)
        .map_err(|e| TeleportError::Remote(format!("invalid ThreadRecord response: {e}")))
}

/// Pre-sleep / pre-snapshot hook that pauses the thread and securely wipes
/// transient BYOS auth files from a sandbox tmpfs directory.
///
/// # Errors
/// Returns [`TeleportError`] if the thread is missing or wiping fails.
pub fn prepare_sleep(
    store: &Store,
    thread_id: &str,
    sandbox_auth_dir: &Path,
) -> Result<SleepPrepReport, TeleportError> {
    let thread = store.get_thread(thread_id)?;
    let paused = store.update_thread_state(
        thread_id,
        ThreadState::Paused,
        thread.native_session_id.as_deref(),
    )?;

    let mut candidate_paths: Vec<String> = TRANSIENT_AUTH_FILES
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
    for kind in HarnessKind::all() {
        for p in kind.auth_paths() {
            if !candidate_paths.contains(&p) {
                candidate_paths.push(p);
            }
        }
    }

    let mut wiped_files = Vec::new();
    if sandbox_auth_dir.exists() {
        for rel in &candidate_paths {
            let abs = sandbox_auth_dir.join(rel);
            if abs.is_file() {
                zero_and_remove_file(&abs)?;
                wiped_files.push(rel.clone());
            }
        }
        // Also sweep any stray `*.token` files directly inside the sandbox auth dir.
        if let Ok(entries) = fs::read_dir(sandbox_auth_dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_file()
                    && path.extension().and_then(|e| e.to_str()) == Some("token")
                {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    zero_and_remove_file(&path)?;
                    if !wiped_files.contains(&name) {
                        wiped_files.push(name);
                    }
                }
            }
        }
    }

    let paused_at = now_rfc3339();
    let wiped_count = wiped_files.len();
    let _ = store.append_event(
        thread_id,
        "lifecycle.prepare_sleep",
        &json!({
            "wiped_files": wiped_files,
            "wiped_count": wiped_count,
            "paused_at": paused_at,
        }),
    )?;

    Ok(SleepPrepReport {
        thread_id: paused.id,
        state: paused.state,
        wiped_files,
        wiped_count,
        paused_at,
    })
}

fn zero_and_remove_file(path: &Path) -> Result<(), std::io::Error> {
    if let Ok(meta) = fs::metadata(path) {
        let len = usize::try_from(meta.len()).unwrap_or(0);
        if len > 0 {
            let zeros = vec![0u8; len.min(1024 * 1024)];
            let _ = fs::write(path, zeros);
        }
    }
    fs::remove_file(path)
}
