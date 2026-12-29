//! Jailed workspace snapshotting, rollback, directory cloning, and file browsing.
//!
//! All local filesystem operations strictly enforce containment inside the
//! canonicalized thread workspace root, rejecting `..` path traversal,
//! symlink escapes, and oversized reads while never modifying `.git/`.

use std::collections::BTreeSet;
use std::fmt;
use std::fs;
use std::path::{Component, Path, PathBuf};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Serialize};

/// Maximum number of files captured in a single local `workspace_bundle` checkpoint.
pub const MAX_CHECKPOINT_FILES: usize = 200;

/// Maximum combined raw byte size captured in a single local `workspace_bundle` checkpoint (`4 MiB`).
pub const MAX_CHECKPOINT_TOTAL_BYTES: usize = 4 * 1024 * 1024;

/// Maximum file size served by `GET /v1/threads/{id}/files/content` (`2 MiB`).
pub const MAX_FILE_READ_BYTES: usize = 2 * 1024 * 1024;

const MAX_FORK_COPY_FILES: usize = 1000;
const MAX_FORK_COPY_BYTES: usize = 32 * 1024 * 1024;
const MAX_WALK_DEPTH: usize = 32;
const EXCLUDED_DIRS: &[&str] = &[".git", "target", "node_modules"];
const CLOUD_FALLBACK_ROOT: &str = "/workspace";

/// Errors produced by jailed workspace snapshot or file browser operations.
#[derive(Debug)]
pub enum WorkspaceError {
    Io(std::io::Error),
    NotFound(String),
    BadPath(String),
    SymlinkEscape(String),
    NotADirectory(String),
    NotAFile(String),
    LimitExceeded(String),
    InvalidBundle(String),
}

impl fmt::Display for WorkspaceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(err) => write!(f, "workspace I/O error: {err}"),
            Self::NotFound(msg) => write!(f, "not found: {msg}"),
            Self::BadPath(msg) => write!(f, "invalid workspace path: {msg}"),
            Self::SymlinkEscape(msg) => write!(f, "symlink escapes workspace jail: {msg}"),
            Self::NotADirectory(msg) => write!(f, "not a directory: {msg}"),
            Self::NotAFile(msg) => write!(f, "not a regular file: {msg}"),
            Self::LimitExceeded(msg) => write!(f, "workspace limit exceeded: {msg}"),
            Self::InvalidBundle(msg) => write!(f, "invalid checkpoint bundle: {msg}"),
        }
    }
}

impl std::error::Error for WorkspaceError {}

impl From<std::io::Error> for WorkspaceError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
}

/// Single file entry stored inside a deterministic [`WorkspaceSnapshotBundle`].
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorkspaceSnapshotFile {
    pub path: String,
    pub content_base64: String,
}

/// Deterministic serialized snapshot of all non-excluded files in a local workspace.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorkspaceSnapshotBundle {
    pub files: Vec<WorkspaceSnapshotFile>,
}

/// Unified directory entry returned by `GET /v1/threads/{id}/files`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorkspaceFileEntry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub size: u64,
}

/// Captures a deterministic snapshot of regular files inside `workspace`,
/// excluding `.git/`, `target/`, and `node_modules/`, and never following symlinks.
///
/// # Errors
/// Returns [`WorkspaceError`] if `workspace` does not exist, is not a directory,
/// or exceeds file/byte safety caps.
pub fn capture_workspace_bundle(workspace: &Path) -> Result<WorkspaceSnapshotBundle, WorkspaceError> {
    let root = canonical_workspace_root(workspace)?;
    let mut files = Vec::new();
    let mut total_bytes = 0usize;
    walk_capture(&root, &root, 0, &mut files, &mut total_bytes)?;
    files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(WorkspaceSnapshotBundle { files })
}

/// Restores all files from `bundle` into `workspace` and removes non-excluded
/// files added after the checkpoint. Never touches `.git/`, `target/`, or `node_modules/`.
///
/// # Errors
/// Returns [`WorkspaceError`] if any path in `bundle` is unsafe, base64 decoding fails,
/// a symlink attempts to escape `workspace`, or filesystem I/O fails.
pub fn restore_workspace_bundle(
    workspace: &Path,
    bundle: &WorkspaceSnapshotBundle,
) -> Result<usize, WorkspaceError> {
    let root = canonical_workspace_root(workspace)?;

    let mut decoded_files: Vec<(String, PathBuf, Vec<u8>)> = Vec::with_capacity(bundle.files.len());
    let mut expected_paths: BTreeSet<String> = BTreeSet::new();

    for entry in &bundle.files {
        let rel_buf = validate_bundle_relative_path(&entry.path)?;
        let rel_norm = path_to_slash_string(&rel_buf);
        let bytes = STANDARD.decode(&entry.content_base64).map_err(|err| {
            WorkspaceError::InvalidBundle(format!("invalid base64 for `{}`: {err}", entry.path))
        })?;
        expected_paths.insert(rel_norm.clone());
        decoded_files.push((rel_norm, rel_buf, bytes));
    }

    prune_extra_workspace_entries(&root, &root, 0, &expected_paths)?;

    for (_, rel_buf, bytes) in &decoded_files {
        let dest = root.join(rel_buf);
        ensure_parent_dirs_jailed(&root, &dest)?;
        if let Ok(meta) = fs::symlink_metadata(&dest) {
            if meta.file_type().is_symlink() || meta.is_file() {
                fs::remove_file(&dest)?;
            } else if meta.is_dir() {
                fs::remove_dir_all(&dest)?;
            }
        }
        fs::write(&dest, bytes)?;
    }

    Ok(decoded_files.len())
}

/// Copies a non-git workspace directory into a fresh destination directory for thread forking.
///
/// Excludes `.git/`, `target/`, and `node_modules/`, and skips symlinks.
///
/// # Errors
/// Returns [`WorkspaceError`] if `source` is invalid, caps are exceeded, or I/O fails.
pub fn copy_workspace_dir(source: &Path, dest: &Path) -> Result<usize, WorkspaceError> {
    let root = canonical_workspace_root(source)?;
    fs::create_dir_all(dest)?;
    let mut copied_files = 0usize;
    let mut copied_bytes = 0usize;
    walk_copy(&root, &root, dest, 0, &mut copied_files, &mut copied_bytes)?;
    Ok(copied_files)
}

/// Lists entries in `rel_path` strictly jailed inside `workspace`.
///
/// Directories are returned before files, sorted alphabetically by name.
///
/// # Errors
/// Returns [`WorkspaceError`] on traversal attempt (`..`), symlink escape,
/// missing target, or non-directory target.
pub fn list_workspace_dir(
    workspace: &Path,
    rel_path: &str,
) -> Result<(String, Vec<WorkspaceFileEntry>), WorkspaceError> {
    let rel_buf = validate_jailed_relative_path(rel_path, true)?;
    let (root, target) = resolve_jailed_path(workspace, &rel_buf)?;
    if !target.is_dir() {
        return Err(WorkspaceError::NotADirectory(rel_path.to_owned()));
    }

    let mut dirs = Vec::new();
    let mut files = Vec::new();

    for entry_res in fs::read_dir(&target)? {
        let entry = entry_res?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let entry_path = entry.path();
        let sym_meta = fs::symlink_metadata(&entry_path)?;

        let (is_dir, size) = if sym_meta.file_type().is_symlink() {
            let Ok(resolved) = fs::canonicalize(&entry_path) else {
                continue;
            };
            if !resolved.starts_with(&root) {
                continue;
            }
            let target_meta = fs::metadata(&resolved)?;
            (target_meta.is_dir(), if target_meta.is_dir() { 0 } else { target_meta.len() })
        } else {
            (
                sym_meta.is_dir(),
                if sym_meta.is_dir() { 0 } else { sym_meta.len() },
            )
        };

        let rel_entry = entry_path.strip_prefix(&root).unwrap_or(&entry_path);
        let item = WorkspaceFileEntry {
            name,
            path: path_to_slash_string(rel_entry),
            is_dir,
            size,
        };
        if is_dir {
            dirs.push(item);
        } else {
            files.push(item);
        }
    }

    dirs.sort_by(|a, b| a.name.cmp(&b.name));
    files.sort_by(|a, b| a.name.cmp(&b.name));
    dirs.extend(files);

    let normalized_path = if rel_buf.as_os_str().is_empty() {
        ".".to_owned()
    } else {
        path_to_slash_string(&rel_buf)
    };
    Ok((normalized_path, dirs))
}

/// Reads up to [`MAX_FILE_READ_BYTES`] from `rel_path` strictly jailed inside `workspace`.
///
/// # Errors
/// Returns [`WorkspaceError`] on traversal attempt (`..`), symlink escape,
/// missing file, directory target, or oversized file (`> 2 MiB`).
pub fn read_workspace_file(
    workspace: &Path,
    rel_path: &str,
) -> Result<(String, Vec<u8>), WorkspaceError> {
    let rel_buf = validate_jailed_relative_path(rel_path, false)?;
    let (_root, target) = resolve_jailed_path(workspace, &rel_buf)?;
    let meta = fs::metadata(&target)?;
    if !meta.is_file() {
        return Err(WorkspaceError::NotAFile(rel_path.to_owned()));
    }
    let max_u64 = u64::try_from(MAX_FILE_READ_BYTES).unwrap_or(u64::MAX);
    if meta.len() > max_u64 {
        return Err(WorkspaceError::LimitExceeded(format!(
            "file `{rel_path}` is {} bytes, exceeding maximum of {MAX_FILE_READ_BYTES} bytes",
            meta.len()
        )));
    }
    let bytes = fs::read(&target)?;
    if bytes.len() > MAX_FILE_READ_BYTES {
        return Err(WorkspaceError::LimitExceeded(format!(
            "file `{rel_path}` exceeded maximum read size of {MAX_FILE_READ_BYTES} bytes"
        )));
    }
    Ok((path_to_slash_string(&rel_buf), bytes))
}

/// Resolves and validates a cloud sandbox path for `GET /v1/threads/{id}/files*`.
///
/// Rejects NUL bytes and `..` parent traversal segments. Relative paths are joined
/// against the thread's cloud workspace root (or `/workspace` if unset).
///
/// # Errors
/// Returns [`WorkspaceError::BadPath`] if the requested path contains traversal or is invalid.
pub fn resolve_cloud_path(
    workspace_path: &str,
    requested_path: Option<&str>,
    allow_dir_default: bool,
) -> Result<String, WorkspaceError> {
    let cloud_root = normalize_cloud_root(workspace_path);
    let raw = requested_path.map_or("", str::trim);

    if raw.contains('\0') {
        return Err(WorkspaceError::BadPath("path must not contain NUL bytes".to_owned()));
    }

    if raw.is_empty() || raw == "." {
        if allow_dir_default {
            return Ok(cloud_root);
        }
        return Err(WorkspaceError::BadPath(
            "file path query parameter must not be empty".to_owned(),
        ));
    }

    if raw.starts_with('/') {
        return normalize_cloud_absolute_path(raw);
    }

    let rel_buf = validate_jailed_relative_path(raw, allow_dir_default)?;
    if rel_buf.as_os_str().is_empty() {
        return Ok(cloud_root);
    }
    let rel_str = path_to_slash_string(&rel_buf);
    if cloud_root == "/" {
        Ok(format!("/{rel_str}"))
    } else {
        Ok(format!("{cloud_root}/{rel_str}"))
    }
}

fn normalize_cloud_root(workspace_path: &str) -> String {
    let trimmed = workspace_path.trim();
    if trimmed.starts_with('/')
        && let Ok(norm) = normalize_cloud_absolute_path(trimmed)
    {
        return norm;
    }
    CLOUD_FALLBACK_ROOT.to_owned()
}

fn normalize_cloud_absolute_path(raw: &str) -> Result<String, WorkspaceError> {
    let mut parts = Vec::new();
    for seg in raw.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                return Err(WorkspaceError::BadPath(format!(
                    "parent traversal (`..`) is not allowed: `{raw}`"
                )));
            }
            other => parts.push(other),
        }
    }
    if parts.is_empty() {
        Ok("/".to_owned())
    } else {
        Ok(format!("/{}", parts.join("/")))
    }
}

fn canonical_workspace_root(workspace: &Path) -> Result<PathBuf, WorkspaceError> {
    let root = fs::canonicalize(workspace).map_err(|err| {
        if err.kind() == std::io::ErrorKind::NotFound {
            WorkspaceError::NotFound(format!("workspace `{}`", workspace.display()))
        } else {
            WorkspaceError::Io(err)
        }
    })?;
    if !root.is_dir() {
        return Err(WorkspaceError::NotADirectory(
            workspace.display().to_string(),
        ));
    }
    Ok(root)
}

fn validate_jailed_relative_path(
    raw: &str,
    allow_cur_dir: bool,
) -> Result<PathBuf, WorkspaceError> {
    if raw.contains('\0') {
        return Err(WorkspaceError::BadPath("path must not contain NUL bytes".to_owned()));
    }
    if raw.is_empty() {
        return if allow_cur_dir {
            Ok(PathBuf::new())
        } else {
            Err(WorkspaceError::BadPath("path must not be empty".to_owned()))
        };
    }

    let mut normalized = PathBuf::new();
    for comp in Path::new(raw).components() {
        match comp {
            Component::Normal(part) => normalized.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(WorkspaceError::BadPath(format!(
                    "path must stay strictly relative inside workspace: `{raw}`"
                )));
            }
        }
    }

    if normalized.as_os_str().is_empty() && !allow_cur_dir {
        return Err(WorkspaceError::BadPath(format!(
            "path must refer to a file inside workspace: `{raw}`"
        )));
    }
    Ok(normalized)
}

fn validate_bundle_relative_path(raw: &str) -> Result<PathBuf, WorkspaceError> {
    let rel_buf = validate_jailed_relative_path(raw, false)?;
    for comp in rel_buf.components() {
        if let Component::Normal(part) = comp
            && is_excluded_name(&part.to_string_lossy())
        {
            return Err(WorkspaceError::InvalidBundle(format!(
                "checkpoint path touches excluded directory: `{raw}`"
            )));
        }
    }
    Ok(rel_buf)
}

fn resolve_jailed_path(
    workspace: &Path,
    rel: &Path,
) -> Result<(PathBuf, PathBuf), WorkspaceError> {
    let root = canonical_workspace_root(workspace)?;
    let candidate = if rel.as_os_str().is_empty() {
        root.clone()
    } else {
        root.join(rel)
    };

    let sym_meta = fs::symlink_metadata(&candidate).map_err(|err| {
        if err.kind() == std::io::ErrorKind::NotFound {
            WorkspaceError::NotFound(rel.display().to_string())
        } else {
            WorkspaceError::Io(err)
        }
    })?;

    let canonical = match fs::canonicalize(&candidate) {
        Ok(path) => path,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            if sym_meta.file_type().is_symlink() {
                return Err(WorkspaceError::SymlinkEscape(rel.display().to_string()));
            }
            return Err(WorkspaceError::NotFound(rel.display().to_string()));
        }
        Err(err) => return Err(WorkspaceError::Io(err)),
    };

    if !canonical.starts_with(&root) {
        return Err(WorkspaceError::SymlinkEscape(rel.display().to_string()));
    }

    Ok((root, canonical))
}

fn ensure_parent_dirs_jailed(root: &Path, dest: &Path) -> Result<(), WorkspaceError> {
    let Some(parent) = dest.parent() else {
        return Ok(());
    };
    let rel_parent = parent.strip_prefix(root).map_err(|_| {
        WorkspaceError::SymlinkEscape(dest.display().to_string())
    })?;

    let mut current = root.to_path_buf();
    for comp in rel_parent.components() {
        let Component::Normal(part) = comp else {
            return Err(WorkspaceError::BadPath(dest.display().to_string()));
        };
        current.push(part);
        match fs::symlink_metadata(&current) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(WorkspaceError::SymlinkEscape(
                        current.display().to_string(),
                    ));
                }
                if !meta.is_dir() {
                    fs::remove_file(&current)?;
                    fs::create_dir(&current)?;
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                fs::create_dir(&current)?;
            }
            Err(err) => return Err(WorkspaceError::Io(err)),
        }
    }
    Ok(())
}

fn walk_capture(
    root: &Path,
    dir: &Path,
    depth: usize,
    files: &mut Vec<WorkspaceSnapshotFile>,
    total_bytes: &mut usize,
) -> Result<(), WorkspaceError> {
    if depth > MAX_WALK_DEPTH {
        return Ok(());
    }

    let entries = sorted_dir_entries(dir)?;
    for (name, path) in entries {
        let meta = fs::symlink_metadata(&path)?;
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            if is_excluded_name(&name) {
                continue;
            }
            walk_capture(root, &path, depth + 1, files, total_bytes)?;
        } else if meta.is_file() {
            if files.len() >= MAX_CHECKPOINT_FILES {
                return Err(WorkspaceError::LimitExceeded(format!(
                    "workspace exceeds maximum checkpoint file count ({MAX_CHECKPOINT_FILES})"
                )));
            }
            let file_len = usize::try_from(meta.len()).unwrap_or(usize::MAX);
            if total_bytes.saturating_add(file_len) > MAX_CHECKPOINT_TOTAL_BYTES {
                return Err(WorkspaceError::LimitExceeded(format!(
                    "workspace exceeds maximum checkpoint size ({MAX_CHECKPOINT_TOTAL_BYTES} bytes)"
                )));
            }
            let bytes = fs::read(&path)?;
            if total_bytes.saturating_add(bytes.len()) > MAX_CHECKPOINT_TOTAL_BYTES {
                return Err(WorkspaceError::LimitExceeded(format!(
                    "workspace exceeds maximum checkpoint size ({MAX_CHECKPOINT_TOTAL_BYTES} bytes)"
                )));
            }
            *total_bytes += bytes.len();
            let rel = path.strip_prefix(root).map_err(|_| {
                WorkspaceError::SymlinkEscape(path.display().to_string())
            })?;
            files.push(WorkspaceSnapshotFile {
                path: path_to_slash_string(rel),
                content_base64: STANDARD.encode(bytes),
            });
        }
    }
    Ok(())
}

fn prune_extra_workspace_entries(
    root: &Path,
    dir: &Path,
    depth: usize,
    expected_paths: &BTreeSet<String>,
) -> Result<(), WorkspaceError> {
    if depth > MAX_WALK_DEPTH {
        return Ok(());
    }

    let entries = sorted_dir_entries(dir)?;
    for (name, path) in entries {
        let meta = fs::symlink_metadata(&path)?;
        if meta.file_type().is_symlink() {
            let rel = path.strip_prefix(root).map_err(|_| {
                WorkspaceError::SymlinkEscape(path.display().to_string())
            })?;
            if !expected_paths.contains(&path_to_slash_string(rel)) {
                fs::remove_file(&path)?;
            }
            continue;
        }
        if meta.is_dir() {
            if is_excluded_name(&name) {
                continue;
            }
            prune_extra_workspace_entries(root, &path, depth + 1, expected_paths)?;
            if fs::read_dir(&path)?.next().is_none() {
                fs::remove_dir(&path)?;
            }
        } else if meta.is_file() {
            let rel = path.strip_prefix(root).map_err(|_| {
                WorkspaceError::SymlinkEscape(path.display().to_string())
            })?;
            if !expected_paths.contains(&path_to_slash_string(rel)) {
                fs::remove_file(&path)?;
            }
        }
    }
    Ok(())
}

fn walk_copy(
    root: &Path,
    dir: &Path,
    dest_root: &Path,
    depth: usize,
    copied_files: &mut usize,
    copied_bytes: &mut usize,
) -> Result<(), WorkspaceError> {
    if depth > MAX_WALK_DEPTH {
        return Ok(());
    }

    let entries = sorted_dir_entries(dir)?;
    for (name, path) in entries {
        let meta = fs::symlink_metadata(&path)?;
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            if is_excluded_name(&name) {
                continue;
            }
            walk_copy(root, &path, dest_root, depth + 1, copied_files, copied_bytes)?;
        } else if meta.is_file() {
            if *copied_files >= MAX_FORK_COPY_FILES {
                return Err(WorkspaceError::LimitExceeded(format!(
                    "non-git workspace fork exceeds maximum file count ({MAX_FORK_COPY_FILES})"
                )));
            }
            let file_len = usize::try_from(meta.len()).unwrap_or(usize::MAX);
            if copied_bytes.saturating_add(file_len) > MAX_FORK_COPY_BYTES {
                return Err(WorkspaceError::LimitExceeded(format!(
                    "non-git workspace fork exceeds maximum byte size ({MAX_FORK_COPY_BYTES} bytes)"
                )));
            }
            let rel = path.strip_prefix(root).map_err(|_| {
                WorkspaceError::SymlinkEscape(path.display().to_string())
            })?;
            let dest_path = dest_root.join(rel);
            if let Some(parent) = dest_path.parent() {
                fs::create_dir_all(parent)?;
            }
            let bytes = fs::read(&path)?;
            *copied_bytes += bytes.len();
            *copied_files += 1;
            fs::write(&dest_path, bytes)?;
        }
    }
    Ok(())
}

fn sorted_dir_entries(dir: &Path) -> Result<Vec<(String, PathBuf)>, WorkspaceError> {
    let mut entries = Vec::new();
    for entry_res in fs::read_dir(dir)? {
        let entry = entry_res?;
        let name = entry.file_name().to_string_lossy().into_owned();
        entries.push((name, entry.path()));
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(entries)
}

fn is_excluded_name(name: &str) -> bool {
    EXCLUDED_DIRS.contains(&name)
}

fn path_to_slash_string(path: &Path) -> String {
    path.components()
        .filter_map(|c| match c {
            Component::Normal(part) => Some(part.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn captures_and_restores_workspace_bundle_without_touching_git_dir()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::TempDir::new()?;
        let ws = dir.path();
        fs::create_dir_all(ws.join(".git"))?;
        fs::write(ws.join(".git/HEAD"), "ref: refs/heads/main\n")?;
        fs::create_dir_all(ws.join("src"))?;
        fs::write(ws.join("src/lib.rs"), "pub fn v() -> u32 { 1 }\n")?;
        fs::write(ws.join("README.md"), "original\n")?;

        let bundle = capture_workspace_bundle(ws)?;
        assert_eq!(bundle.files.len(), 2);
        assert!(bundle.files.iter().all(|f| !f.path.starts_with(".git")));

        // Mutate tracked files, remove README, add extra file + directory.
        fs::write(ws.join("src/lib.rs"), "pub fn v() -> u32 { 2 }\n")?;
        fs::remove_file(ws.join("README.md"))?;
        fs::create_dir_all(ws.join("extra/nested"))?;
        fs::write(ws.join("extra/nested/temp.txt"), "delete me\n")?;

        let restored_count = restore_workspace_bundle(ws, &bundle)?;
        assert_eq!(restored_count, 2);
        assert_eq!(
            fs::read_to_string(ws.join("src/lib.rs"))?,
            "pub fn v() -> u32 { 1 }\n"
        );
        assert_eq!(fs::read_to_string(ws.join("README.md"))?, "original\n");
        assert!(!ws.join("extra").exists());
        assert_eq!(
            fs::read_to_string(ws.join(".git/HEAD"))?,
            "ref: refs/heads/main\n"
        );
        Ok(())
    }

    #[test]
    fn rejects_traversal_and_symlink_escapes() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::TempDir::new()?;
        let ws = dir.path().join("ws");
        fs::create_dir_all(&ws)?;
        let secret = dir.path().join("outside.txt");
        fs::write(&secret, "top-secret")?;

        assert!(matches!(
            read_workspace_file(&ws, "../outside.txt"),
            Err(WorkspaceError::BadPath(_))
        ));
        assert!(matches!(
            list_workspace_dir(&ws, ".."),
            Err(WorkspaceError::BadPath(_))
        ));
        assert!(matches!(
            resolve_cloud_path("/work", Some("../etc/passwd"), false),
            Err(WorkspaceError::BadPath(_))
        ));
        assert_eq!(resolve_cloud_path("/work", None, true)?, "/work");
        assert_eq!(resolve_cloud_path("relative", None, true)?, "/workspace");
        assert_eq!(
            resolve_cloud_path("/work", Some("src/lib.rs"), false)?,
            "/work/src/lib.rs"
        );

        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&secret, ws.join("escape_link"))?;
            assert!(matches!(
                read_workspace_file(&ws, "escape_link"),
                Err(WorkspaceError::SymlinkEscape(_))
            ));
        }

        Ok(())
    }
}
