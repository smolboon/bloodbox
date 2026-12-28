//! Real Git repository helpers for branch inspection, isolated `git worktree`
//! management, and portable [`WorkspacePatch`] capture/application for Live Teleport.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{self, Write as _};
use std::fs;
use std::io::Write as _;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use crate::sandbox_client::{ExecResult, SandboxClient, SandboxClientError};
use crate::signing::{CommitSigner, SigningError};

/// Errors produced by Git subprocess or workspace patch operations.
#[derive(Debug)]
pub enum GitError {
    Io(std::io::Error),
    CommandFailed {
        command: String,
        stderr: String,
    },
    NotAGitRepo(String),
    UnsafePath(String),
    Decode(String),
    NothingToCommit,
    Signing(SigningError),
    Sandbox(SandboxClientError),
}

impl fmt::Display for GitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(err) => write!(f, "git I/O error: {err}"),
            Self::CommandFailed { command, stderr } => {
                write!(f, "git command `{command}` failed: {stderr}")
            }
            Self::NotAGitRepo(path) => write!(f, "not a git repository: {path}"),
            Self::UnsafePath(path) => write!(f, "unsafe relative path in patch: {path}"),
            Self::Decode(msg) => write!(f, "patch decoding error: {msg}"),
            Self::NothingToCommit => write!(f, "no staged changes to commit"),
            Self::Signing(err) => write!(f, "commit signing error: {err}"),
            Self::Sandbox(err) => write!(f, "sandbox git error: {err}"),
        }
    }
}

impl std::error::Error for GitError {}

impl From<std::io::Error> for GitError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
}

impl From<SigningError> for GitError {
    fn from(value: SigningError) -> Self {
        Self::Signing(value)
    }
}

impl From<SandboxClientError> for GitError {
    fn from(value: SandboxClientError) -> Self {
        Self::Sandbox(value)
    }
}

/// Summary metadata for a Git working tree.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct GitRepoInfo {
    pub root: PathBuf,
    pub branch: String,
    pub head_sha: String,
    pub dirty: bool,
}

/// Information about a freshly created isolated `git worktree`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorktreeInfo {
    pub repo_root: PathBuf,
    pub path: PathBuf,
    pub branch: String,
    pub base_commit: String,
}

/// Portable representation of an untracked file captured during Live Teleport.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UntrackedFile {
    pub path: String,
    pub content_base64: String,
    pub executable: bool,
}

/// Portable snapshot of a Git working tree's uncommitted state.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorkspacePatch {
    pub branch: String,
    pub base_commit: String,
    pub staged_diff: String,
    pub unstaged_diff: String,
    pub untracked_files: Vec<UntrackedFile>,
}

/// Per-file diff summary returned by [`inspect_diff`].
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DiffFileStat {
    pub path: String,
    pub status: String,
    pub additions: u32,
    pub deletions: u32,
}

/// Structured Git diff report for a thread workspace or worktree.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct GitDiffReport {
    pub branch: String,
    pub head: String,
    pub clean: bool,
    pub files: Vec<DiffFileStat>,
    pub unified_diff: String,
}

/// Options controlling a server-signed Git commit created by [`create_signed_commit`].
#[derive(Debug, Clone)]
pub struct SignedCommitOptions<'a> {
    pub message: &'a str,
    pub paths: Option<&'a [String]>,
    pub author_name: Option<&'a str>,
    pub author_email: Option<&'a str>,
    pub allow_empty: bool,
}

/// Metadata returned after writing a real server-signed Ed25519 `SSHSIG` Git commit.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SignedGitCommit {
    pub commit_sha: String,
    pub branch: String,
    #[serde(default)]
    pub message: String,
    pub signature: String,
    pub public_key_fingerprint: String,
    pub public_key: String,
    pub unsigned_payload: String,
    #[serde(default = "default_signed_on_host")]
    pub signed_on_host: bool,
}

const fn default_signed_on_host() -> bool {
    true
}

/// Inspects a directory to detect Git repository root, branch, HEAD commit, and dirtiness.
///
/// # Errors
/// Returns [`GitError`] if `path` is not inside a Git repository or `git` fails.
pub fn inspect_repo(path: &Path) -> Result<GitRepoInfo, GitError> {
    let root_raw = run_git_stdout(path, &["rev-parse", "--show-toplevel"])?;
    let root = PathBuf::from(root_raw.trim());

    let branch = run_git_stdout(&root, &["rev-parse", "--abbrev-ref", "HEAD"])
        .map_or_else(|_| "HEAD".to_owned(), |s| s.trim().to_owned());

    let head_sha = run_git_stdout(&root, &["rev-parse", "HEAD"])
        .map_or_else(|_| String::new(), |s| s.trim().to_owned());

    let porcelain = run_git_stdout(&root, &["status", "--porcelain"])?;
    let dirty = !porcelain.trim().is_empty();

    Ok(GitRepoInfo {
        root,
        branch,
        head_sha,
        dirty,
    })
}

/// Returns `true` if `path` resides inside a Git working tree.
#[must_use]
pub fn is_git_repo(path: &Path) -> bool {
    path.exists() && inspect_repo(path).is_ok()
}

/// Creates a new isolated `git worktree` on a dedicated branch for a thread.
///
/// # Errors
/// Returns [`GitError`] if inspecting the source repo or adding the worktree fails.
pub fn create_worktree(
    repo_path: &Path,
    worktrees_base: &Path,
    thread_id: &str,
    requested_branch: Option<&str>,
    base_ref: Option<&str>,
) -> Result<WorktreeInfo, GitError> {
    let info = inspect_repo(repo_path)?;
    fs::create_dir_all(worktrees_base)?;

    let safe_id = sanitize_branch_fragment(thread_id);
    let worktree_path = worktrees_base.join(&safe_id);
    let branch = requested_branch
        .map(str::trim)
        .filter(|b| !b.is_empty() && *b != "HEAD")
        .map_or_else(|| format!("smortbox/{safe_id}"), ToOwned::to_owned);

    let start_point = base_ref
        .filter(|r| !r.is_empty())
        .filter(|r| rev_exists(&info.root, r))
        .unwrap_or("HEAD");

    let wt_str = worktree_path.to_string_lossy().into_owned();
    if branch_exists(&info.root, &branch) {
        let unique_branch = format!("{branch}-{safe_id}");
        run_git_stdout(
            &info.root,
            &["worktree", "add", "-b", &unique_branch, &wt_str, start_point],
        )?;
        let base_commit = run_git_stdout(&worktree_path, &["rev-parse", "HEAD"])
            .map_or(info.head_sha, |s| s.trim().to_owned());
        return Ok(WorktreeInfo {
            repo_root: info.root,
            path: worktree_path,
            branch: unique_branch,
            base_commit,
        });
    }

    run_git_stdout(
        &info.root,
        &["worktree", "add", "-b", &branch, &wt_str, start_point],
    )?;

    let base_commit = run_git_stdout(&worktree_path, &["rev-parse", "HEAD"])
        .map_or(info.head_sha, |s| s.trim().to_owned());

    Ok(WorktreeInfo {
        repo_root: info.root,
        path: worktree_path,
        branch,
        base_commit,
    })
}

/// Removes an isolated `git worktree` and optionally deletes its temporary branch.
///
/// # Errors
/// Returns [`GitError`] if Git fails while removing the worktree.
pub fn remove_worktree(
    repo_root: &Path,
    worktree_path: &Path,
    branch: Option<&str>,
) -> Result<(), GitError> {
    if worktree_path.exists() {
        let wt_str = worktree_path.to_string_lossy().into_owned();
        let _ = run_git_stdout(repo_root, &["worktree", "remove", "--force", &wt_str]);
        if worktree_path.exists() {
            fs::remove_dir_all(worktree_path)?;
        }
    }
    let _ = run_git_stdout(repo_root, &["worktree", "prune"]);
    if let Some(br) = branch
        && br.starts_with("smortbox/")
    {
        let _ = run_git_stdout(repo_root, &["branch", "-D", br]);
    }
    Ok(())
}

/// Captures branch metadata, staged diff, unstaged diff, and untracked files into a [`WorkspacePatch`].
///
/// # Errors
/// Returns [`GitError`] if `workspace` is not a valid Git repo or reading files fails.
pub fn capture_workspace_patch(workspace: &Path) -> Result<WorkspacePatch, GitError> {
    let info = inspect_repo(workspace)?;

    let staged_diff = run_git_stdout(workspace, &["diff", "--cached", "--binary"])?;
    let unstaged_diff = run_git_stdout(workspace, &["diff", "--binary"])?;

    let untracked_raw =
        run_git_bytes(workspace, &["ls-files", "--others", "--exclude-standard", "-z"])?;
    let mut untracked_files = Vec::new();

    for entry in untracked_raw.split(|b| *b == 0) {
        if entry.is_empty() {
            continue;
        }
        let rel_path = String::from_utf8(entry.to_vec())
            .map_err(|e| GitError::Decode(format!("non-UTF-8 untracked path: {e}")))?;
        validate_relative_path(&rel_path)?;

        let abs_path = workspace.join(&rel_path);
        if !abs_path.is_file() {
            continue;
        }
        let bytes = fs::read(&abs_path)?;
        let executable = is_executable(&abs_path)?;
        untracked_files.push(UntrackedFile {
            path: rel_path,
            content_base64: STANDARD.encode(bytes),
            executable,
        });
    }

    Ok(WorkspacePatch {
        branch: info.branch,
        base_commit: info.head_sha,
        staged_diff,
        unstaged_diff,
        untracked_files,
    })
}

/// Applies a [`WorkspacePatch`] cleanly onto a target Git working tree.
///
/// Reconstructs branch (when possible), staged diff, unstaged diff, and untracked files.
///
/// # Errors
/// Returns [`GitError`] if `git apply` fails or any patch file path is unsafe.
pub fn apply_workspace_patch(
    target_workspace: &Path,
    patch: &WorkspacePatch,
) -> Result<(), GitError> {
    let is_repo = is_git_repo(target_workspace);

    if is_repo {
        ensure_target_branch(target_workspace, patch)?;

        if !patch.staged_diff.trim().is_empty() {
            run_git_with_stdin(
                target_workspace,
                &["apply", "--index", "--whitespace=nowarn"],
                patch.staged_diff.as_bytes(),
            )?;
        }

        if !patch.unstaged_diff.trim().is_empty() {
            run_git_with_stdin(
                target_workspace,
                &["apply", "--whitespace=nowarn"],
                patch.unstaged_diff.as_bytes(),
            )?;
        }
    }

    for file in &patch.untracked_files {
        validate_relative_path(&file.path)?;
        let dest = target_workspace.join(&file.path);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }
        let bytes = STANDARD
            .decode(&file.content_base64)
            .map_err(|e| GitError::Decode(format!("invalid base64 for {}: {e}", file.path)))?;
        fs::write(&dest, bytes)?;
        if file.executable {
            set_executable(&dest)?;
        }
    }

    Ok(())
}

fn ensure_target_branch(target_workspace: &Path, patch: &WorkspacePatch) -> Result<(), GitError> {
    let current_branch = run_git_stdout(target_workspace, &["rev-parse", "--abbrev-ref", "HEAD"])
        .map_or_else(|_| String::new(), |s| s.trim().to_owned());

    if patch.branch.is_empty() || patch.branch == "HEAD" || current_branch == patch.branch {
        return Ok(());
    }

    if branch_exists(target_workspace, &patch.branch) {
        // Avoid failing if the branch is already checked out in another linked worktree.
        if run_git_stdout(target_workspace, &["checkout", &patch.branch]).is_ok() {
            return Ok(());
        }
        let fallback = format!("teleport/{}", sanitize_branch_fragment(&patch.branch));
        let start = if !patch.base_commit.is_empty() && rev_exists(target_workspace, &patch.base_commit)
        {
            patch.base_commit.as_str()
        } else {
            "HEAD"
        };
        let _ = run_git_stdout(target_workspace, &["checkout", "-B", &fallback, start]);
        return Ok(());
    }

    let start = if !patch.base_commit.is_empty() && rev_exists(target_workspace, &patch.base_commit)
    {
        patch.base_commit.as_str()
    } else {
        "HEAD"
    };
    run_git_stdout(target_workspace, &["checkout", "-b", &patch.branch, start])?;
    Ok(())
}

/// Validates that a relative path stays strictly inside a workspace root.
///
/// # Errors
/// Returns [`GitError::UnsafePath`] if the path is empty, absolute, or traverses upward.
pub fn validate_relative_path(path: &str) -> Result<(), GitError> {
    if path.is_empty() {
        return Err(GitError::UnsafePath("<empty>".to_owned()));
    }
    let p = Path::new(path);
    for comp in p.components() {
        match comp {
            Component::Normal(_) | Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(GitError::UnsafePath(path.to_owned()));
            }
        }
    }
    Ok(())
}

fn branch_exists(repo_root: &Path, branch: &str) -> bool {
    let ref_name = format!("refs/heads/{branch}");
    Command::new("git")
        .arg("-C")
        .arg(repo_root)
        .args(["show-ref", "--verify", "--quiet", &ref_name])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn rev_exists(repo_root: &Path, rev: &str) -> bool {
    Command::new("git")
        .arg("-C")
        .arg(repo_root)
        .args(["rev-parse", "--verify", "--quiet", rev])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn sanitize_branch_fragment(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    if cleaned.is_empty() {
        "thread".to_owned()
    } else {
        cleaned
    }
}

fn run_git_stdout(cwd: &Path, args: &[&str]) -> Result<String, GitError> {
    let bytes = run_git_bytes(cwd, args)?;
    String::from_utf8(bytes)
        .map_err(|e| GitError::Decode(format!("git output was not valid UTF-8: {e}")))
}

fn run_git_bytes(cwd: &Path, args: &[&str]) -> Result<Vec<u8>, GitError> {
    let output = Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args(args)
        .output()?;

    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(GitError::CommandFailed {
            command: format!("git {}", args.join(" ")),
            stderr: String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        })
    }
}

/// Inspects the working tree diff (staged, unstaged, and untracked files) for a Git repository.
///
/// # Errors
/// Returns [`GitError`] if `workspace` is not a Git repository or Git inspection fails.
pub fn inspect_diff(workspace: &Path) -> Result<GitDiffReport, GitError> {
    let info = inspect_repo(workspace)?;
    let statuses = parse_porcelain_statuses(workspace)?;
    let numstats = collect_diff_numstats(workspace, !info.head_sha.is_empty())?;
    let mut unified_diff = collect_tracked_unified_diff(workspace, !info.head_sha.is_empty())?;

    let mut all_paths: BTreeSet<String> = BTreeSet::new();
    for path in statuses.keys() {
        all_paths.insert(path.clone());
    }
    for path in numstats.keys() {
        all_paths.insert(path.clone());
    }

    let mut files = Vec::with_capacity(all_paths.len());
    for path in all_paths {
        let status = statuses
            .get(&path)
            .cloned()
            .unwrap_or_else(|| "modified".to_owned());
        let (additions, deletions) = if status == "untracked" {
            let abs = workspace.join(&path);
            let (added, synth_diff) = synthesize_untracked_diff(&path, &abs)?;
            if !synth_diff.is_empty() {
                if !unified_diff.is_empty() && !unified_diff.ends_with('\n') {
                    unified_diff.push('\n');
                }
                unified_diff.push_str(&synth_diff);
            }
            (added, 0)
        } else {
            numstats.get(&path).copied().unwrap_or((0, 0))
        };

        files.push(DiffFileStat {
            path,
            status,
            additions,
            deletions,
        });
    }

    let clean = files.is_empty() && unified_diff.trim().is_empty();
    Ok(GitDiffReport {
        branch: info.branch,
        head: info.head_sha,
        clean,
        files,
        unified_diff,
    })
}

/// Collects all modified (staged or unstaged) and untracked files with their current disk bytes.
///
/// Used when syncing local Git working trees into a live `smortbox` cloud sandbox (`/work`).
///
/// # Errors
/// Returns [`GitError`] if Git inspection or file reading fails.
pub fn collect_dirty_files(workspace: &Path) -> Result<Vec<(String, Vec<u8>)>, GitError> {
    let mut rel_paths = BTreeSet::new();
    for args in [
        &["diff", "--name-only", "-z"][..],
        &["diff", "--cached", "--name-only", "-z"][..],
        &["ls-files", "--others", "--exclude-standard", "-z"][..],
    ] {
        let raw = run_git_bytes(workspace, args)?;
        for entry in raw.split(|b| *b == 0) {
            if entry.is_empty() {
                continue;
            }
            let rel = String::from_utf8(entry.to_vec())
                .map_err(|e| GitError::Decode(format!("non-UTF-8 git path: {e}")))?;
            validate_relative_path(&rel)?;
            rel_paths.insert(rel);
        }
    }

    let mut out = Vec::with_capacity(rel_paths.len());
    for rel in rel_paths {
        let abs = workspace.join(&rel);
        if abs.is_file() {
            let bytes = fs::read(&abs)?;
            out.push((rel, bytes));
        }
    }
    Ok(out)
}

/// Stages requested files (or all changes), signs the Git commit payload with the
/// host-only Ed25519 [`CommitSigner`] (`OpenSSH` `SSHSIG`, namespace `"git"`),
/// writes the signed commit object directly into the repository, and advances `HEAD`.
///
/// # Errors
/// Returns [`GitError`] if staging, signing, object creation, or ref update fails.
pub fn create_signed_commit(
    workspace: &Path,
    signer: &CommitSigner,
    opts: &SignedCommitOptions<'_>,
) -> Result<SignedGitCommit, GitError> {
    if opts.message.trim().is_empty() {
        return Err(GitError::CommandFailed {
            command: "git commit".to_owned(),
            stderr: "commit message must not be empty".to_owned(),
        });
    }

    let info = inspect_repo(workspace)?;
    stage_commit_files(workspace, opts.paths)?;

    let parent_sha = (!info.head_sha.is_empty()).then_some(info.head_sha.clone());
    if !opts.allow_empty && !has_staged_changes(workspace, parent_sha.is_some())? {
        return Err(GitError::NothingToCommit);
    }

    let tree_sha = run_git_stdout(workspace, &["write-tree"])?.trim().to_owned();
    let author_name = resolve_git_ident(workspace, opts.author_name, "user.name", "Smortbox Agent");
    let author_email = resolve_git_ident(
        workspace,
        opts.author_email,
        "user.email",
        "agent@smortbox.local",
    );
    let timestamp = OffsetDateTime::now_utc().unix_timestamp();

    let normalized_message = if opts.message.ends_with('\n') {
        opts.message.to_owned()
    } else {
        format!("{}\n", opts.message)
    };

    let unsigned_payload = format_commit_object(
        &tree_sha,
        parent_sha.as_deref(),
        &author_name,
        &author_email,
        timestamp,
        None,
        &normalized_message,
    );
    let sig_result = signer.sign_commit_payload(unsigned_payload.as_bytes(), "git")?;
    let commit_object = format_commit_object(
        &tree_sha,
        parent_sha.as_deref(),
        &author_name,
        &author_email,
        timestamp,
        Some(&sig_result.signature),
        &normalized_message,
    );

    let commit_sha = run_git_with_stdin_stdout(
        workspace,
        &["hash-object", "-t", "commit", "-w", "--stdin"],
        commit_object.as_bytes(),
    )?
    .trim()
    .to_owned();

    advance_head_ref(workspace, parent_sha.as_deref(), &commit_sha, opts.message)?;
    let updated_branch = inspect_repo(workspace).map_or(info.branch, |i| i.branch);

    Ok(SignedGitCommit {
        commit_sha,
        branch: updated_branch,
        message: opts.message.to_owned(),
        signature: sig_result.signature,
        public_key_fingerprint: sig_result.fingerprint,
        public_key: sig_result.public_key,
        unsigned_payload,
        signed_on_host: true,
    })
}

/// Inspects Git working-tree diff state inside a live cloud sandbox via [`SandboxClient`].
///
/// If `remote_cwd` is not yet a Git repository, gracefully returns a clean [`GitDiffReport`].
///
/// # Errors
/// Returns [`GitError`] if sandbox communication fails.
pub fn inspect_sandbox_diff(
    client: &SandboxClient,
    sandbox_id: &str,
    remote_cwd: &str,
    fallback_branch: Option<&str>,
) -> Result<GitDiffReport, GitError> {
    let branch_res = sandbox_exec(client, sandbox_id, remote_cwd, "git rev-parse --abbrev-ref HEAD")?;
    let branch = if branch_res.exit_code == Some(0) && !branch_res.stdout.trim().is_empty() {
        branch_res.stdout.trim().to_owned()
    } else {
        let inside_res = sandbox_exec(
            client,
            sandbox_id,
            remote_cwd,
            "git rev-parse --is-inside-work-tree",
        )?;
        if inside_res.exit_code != Some(0) || inside_res.stdout.trim() != "true" {
            return Ok(GitDiffReport {
                branch: fallback_branch.map_or_else(|| "cloud".to_owned(), ToOwned::to_owned),
                head: String::new(),
                clean: true,
                files: Vec::new(),
                unified_diff: String::new(),
            });
        }
        let sym = sandbox_exec(client, sandbox_id, remote_cwd, "git symbolic-ref --short HEAD")?;
        if sym.exit_code == Some(0) && !sym.stdout.trim().is_empty() {
            sym.stdout.trim().to_owned()
        } else {
            "HEAD".to_owned()
        }
    };

    let head_res = sandbox_exec(client, sandbox_id, remote_cwd, "git rev-parse HEAD")?;
    let head = if head_res.exit_code == Some(0) {
        head_res.stdout.trim().to_owned()
    } else {
        String::new()
    };
    let has_head = !head.is_empty();

    let status_res = sandbox_exec(client, sandbox_id, remote_cwd, "git status --porcelain")?;
    let mut statuses = parse_porcelain_lines(&status_res.stdout);
    expand_sandbox_untracked_dirs(client, sandbox_id, remote_cwd, &mut statuses)?;

    let mut numstats = collect_sandbox_numstats(client, sandbox_id, remote_cwd, has_head)?;
    let mut unified_diff = collect_sandbox_unified_diff(client, sandbox_id, remote_cwd, has_head)?;
    if numstats.is_empty() && !unified_diff.trim().is_empty() {
        merge_unified_diff_counts(&mut numstats, &unified_diff);
    }

    let mut all_paths: BTreeSet<String> = BTreeSet::new();
    for path in statuses.keys() {
        all_paths.insert(path.clone());
    }
    for path in numstats.keys() {
        all_paths.insert(path.clone());
    }

    let mut files = Vec::with_capacity(all_paths.len());
    for path in all_paths {
        let status = statuses
            .get(&path)
            .cloned()
            .unwrap_or_else(|| "modified".to_owned());
        let (additions, deletions) = if status == "untracked" {
            let bytes = read_sandbox_workspace_file(client, sandbox_id, remote_cwd, &path);
            let (added, synth_diff) = synthesize_untracked_diff_from_bytes(&path, &bytes);
            if !synth_diff.is_empty() {
                if !unified_diff.is_empty() && !unified_diff.ends_with('\n') {
                    unified_diff.push('\n');
                }
                unified_diff.push_str(&synth_diff);
            }
            (added, 0)
        } else {
            numstats.get(&path).copied().unwrap_or((0, 0))
        };

        files.push(DiffFileStat {
            path,
            status,
            additions,
            deletions,
        });
    }

    let clean = files.is_empty() && unified_diff.trim().is_empty();
    Ok(GitDiffReport {
        branch,
        head,
        clean,
        files,
        unified_diff,
    })
}

/// Stages changes inside a live cloud sandbox, signs the raw Git commit object
/// exclusively on the host using [`CommitSigner::sign_payload`] (private keys
/// never enter the sandbox), writes the signed commit object via
/// `git hash-object -t commit -w --stdin`, and advances `HEAD` via `git update-ref`.
///
/// # Errors
/// Returns [`GitError`] if `remote_cwd` is not a Git repository, nothing is staged,
/// host signing fails, or sandbox Git execution fails.
pub fn create_sandbox_signed_commit(
    client: &SandboxClient,
    sandbox_id: &str,
    remote_cwd: &str,
    signer: &CommitSigner,
    opts: &SignedCommitOptions<'_>,
) -> Result<SignedGitCommit, GitError> {
    validate_commit_message(opts.message)?;
    ensure_sandbox_git_repo(client, sandbox_id, remote_cwd)?;

    let branch = resolve_sandbox_branch(client, sandbox_id, remote_cwd)?;
    let parent_res = sandbox_exec(client, sandbox_id, remote_cwd, "git rev-parse HEAD")?;
    let parent_sha = (parent_res.exit_code == Some(0) && !parent_res.stdout.trim().is_empty())
        .then(|| parent_res.stdout.trim().to_owned());

    stage_sandbox_commit_files(client, sandbox_id, remote_cwd, opts.paths)?;

    if !opts.allow_empty
        && !sandbox_has_staged_changes(client, sandbox_id, remote_cwd, parent_sha.is_some())?
    {
        return Err(GitError::NothingToCommit);
    }

    let tree_sha = sandbox_exec_ok(client, sandbox_id, remote_cwd, "git write-tree")?
        .trim()
        .to_owned();
    if tree_sha.is_empty() {
        return Err(GitError::CommandFailed {
            command: "git write-tree".to_owned(),
            stderr: "empty tree SHA returned by sandbox".to_owned(),
        });
    }

    let author_name = resolve_sandbox_git_ident(
        client,
        sandbox_id,
        remote_cwd,
        opts.author_name,
        "user.name",
        "Smortbox Agent",
    );
    let author_email = resolve_sandbox_git_ident(
        client,
        sandbox_id,
        remote_cwd,
        opts.author_email,
        "user.email",
        "agent@smortbox.local",
    );

    let (unsigned_payload, sig_result, commit_object) = build_host_signed_commit_object(
        signer,
        &tree_sha,
        parent_sha.as_deref(),
        &author_name,
        &author_email,
        opts.message,
    )?;

    let commit_sha = write_sandbox_commit_object(client, sandbox_id, remote_cwd, &commit_object)?;
    advance_sandbox_head_ref(
        client,
        sandbox_id,
        remote_cwd,
        parent_sha.as_deref(),
        &commit_sha,
        opts.message,
    )?;

    Ok(SignedGitCommit {
        commit_sha,
        branch,
        message: opts.message.to_owned(),
        signature: sig_result.signature,
        public_key_fingerprint: sig_result.fingerprint,
        public_key: sig_result.public_key,
        unsigned_payload,
        signed_on_host: true,
    })
}

fn validate_commit_message(message: &str) -> Result<(), GitError> {
    if message.trim().is_empty() {
        return Err(GitError::CommandFailed {
            command: "git commit".to_owned(),
            stderr: "commit message must not be empty".to_owned(),
        });
    }
    if message.contains('\0') {
        return Err(GitError::CommandFailed {
            command: "git commit".to_owned(),
            stderr: "commit message must not contain NUL bytes".to_owned(),
        });
    }
    Ok(())
}

fn ensure_sandbox_git_repo(
    client: &SandboxClient,
    sandbox_id: &str,
    remote_cwd: &str,
) -> Result<(), GitError> {
    let inside = sandbox_exec(
        client,
        sandbox_id,
        remote_cwd,
        "git rev-parse --is-inside-work-tree",
    )?;
    if inside.exit_code != Some(0) || inside.stdout.trim() != "true" {
        return Err(GitError::NotAGitRepo(format!(
            "sandbox {sandbox_id}:{remote_cwd}"
        )));
    }
    Ok(())
}

fn build_host_signed_commit_object(
    signer: &CommitSigner,
    tree_sha: &str,
    parent_sha: Option<&str>,
    author_name: &str,
    author_email: &str,
    message: &str,
) -> Result<(String, crate::signing::SignedCommitPayload, String), GitError> {
    let timestamp = OffsetDateTime::now_utc().unix_timestamp();
    let normalized_message = if message.ends_with('\n') {
        message.to_owned()
    } else {
        format!("{message}\n")
    };
    let unsigned_payload = format_commit_object(
        tree_sha,
        parent_sha,
        author_name,
        author_email,
        timestamp,
        None,
        &normalized_message,
    );
    // Private Ed25519 signing key stays strictly on the host.
    let sig_result = signer.sign_payload(unsigned_payload.as_bytes(), "git")?;
    let commit_object = format_commit_object(
        tree_sha,
        parent_sha,
        author_name,
        author_email,
        timestamp,
        Some(&sig_result.signature),
        &normalized_message,
    );
    Ok((unsigned_payload, sig_result, commit_object))
}

fn write_sandbox_commit_object(
    client: &SandboxClient,
    sandbox_id: &str,
    remote_cwd: &str,
    commit_object: &str,
) -> Result<String, GitError> {
    let hash_cmd = format!(
        "printf '%s' {} | git hash-object -t commit -w --stdin",
        shell_single_quote(commit_object)
    );
    let commit_sha = sandbox_exec_ok(client, sandbox_id, remote_cwd, &hash_cmd)?
        .trim()
        .to_owned();
    if commit_sha.is_empty() {
        return Err(GitError::CommandFailed {
            command: "git hash-object -t commit -w --stdin".to_owned(),
            stderr: "empty commit SHA returned by sandbox".to_owned(),
        });
    }
    Ok(commit_sha)
}

fn sandbox_exec(
    client: &SandboxClient,
    sandbox_id: &str,
    remote_cwd: &str,
    command: &str,
) -> Result<ExecResult, GitError> {
    Ok(client.exec(sandbox_id, command, Some(remote_cwd), true)?)
}

fn sandbox_exec_ok(
    client: &SandboxClient,
    sandbox_id: &str,
    remote_cwd: &str,
    command: &str,
) -> Result<String, GitError> {
    let res = sandbox_exec(client, sandbox_id, remote_cwd, command)?;
    if res.exit_code == Some(0) && !res.timed_out {
        Ok(res.stdout)
    } else {
        Err(GitError::CommandFailed {
            command: command.to_owned(),
            stderr: if res.stderr.trim().is_empty() {
                res.stdout.trim().to_owned()
            } else {
                res.stderr.trim().to_owned()
            },
        })
    }
}

fn resolve_sandbox_branch(
    client: &SandboxClient,
    sandbox_id: &str,
    remote_cwd: &str,
) -> Result<String, GitError> {
    let br = sandbox_exec(client, sandbox_id, remote_cwd, "git rev-parse --abbrev-ref HEAD")?;
    if br.exit_code == Some(0) && !br.stdout.trim().is_empty() {
        return Ok(br.stdout.trim().to_owned());
    }
    let sym = sandbox_exec(client, sandbox_id, remote_cwd, "git symbolic-ref --short HEAD")?;
    if sym.exit_code == Some(0) && !sym.stdout.trim().is_empty() {
        return Ok(sym.stdout.trim().to_owned());
    }
    Ok("HEAD".to_owned())
}

fn stage_sandbox_commit_files(
    client: &SandboxClient,
    sandbox_id: &str,
    remote_cwd: &str,
    paths: Option<&[String]>,
) -> Result<(), GitError> {
    if let Some(paths) = paths
        && !paths.is_empty()
    {
        let mut cmd = String::from("git add --");
        for p in paths {
            validate_relative_path(p)?;
            cmd.push(' ');
            cmd.push_str(&shell_single_quote(p));
        }
        let _ = sandbox_exec_ok(client, sandbox_id, remote_cwd, &cmd)?;
    } else {
        let _ = sandbox_exec_ok(client, sandbox_id, remote_cwd, "git add -A")?;
    }
    Ok(())
}

fn sandbox_has_staged_changes(
    client: &SandboxClient,
    sandbox_id: &str,
    remote_cwd: &str,
    has_head: bool,
) -> Result<bool, GitError> {
    if has_head {
        let res = sandbox_exec(client, sandbox_id, remote_cwd, "git diff --cached --quiet")?;
        Ok(res.exit_code != Some(0))
    } else {
        let res = sandbox_exec_ok(client, sandbox_id, remote_cwd, "git ls-files --cached")?;
        Ok(!res.trim().is_empty())
    }
}

fn resolve_sandbox_git_ident(
    client: &SandboxClient,
    sandbox_id: &str,
    remote_cwd: &str,
    override_val: Option<&str>,
    config_key: &str,
    fallback: &str,
) -> String {
    let raw = override_val
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| {
            let cmd = format!("git config --get {config_key}");
            sandbox_exec(client, sandbox_id, remote_cwd, &cmd)
                .ok()
                .filter(|r| r.exit_code == Some(0))
                .map(|r| r.stdout.trim().to_owned())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| fallback.to_owned());
    sanitize_git_ident(&raw)
}

fn advance_sandbox_head_ref(
    client: &SandboxClient,
    sandbox_id: &str,
    remote_cwd: &str,
    parent_sha: Option<&str>,
    commit_sha: &str,
    message: &str,
) -> Result<(), GitError> {
    let first_line = message.lines().next().map_or("signed commit", str::trim);
    let reflog_msg = format!("commit: {first_line}");
    let cmd = if let Some(parent) = parent_sha {
        format!(
            "git update-ref -m {} HEAD {} {}",
            shell_single_quote(&reflog_msg),
            shell_single_quote(commit_sha),
            shell_single_quote(parent),
        )
    } else {
        format!(
            "git update-ref -m {} HEAD {}",
            shell_single_quote(&reflog_msg),
            shell_single_quote(commit_sha),
        )
    };
    let _ = sandbox_exec_ok(client, sandbox_id, remote_cwd, &cmd)?;
    Ok(())
}

fn parse_porcelain_lines(output: &str) -> BTreeMap<String, String> {
    let mut statuses = BTreeMap::new();
    for line in output.lines() {
        if line.len() < 4 {
            continue;
        }
        let bytes = line.as_bytes();
        let x = bytes[0];
        let y = bytes[1];
        let raw_path = &line[3..];
        let path_part = if matches!(x, b'R' | b'C') || matches!(y, b'R' | b'C') {
            raw_path
                .split_once(" -> ")
                .map_or(raw_path, |(_, new_path)| new_path)
        } else {
            raw_path
        };
        let path = unquote_git_path(path_part.trim());
        if path.is_empty() {
            continue;
        }
        let status = match (x, y) {
            (b'?', b'?') => "untracked",
            (b'A', _) | (_, b'A') => "added",
            (b'D', _) | (_, b'D') => "deleted",
            (b'R', _) | (_, b'R') => "renamed",
            (b'C', _) | (_, b'C') => "copied",
            _ => "modified",
        };
        statuses.insert(path, status.to_owned());
    }
    statuses
}

fn unquote_git_path(raw: &str) -> String {
    if raw.len() >= 2 && raw.starts_with('"') && raw.ends_with('"') {
        raw[1..raw.len() - 1]
            .replace("\\\"", "\"")
            .replace("\\\\", "\\")
    } else {
        raw.to_owned()
    }
}

fn expand_sandbox_untracked_dirs(
    client: &SandboxClient,
    sandbox_id: &str,
    remote_cwd: &str,
    statuses: &mut BTreeMap<String, String>,
) -> Result<(), GitError> {
    let has_dir_entry = statuses
        .iter()
        .any(|(path, status)| status == "untracked" && path.ends_with('/'));
    if !has_dir_entry {
        return Ok(());
    }
    let res = sandbox_exec(
        client,
        sandbox_id,
        remote_cwd,
        "git ls-files --others --exclude-standard",
    )?;
    if res.exit_code != Some(0) {
        return Ok(());
    }
    statuses.retain(|path, status| !(status == "untracked" && path.ends_with('/')));
    for line in res.stdout.lines() {
        let trimmed = unquote_git_path(line.trim());
        if !trimmed.is_empty() {
            statuses.insert(trimmed, "untracked".to_owned());
        }
    }
    Ok(())
}

fn collect_sandbox_numstats(
    client: &SandboxClient,
    sandbox_id: &str,
    remote_cwd: &str,
    has_head: bool,
) -> Result<BTreeMap<String, (u32, u32)>, GitError> {
    let mut stats = BTreeMap::new();
    if has_head {
        let res = sandbox_exec(client, sandbox_id, remote_cwd, "git diff HEAD --numstat")?;
        if res.exit_code == Some(0) {
            merge_numstat_output(&mut stats, &res.stdout);
        }
    } else {
        let cached = sandbox_exec(
            client,
            sandbox_id,
            remote_cwd,
            "git diff --cached --numstat",
        )?;
        let unstaged = sandbox_exec(client, sandbox_id, remote_cwd, "git diff --numstat")?;
        if cached.exit_code == Some(0) {
            merge_numstat_output(&mut stats, &cached.stdout);
        }
        if unstaged.exit_code == Some(0) {
            merge_numstat_output(&mut stats, &unstaged.stdout);
        }
    }
    Ok(stats)
}

fn collect_sandbox_unified_diff(
    client: &SandboxClient,
    sandbox_id: &str,
    remote_cwd: &str,
    has_head: bool,
) -> Result<String, GitError> {
    if has_head {
        let res = sandbox_exec(client, sandbox_id, remote_cwd, "git diff HEAD")?;
        if res.exit_code == Some(0) {
            return Ok(res.stdout);
        }
        let fallback = sandbox_exec(client, sandbox_id, remote_cwd, "git diff")?;
        return Ok(fallback.stdout);
    }

    let cached = sandbox_exec(client, sandbox_id, remote_cwd, "git diff --cached")?;
    let unstaged = sandbox_exec(client, sandbox_id, remote_cwd, "git diff")?;
    let mut combined = if cached.exit_code == Some(0) {
        cached.stdout
    } else {
        String::new()
    };
    if unstaged.exit_code == Some(0) && !unstaged.stdout.is_empty() {
        if !combined.is_empty() && !combined.ends_with('\n') {
            combined.push('\n');
        }
        combined.push_str(&unstaged.stdout);
    }
    Ok(combined)
}

fn merge_unified_diff_counts(stats: &mut BTreeMap<String, (u32, u32)>, unified_diff: &str) {
    let mut current_path: Option<String> = None;
    for line in unified_diff.lines() {
        if let Some(rest) = line.strip_prefix("diff --git ") {
            current_path = rest
                .split_whitespace()
                .nth(1)
                .map(|p| p.strip_prefix("b/").unwrap_or(p).to_owned());
            continue;
        }
        if line.starts_with("+++ ") || line.starts_with("--- ") {
            continue;
        }
        if let Some(ref path) = current_path {
            if line.starts_with('+') {
                let entry = stats.entry(path.clone()).or_insert((0, 0));
                entry.0 = entry.0.saturating_add(1);
            } else if line.starts_with('-') {
                let entry = stats.entry(path.clone()).or_insert((0, 0));
                entry.1 = entry.1.saturating_add(1);
            }
        }
    }
}

fn read_sandbox_workspace_file(
    client: &SandboxClient,
    sandbox_id: &str,
    remote_cwd: &str,
    rel_path: &str,
) -> Vec<u8> {
    let remote_path = format!("{}/{}", remote_cwd.trim_end_matches('/'), rel_path);
    if let Ok(bytes) = client.read_file(sandbox_id, &remote_path) {
        return bytes;
    }
    let cmd = format!("cat -- {}", shell_single_quote(rel_path));
    sandbox_exec(client, sandbox_id, remote_cwd, &cmd)
        .ok()
        .filter(|r| r.exit_code == Some(0))
        .map_or_else(Vec::new, |r| r.stdout.into_bytes())
}

fn shell_single_quote(raw: &str) -> String {
    let escaped = raw.replace('\'', "'\\''");
    format!("'{escaped}'")
}

fn stage_commit_files(workspace: &Path, paths: Option<&[String]>) -> Result<(), GitError> {
    if let Some(paths) = paths
        && !paths.is_empty()
    {
        for p in paths {
            validate_relative_path(p)?;
        }
        let mut add_args: Vec<&str> = Vec::with_capacity(paths.len() + 2);
        add_args.push("add");
        add_args.push("--");
        for p in paths {
            add_args.push(p.as_str());
        }
        let _ = run_git_stdout(workspace, &add_args)?;
    } else {
        let _ = run_git_stdout(workspace, &["add", "-A"])?;
    }
    Ok(())
}

fn resolve_git_ident(
    workspace: &Path,
    override_val: Option<&str>,
    config_key: &str,
    fallback: &str,
) -> String {
    let raw = override_val
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| git_config_value(workspace, config_key))
        .unwrap_or_else(|| fallback.to_owned());
    sanitize_git_ident(&raw)
}

fn format_commit_object(
    tree_sha: &str,
    parent_sha: Option<&str>,
    author_name: &str,
    author_email: &str,
    timestamp: i64,
    signature: Option<&str>,
    normalized_message: &str,
) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "tree {tree_sha}");
    if let Some(parent) = parent_sha {
        let _ = writeln!(out, "parent {parent}");
    }
    let _ = writeln!(out, "author {author_name} <{author_email}> {timestamp} +0000");
    let _ = writeln!(
        out,
        "committer {author_name} <{author_email}> {timestamp} +0000"
    );
    if let Some(sig) = signature {
        let sig_trimmed = sig.trim_end_matches('\n');
        for (idx, line) in sig_trimmed.lines().enumerate() {
            if idx == 0 {
                let _ = writeln!(out, "gpgsig {line}");
            } else {
                let _ = writeln!(out, " {line}");
            }
        }
    }
    out.push('\n');
    out.push_str(normalized_message);
    out
}

fn advance_head_ref(
    workspace: &Path,
    parent_sha: Option<&str>,
    commit_sha: &str,
    message: &str,
) -> Result<(), GitError> {
    let first_line = message.lines().next().map_or("signed commit", str::trim);
    let reflog_msg = format!("commit: {first_line}");
    if let Some(parent) = parent_sha {
        let _ = run_git_stdout(
            workspace,
            &["update-ref", "-m", &reflog_msg, "HEAD", commit_sha, parent],
        )?;
    } else {
        let _ = run_git_stdout(
            workspace,
            &["update-ref", "-m", &reflog_msg, "HEAD", commit_sha],
        )?;
    }
    Ok(())
}

fn parse_porcelain_statuses(workspace: &Path) -> Result<BTreeMap<String, String>, GitError> {
    let raw = run_git_bytes(workspace, &["status", "--porcelain", "-z", "-uall"])?;
    let mut statuses = BTreeMap::new();
    let entries: Vec<&[u8]> = raw.split(|b| *b == 0).collect();
    let mut idx = 0;

    while idx < entries.len() {
        let entry = entries[idx];
        idx += 1;
        if entry.len() < 4 {
            continue;
        }
        let x = entry[0];
        let y = entry[1];
        let path = String::from_utf8(entry[3..].to_vec())
            .map_err(|e| GitError::Decode(format!("non-UTF-8 porcelain path: {e}")))?;

        let status = match (x, y) {
            (b'?', b'?') => "untracked",
            (b'A', _) | (_, b'A') => "added",
            (b'D', _) | (_, b'D') => "deleted",
            (b'R', _) | (_, b'R') => {
                // Skip original path entry emitted immediately after renamed target.
                idx += 1;
                "renamed"
            }
            (b'C', _) | (_, b'C') => {
                idx += 1;
                "copied"
            }
            _ => "modified",
        };
        statuses.insert(path, status.to_owned());
    }

    Ok(statuses)
}

fn collect_diff_numstats(
    workspace: &Path,
    has_head: bool,
) -> Result<BTreeMap<String, (u32, u32)>, GitError> {
    let mut stats = BTreeMap::new();
    if has_head {
        let out = run_git_stdout(workspace, &["diff", "HEAD", "--numstat"])?;
        merge_numstat_output(&mut stats, &out);
    } else {
        let cached = run_git_stdout(workspace, &["diff", "--cached", "--numstat"])?;
        let unstaged = run_git_stdout(workspace, &["diff", "--numstat"])?;
        merge_numstat_output(&mut stats, &cached);
        merge_numstat_output(&mut stats, &unstaged);
    }
    Ok(stats)
}

fn merge_numstat_output(stats: &mut BTreeMap<String, (u32, u32)>, output: &str) {
    for line in output.lines() {
        let mut parts = line.splitn(3, '\t');
        let (Some(add_raw), Some(del_raw), Some(path)) = (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        let add = add_raw.parse::<u32>().unwrap_or(0);
        let del = del_raw.parse::<u32>().unwrap_or(0);
        let entry = stats.entry(path.to_owned()).or_insert((0, 0));
        entry.0 = entry.0.saturating_add(add);
        entry.1 = entry.1.saturating_add(del);
    }
}

fn collect_tracked_unified_diff(workspace: &Path, has_head: bool) -> Result<String, GitError> {
    if has_head {
        run_git_stdout(workspace, &["diff", "HEAD"])
    } else {
        let mut combined = run_git_stdout(workspace, &["diff", "--cached"])?;
        let unstaged = run_git_stdout(workspace, &["diff"])?;
        if !unstaged.is_empty() {
            if !combined.is_empty() && !combined.ends_with('\n') {
                combined.push('\n');
            }
            combined.push_str(&unstaged);
        }
        Ok(combined)
    }
}

fn synthesize_untracked_diff(rel_path: &str, abs_path: &Path) -> Result<(u32, String), GitError> {
    if !abs_path.is_file() {
        return Ok((0, String::new()));
    }
    let bytes = fs::read(abs_path)?;
    Ok(synthesize_untracked_diff_from_bytes(rel_path, &bytes))
}

fn synthesize_untracked_diff_from_bytes(rel_path: &str, bytes: &[u8]) -> (u32, String) {
    let Ok(text) = std::str::from_utf8(bytes) else {
        let diff = format!(
            "diff --git a/{rel_path} b/{rel_path}\nnew file mode 100644\nBinary files /dev/null and b/{rel_path} differ\n"
        );
        return (0, diff);
    };

    let lines: Vec<&str> = text.lines().collect();
    let count = u32::try_from(lines.len()).unwrap_or(u32::MAX);
    let mut diff = String::new();
    let _ = writeln!(diff, "diff --git a/{rel_path} b/{rel_path}");
    let _ = writeln!(diff, "new file mode 100644");
    let _ = writeln!(diff, "--- /dev/null");
    let _ = writeln!(diff, "+++ b/{rel_path}");
    if count > 0 {
        let _ = writeln!(diff, "@@ -0,0 +1,{count} @@");
        for line in lines {
            let _ = writeln!(diff, "+{line}");
        }
    }
    (count, diff)
}

fn has_staged_changes(workspace: &Path, has_head: bool) -> Result<bool, GitError> {
    if has_head {
        let status = Command::new("git")
            .arg("-C")
            .arg(workspace)
            .args(["diff", "--cached", "--quiet"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()?;
        Ok(!status.success())
    } else {
        let cached = run_git_stdout(workspace, &["ls-files", "--cached"])?;
        Ok(!cached.trim().is_empty())
    }
}

fn git_config_value(workspace: &Path, key: &str) -> Option<String> {
    run_git_stdout(workspace, &["config", "--get", key])
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

fn sanitize_git_ident(raw: &str) -> String {
    raw.chars()
        .filter(|c| !matches!(c, '\n' | '\r' | '<' | '>'))
        .collect::<String>()
        .trim()
        .to_owned()
}

fn run_git_with_stdin(cwd: &Path, args: &[&str], stdin_bytes: &[u8]) -> Result<(), GitError> {
    let _ = run_git_with_stdin_stdout(cwd, args, stdin_bytes)?;
    Ok(())
}

fn run_git_with_stdin_stdout(
    cwd: &Path,
    args: &[&str],
    stdin_bytes: &[u8],
) -> Result<String, GitError> {
    let mut child = Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(stdin_bytes)?;
    }

    let output = child.wait_with_output()?;
    if output.status.success() {
        String::from_utf8(output.stdout)
            .map_err(|e| GitError::Decode(format!("git output was not valid UTF-8: {e}")))
    } else {
        Err(GitError::CommandFailed {
            command: format!("git {}", args.join(" ")),
            stderr: String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        })
    }
}

#[cfg(unix)]
fn is_executable(path: &Path) -> Result<bool, std::io::Error> {
    use std::os::unix::fs::PermissionsExt as _;
    let mode = fs::metadata(path)?.permissions().mode();
    Ok((mode & 0o111) != 0)
}

#[cfg(not(unix))]
fn is_executable(_path: &Path) -> Result<bool, std::io::Error> {
    Ok(false)
}

#[cfg(unix)]
fn set_executable(path: &Path) -> Result<(), std::io::Error> {
    use std::os::unix::fs::PermissionsExt as _;
    let mut perms = fs::metadata(path)?.permissions();
    perms.set_mode(perms.mode() | 0o755);
    fs::set_permissions(path, perms)
}

#[cfg(not(unix))]
fn set_executable(_path: &Path) -> Result<(), std::io::Error> {
    Ok(())
}
