#![forbid(unsafe_code)]
#![allow(unknown_lints, clippy::assert_is_empty)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::net::SocketAddr;
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::extract::{Path as AxumPath, Query as AxumQuery, State as AxumState};
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use axum::routing::{get, post};
use axum::{Json, Router};
use http_body_util::BodyExt as _;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use smortbox_runner::api::{
    AppState, AutomationRunResponse, CommitThreadResponse, FileContentResponse, ForkThreadResponse,
    GitVerifyResponse, ListCheckpointsResponse, ListFilesResponse, PromptResponse,
    ResolveApprovalResponse, RestoreCheckpointResponse, RunnerConfig, SideChatResponse,
    SwarmResponse, TeleportResponse, ThreadBrowseResponse, ThreadCommitResult, ThreadDiff,
    ThreadDiffResponse, ThreadExecResponse, ThreadExportJson, router, spawn_automation_scheduler,
};
use smortbox_runner::guard::{ComputerAccess, GuardDecision, GuardVerdict};
use smortbox_runner::harness::{HarnessDescriptor, HarnessKind};
use smortbox_runner::sandbox_client::{
    ExecResult, SandboxClient, SandboxFileEntry, SandboxInfo, SandboxSnapshotInfo,
};
use smortbox_runner::signing::{CommitSigner, PublicKeyInfo, SignedCommitPayload};
use smortbox_runner::store::{
    ApprovalRecord, ApprovalStatus, AutomationRecord, AutomationRunRecord, AutomationRunStatus,
    AutomationTrigger, ByosCredentialRecord, CheckpointKind, CheckpointRecord, EffortLevel,
    EnvironmentRecord, ExecutionMode, ThreadRecord, ThreadSearchHit, ThreadState,
};
use smortbox_runner::teleport::SleepPrepReport;
use tempfile::TempDir;
use tower::ServiceExt as _;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

fn init_temp_git_repo(dir: &Path) -> TestResult<String> {
    run_git(dir, &["init", "-b", "main"])?;
    run_git(dir, &["config", "user.name", "Smortbox Tester"])?;
    run_git(dir, &["config", "user.email", "tester@smortbox.local"])?;

    fs::write(dir.join("README.md"), "# Smortbox Demo\nline two\n")?;
    fs::create_dir_all(dir.join("src"))?;
    fs::write(dir.join("src/lib.rs"), "pub fn answer() -> u32 { 41 }\n")?;

    run_git(dir, &["add", "."])?;
    run_git(dir, &["commit", "-m", "initial commit"])?;

    let sha = run_git(dir, &["rev-parse", "HEAD"])?;
    Ok(sha.trim().to_owned())
}

fn run_git(dir: &Path, args: &[&str]) -> TestResult<String> {
    let out = Command::new("git").arg("-C").arg(dir).args(args).output()?;
    if !out.status.success() {
        return Err(format!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr)
        )
        .into());
    }
    Ok(String::from_utf8(out.stdout)?)
}

fn build_test_app(
    tmp: &TempDir,
    default_workspace: &Path,
    simulate_external: bool,
) -> TestResult<axum::Router> {
    let mut cfg = RunnerConfig::new(
        tmp.path().join("runner.sqlite"),
        default_workspace.to_path_buf(),
    );
    cfg.worktrees_dir = tmp.path().join("worktrees");
    cfg.signing_key_path = Some(tmp.path().join("host-signing.pkcs8"));
    cfg.sandbox_auth_dir = tmp.path().join("sandbox-auth");
    cfg.simulate_external_harnesses = simulate_external;
    let state = AppState::from_config(&cfg)?;
    Ok(router(state))
}

async fn send_json<T: DeserializeOwned>(
    app: &axum::Router,
    method: Method,
    uri: &str,
    body: Option<Value>,
    expected_status: StatusCode,
) -> TestResult<T> {
    let mut builder = Request::builder().method(method).uri(uri);
    let req_body = if let Some(val) = body {
        builder = builder.header(header::CONTENT_TYPE, "application/json");
        Body::from(serde_json::to_vec(&val)?)
    } else {
        Body::empty()
    };

    let response = app.clone().oneshot(builder.body(req_body)?).await?;
    let status = response.status();
    let bytes = response.into_body().collect().await?.to_bytes();
    assert_eq!(
        status,
        expected_status,
        "unexpected status for {uri}: {}",
        String::from_utf8_lossy(&bytes)
    );
    Ok(serde_json::from_slice(&bytes)?)
}

async fn fetch_sse_text(app: &axum::Router, uri: &str) -> TestResult<String> {
    let req = Request::builder()
        .method(Method::GET)
        .uri(uri)
        .header(header::ACCEPT, "text/event-stream")
        .body(Body::empty())?;
    let resp = app.clone().oneshot(req).await?;
    assert_eq!(resp.status(), StatusCode::OK);
    let content_type = resp
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    assert!(content_type.contains("text/event-stream"));
    let bytes = resp.into_body().collect().await?.to_bytes();
    Ok(String::from_utf8(bytes.to_vec())?)
}

#[tokio::test]
async fn local_and_git_worktree_thread_lifecycle_and_sse() -> TestResult {
    let tmp = TempDir::new()?;
    let repo_dir = tmp.path().join("repo");
    fs::create_dir_all(&repo_dir)?;
    let _base_sha = init_temp_git_repo(&repo_dir)?;
    let app = build_test_app(&tmp, &repo_dir, false)?;

    let health: Value = send_json(&app, Method::GET, "/healthz", None, StatusCode::OK).await?;
    assert_eq!(health["status"], "ok");
    let harnesses: Vec<HarnessDescriptor> =
        send_json(&app, Method::GET, "/v1/harnesses", None, StatusCode::OK).await?;
    assert_eq!(harnesses.len(), 8);
    assert!(harnesses.iter().any(|h| h.kind == HarnessKind::Mock && h.available));

    // Local thread creation & prompt execution.
    let local_thread: ThreadRecord = send_json(
        &app,
        Method::POST,
        "/v1/threads",
        Some(json!({
            "title": "Local exploration",
            "harness": "mock",
            "mode": "local",
            "effort": "high",
            "workspace_path": repo_dir
        })),
        StatusCode::CREATED,
    )
    .await?;
    assert_eq!(local_thread.mode, ExecutionMode::Local);
    assert_eq!(local_thread.git_branch.as_deref(), Some("main"));

    let local_prompt: PromptResponse = send_json(
        &app,
        Method::POST,
        &format!("/v1/threads/{}/prompts", local_thread.id),
        Some(json!({ "prompt": "Summarize repository structure" })),
        StatusCode::OK,
    )
    .await?;
    assert!(!local_prompt.guard_blocked);
    assert!(local_prompt.thread.native_session_id.is_some());
    assert!(local_prompt.events.iter().any(|e| e.kind == "assistant.delta"));

    // Real Git worktree thread creation, isolated file edit, SSE replay, and cleanup on close.
    let wt_thread: ThreadRecord = send_json(
        &app,
        Method::POST,
        "/v1/threads",
        Some(json!({
            "title": "Isolated worktree fix",
            "harness": "mock",
            "mode": "worktree",
            "workspace_path": repo_dir,
            "computer_access": "full"
        })),
        StatusCode::CREATED,
    )
    .await?;
    assert_eq!(wt_thread.mode, ExecutionMode::Worktree);
    assert_ne!(Path::new(&wt_thread.workspace_path), repo_dir.as_path());
    assert!(
        wt_thread
            .git_branch
            .as_deref()
            .is_some_and(|b| b.starts_with("smortbox/"))
    );

    let edit_resp: PromptResponse = send_json(
        &app,
        Method::POST,
        &format!("/v1/threads/{}/prompts", wt_thread.id),
        Some(json!({ "prompt": "EDIT_FILE:src/lib.rs:pub fn answer() -> u32 { 42 }\n" })),
        StatusCode::OK,
    )
    .await?;
    assert!(edit_resp.events.iter().any(|e| e.kind == "file.edited"));
    assert_eq!(
        fs::read_to_string(Path::new(&wt_thread.workspace_path).join("src/lib.rs"))?,
        "pub fn answer() -> u32 { 42 }"
    );
    assert_eq!(
        fs::read_to_string(repo_dir.join("src/lib.rs"))?,
        "pub fn answer() -> u32 { 41 }\n"
    );

    let sse_text = fetch_sse_text(&app, &format!("/v1/threads/{}/events", wt_thread.id)).await?;
    assert!(sse_text.contains("event: file.edited"));
    assert!(sse_text.contains("event: turn.completed"));

    let closed: ThreadRecord = send_json(
        &app,
        Method::POST,
        &format!("/v1/threads/{}/close", wt_thread.id),
        None,
        StatusCode::OK,
    )
    .await?;
    assert_eq!(closed.state, ThreadState::Closed);
    assert!(!Path::new(&wt_thread.workspace_path).exists());
    Ok(())
}

fn prepare_dirty_teleport_repos(tmp: &TempDir) -> TestResult<(std::path::PathBuf, std::path::PathBuf)> {
    let source_repo = tmp.path().join("local-repo");
    fs::create_dir_all(&source_repo)?;
    let _base_sha = init_temp_git_repo(&source_repo)?;

    let cloud_repo = tmp.path().join("cloud-repo");
    run_git(
        tmp.path(),
        &[
            "clone",
            &source_repo.to_string_lossy(),
            &cloud_repo.to_string_lossy(),
        ],
    )?;

    run_git(&source_repo, &["checkout", "-b", "feat/live-teleport"])?;
    fs::write(
        source_repo.join("README.md"),
        "# Smortbox Demo\nline two\nstaged teleport change\n",
    )?;
    run_git(&source_repo, &["add", "README.md"])?;
    fs::write(source_repo.join("src/lib.rs"), "pub fn answer() -> u32 { 99 }\n")?;
    fs::create_dir_all(source_repo.join("notes"))?;
    fs::write(
        source_repo.join("notes/plan.txt"),
        "survive local -> cloud teleport!\n",
    )?;
    Ok((source_repo, cloud_repo))
}

#[tokio::test]
async fn live_teleport_roundtrip_preserves_history_and_working_tree() -> TestResult {
    let tmp = TempDir::new()?;
    let (source_repo, cloud_repo) = prepare_dirty_teleport_repos(&tmp)?;
    let app = build_test_app(&tmp, &source_repo, false)?;

    let src_thread: ThreadRecord = send_json(
        &app,
        Method::POST,
        "/v1/threads",
        Some(json!({
            "title": "Teleport feature session",
            "harness": "mock",
            "mode": "local",
            "model": "claude-opus-4-6",
            "effort": "max",
            "workspace_path": source_repo,
            "computer_access": "full"
        })),
        StatusCode::CREATED,
    )
    .await?;

    let turn: PromptResponse = send_json(
        &app,
        Method::POST,
        &format!("/v1/threads/{}/prompts", src_thread.id),
        Some(json!({ "prompt": "Prepare patch for cloud handoff" })),
        StatusCode::OK,
    )
    .await?;
    let expected_native_sid = turn.thread.native_session_id.clone();

    let tp: TeleportResponse = send_json(
        &app,
        Method::POST,
        &format!("/v1/threads/{}/teleport", src_thread.id),
        Some(json!({
            "target_mode": "cloud",
            "target_workspace_path": cloud_repo,
            "target_sandbox_id": "sbx-cloud-01"
        })),
        StatusCode::OK,
    )
    .await?;

    assert_eq!(tp.bundle.thread.state, ThreadState::Teleported);
    let patch = tp
        .bundle
        .workspace_patch
        .as_ref()
        .ok_or("expected workspace patch")?;
    assert_eq!(patch.branch, "feat/live-teleport");
    assert_eq!(patch.untracked_files.len(), 1);

    let cloud_thread = tp.target_thread.ok_or("expected target_thread")?;
    assert_eq!(cloud_thread.mode, ExecutionMode::Cloud);
    assert_eq!(cloud_thread.model, "claude-opus-4-6");
    assert_eq!(cloud_thread.effort.as_str(), "max");
    assert_eq!(cloud_thread.native_session_id, expected_native_sid);
    assert_eq!(cloud_thread.git_branch.as_deref(), Some("feat/live-teleport"));

    // Verify exact modified + untracked working tree files survived Teleport.
    assert_eq!(
        fs::read_to_string(cloud_repo.join("README.md"))?,
        "# Smortbox Demo\nline two\nstaged teleport change\n"
    );
    assert_eq!(
        fs::read_to_string(cloud_repo.join("src/lib.rs"))?,
        "pub fn answer() -> u32 { 99 }\n"
    );
    assert_eq!(
        fs::read_to_string(cloud_repo.join("notes/plan.txt"))?,
        "survive local -> cloud teleport!\n"
    );
    assert_eq!(
        run_git(&cloud_repo, &["rev-parse", "--abbrev-ref", "HEAD"])?.trim(),
        "feat/live-teleport"
    );

    // Verify chat event history survived Teleport in SQLite.
    let cloud_events_val: Value = send_json(
        &app,
        Method::GET,
        &format!("/v1/threads/{}/events", cloud_thread.id),
        None,
        StatusCode::OK,
    )
    .await?;
    let cloud_events = cloud_events_val["events"]
        .as_array()
        .ok_or("events array")?;
    assert!(cloud_events.iter().any(|e| {
        e["kind"] == "user.prompt"
            && e["payload_json"]
                .as_str()
                .is_some_and(|p| p.contains("Prepare patch for cloud handoff"))
    }));
    assert!(cloud_events.iter().any(|e| e["kind"] == "teleport.imported"));
    Ok(())
}

#[tokio::test]
async fn prepare_sleep_wipes_transient_byos_credentials() -> TestResult {
    let tmp = TempDir::new()?;
    let ws = tmp.path().join("ws");
    fs::create_dir_all(&ws)?;
    let app = build_test_app(&tmp, &ws, false)?;

    let thread: ThreadRecord = send_json(
        &app,
        Method::POST,
        "/v1/threads",
        Some(json!({ "title": "Cloud worker", "harness": "mock", "mode": "cloud" })),
        StatusCode::CREATED,
    )
    .await?;

    let sandbox_auth = tmp.path().join("tmpfs-auth");
    fs::create_dir_all(sandbox_auth.join(".claude"))?;
    fs::create_dir_all(sandbox_auth.join(".codex"))?;
    fs::write(
        sandbox_auth.join(".claude/.credentials.json"),
        r#"{"accessToken":"ephemeral-secret"}"#,
    )?;
    fs::write(
        sandbox_auth.join(".codex/auth.json"),
        r#"{"token":"ephemeral-codex"}"#,
    )?;

    let report: SleepPrepReport = send_json(
        &app,
        Method::POST,
        &format!("/v1/threads/{}/prepare-sleep", thread.id),
        Some(json!({ "auth_dir": sandbox_auth })),
        StatusCode::OK,
    )
    .await?;
    assert_eq!(report.state, ThreadState::Paused);
    assert_eq!(report.wiped_count, 2);
    assert!(!sandbox_auth.join(".claude/.credentials.json").exists());
    assert!(!sandbox_auth.join(".codex/auth.json").exists());
    Ok(())
}

#[tokio::test]
async fn side_chat_branching_shares_history_without_polluting_parent() -> TestResult {
    let tmp = TempDir::new()?;
    let repo_dir = tmp.path().join("repo");
    fs::create_dir_all(&repo_dir)?;
    let _sha = init_temp_git_repo(&repo_dir)?;
    let app = build_test_app(&tmp, &repo_dir, true)?;

    let parent: ThreadRecord = send_json(
        &app,
        Method::POST,
        "/v1/threads",
        Some(json!({
            "title": "Main architecture thread",
            "harness": "mock",
            "mode": "local",
            "workspace_path": repo_dir
        })),
        StatusCode::CREATED,
    )
    .await?;

    let _parent_turn: PromptResponse = send_json(
        &app,
        Method::POST,
        &format!("/v1/threads/{}/prompts", parent.id),
        Some(json!({ "prompt": "Design the storage schema" })),
        StatusCode::OK,
    )
    .await?;

    let side: SideChatResponse = send_json(
        &app,
        Method::POST,
        &format!("/v1/threads/{}/side-chat", parent.id),
        Some(json!({
            "title": "Quick tangent on WAL mode",
            "prompt": "Explain SQLite WAL durability trade-offs"
        })),
        StatusCode::CREATED,
    )
    .await?;
    assert!(side.thread.is_side_chat);
    assert_eq!(side.thread.parent_thread_id.as_deref(), Some(parent.id.as_str()));
    assert!(side.forked_events_count >= 4);
    assert!(side.prompt_result.is_some());

    let default_list: Vec<ThreadRecord> =
        send_json(&app, Method::GET, "/v1/threads", None, StatusCode::OK).await?;
    assert!(!default_list.iter().any(|t| t.id == side.thread.id));

    let full_list: Vec<ThreadRecord> = send_json(
        &app,
        Method::GET,
        "/v1/threads?include_side_chats=true",
        None,
        StatusCode::OK,
    )
    .await?;
    assert!(full_list.iter().any(|t| t.id == side.thread.id));

    let side_events_val: Value = send_json(
        &app,
        Method::GET,
        &format!("/v1/threads/{}/events", side.thread.id),
        None,
        StatusCode::OK,
    )
    .await?;
    let side_events = side_events_val["events"].as_array().ok_or("events array")?;
    assert!(side_events.iter().any(|e| {
        e["payload_json"]
            .as_str()
            .is_some_and(|s| s.contains("Design the storage schema"))
    }));
    assert!(side_events.iter().any(|e| {
        e["payload_json"]
            .as_str()
            .is_some_and(|s| s.contains("Explain SQLite WAL durability trade-offs"))
    }));
    Ok(())
}

#[tokio::test]
async fn zerg_multi_harness_swarm_fans_out_claude_codex_and_pi_in_parallel() -> TestResult {
    let tmp = TempDir::new()?;
    let repo_dir = tmp.path().join("repo");
    fs::create_dir_all(&repo_dir)?;
    let _sha = init_temp_git_repo(&repo_dir)?;
    let app = build_test_app(&tmp, &repo_dir, true)?;

    let swarm: SwarmResponse = send_json(
        &app,
        Method::POST,
        "/v1/swarms",
        Some(json!({
            "name": "Parallel Security Audit",
            "prompt": "Audit authentication middleware and propose fixes",
            "workspace_path": repo_dir,
            "computer_access": "read",
            "targets": [
                { "harness": "claude_code", "mode": "worktree", "effort": "high" },
                { "harness": "codex", "mode": "worktree", "effort": "medium" },
                { "harness": "pi", "mode": "local", "effort": "high" }
            ]
        })),
        StatusCode::CREATED,
    )
    .await?;

    assert_eq!(swarm.results.len(), 3);
    assert_eq!(swarm.results[0].harness, HarnessKind::ClaudeCode);
    assert_eq!(swarm.results[0].mode, ExecutionMode::Worktree);
    assert_eq!(swarm.results[1].harness, HarnessKind::Codex);
    assert_eq!(swarm.results[1].mode, ExecutionMode::Worktree);
    assert_eq!(swarm.results[2].harness, HarnessKind::Pi);
    assert_eq!(swarm.results[2].mode, ExecutionMode::Local);

    for (res, expected_bin) in swarm.results.iter().zip(["claude", "codex", "pi"]) {
        assert!(res.events_count >= 4);
        let evs: Value = send_json(
            &app,
            Method::GET,
            &format!("/v1/threads/{}/events", res.thread.id),
            None,
            StatusCode::OK,
        )
        .await?;
        let arr = evs["events"].as_array().ok_or("events array")?;
        assert!(arr.iter().any(|e| {
            e["kind"] == "session.initialized"
                && e["payload_json"]
                    .as_str()
                    .is_some_and(|p| p.contains(&format!("\"invocation_program\":\"{expected_bin}\"")))
        }));
    }
    Ok(())
}

#[tokio::test]
async fn environments_and_scheduled_automation_manual_trigger() -> TestResult {
    let tmp = TempDir::new()?;
    let ws = tmp.path().join("workspace");
    fs::create_dir_all(&ws)?;
    let app = build_test_app(&tmp, &ws, false)?;

    let env_rec: EnvironmentRecord = send_json(
        &app,
        Method::POST,
        "/v1/environments",
        Some(json!({
            "name": "Client",
            "description": "Client production sandbox profile",
            "default_computer_access": "read",
            "default_mode": "cloud",
            "env_vars": {
                "CLIENT_API_TOKEN": "super-secret-value-999",
                "REGION": "eu-central-1"
            }
        })),
        StatusCode::CREATED,
    )
    .await?;
    assert_eq!(env_rec.name, "Client");
    assert_eq!(env_rec.default_computer_access, ComputerAccess::Read);
    assert_eq!(
        env_rec.env_vars.get("CLIENT_API_TOKEN").map(String::as_str),
        Some("***REDACTED***")
    );

    let envs: Vec<EnvironmentRecord> =
        send_json(&app, Method::GET, "/v1/environments", None, StatusCode::OK).await?;
    assert_eq!(envs.len(), 1);

    let auto: AutomationRecord = send_json(
        &app,
        Method::POST,
        "/v1/automations",
        Some(json!({
            "name": "Nightly dependency audit",
            "harness": "mock",
            "mode": "local",
            "prompt": "Check outdated dependencies and summarize CVEs",
            "workspace_path": ws,
            "environment_name": "Client",
            "computer_access": "read",
            "interval_seconds": 86400,
            "enabled": true
        })),
        StatusCode::CREATED,
    )
    .await?;
    assert_eq!(auto.run_count, 0);
    assert!(auto.last_run_at.is_none());

    let run_resp: AutomationRunResponse = send_json(
        &app,
        Method::POST,
        &format!("/v1/automations/{}/run", auto.id),
        None,
        StatusCode::OK,
    )
    .await?;
    assert_eq!(run_resp.automation.run_count, 1);
    assert!(run_resp.automation.last_run_at.is_some());
    assert!(run_resp.events.iter().any(|e| e.kind == "turn.completed"));

    let del: Value = send_json(
        &app,
        Method::DELETE,
        &format!("/v1/automations/{}", auto.id),
        None,
        StatusCode::OK,
    )
    .await?;
    assert_eq!(del["deleted"], true);

    let remaining: Vec<AutomationRecord> =
        send_json(&app, Method::GET, "/v1/automations", None, StatusCode::OK).await?;
    assert!(remaining.is_empty());
    Ok(())
}

#[tokio::test]
async fn command_guard_blocks_catastrophic_and_allows_safe_commands() -> TestResult {
    let tmp = TempDir::new()?;
    let ws = tmp.path().join("ws");
    fs::create_dir_all(&ws)?;
    let app = build_test_app(&tmp, &ws, false)?;

    let blocked_commands = [
        "rm -rf /",
        "rm -rf ~",
        "mkfs.ext4 /dev/nvme0n1p1",
        "dd if=/dev/zero of=/dev/sda bs=4M",
        "gh repo delete myorg/critical --yes",
        "git push --force origin main",
        "git push -f origin master",
        ":(){ :|:& };:",
        "cat /etc/shadow",
    ];

    for cmd in blocked_commands {
        let decision: GuardDecision = send_json(
            &app,
            Method::POST,
            "/v1/guard/check",
            Some(json!({ "command": cmd, "computer_access": "full" })),
            StatusCode::OK,
        )
        .await?;
        assert_eq!(
            decision.verdict,
            GuardVerdict::Block,
            "expected `{cmd}` to be blocked"
        );
    }

    for cmd in ["git status", "cargo test", "ls -la src"] {
        let decision: GuardDecision = send_json(
            &app,
            Method::POST,
            "/v1/guard/check",
            Some(json!({ "command": cmd, "computer_access": "ask" })),
            StatusCode::OK,
        )
        .await?;
        assert_eq!(
            decision.verdict,
            GuardVerdict::Allow,
            "expected `{cmd}` to be allowed"
        );
    }

    let thread: ThreadRecord = send_json(
        &app,
        Method::POST,
        "/v1/threads",
        Some(json!({
            "title": "Guard enforcement check",
            "harness": "mock",
            "mode": "local",
            "workspace_path": ws,
            "computer_access": "full"
        })),
        StatusCode::CREATED,
    )
    .await?;

    let prompt_res: PromptResponse = send_json(
        &app,
        Method::POST,
        &format!("/v1/threads/{}/prompts", thread.id),
        Some(json!({ "prompt": "RUN_CMD:rm -rf /" })),
        StatusCode::OK,
    )
    .await?;
    assert!(prompt_res.guard_blocked);
    assert_eq!(
        prompt_res.guard_decision.as_ref().map(|d| d.verdict),
        Some(GuardVerdict::Block)
    );
    Ok(())
}

#[tokio::test]
async fn server_side_ed25519_commit_signing_and_verification() -> TestResult {
    let tmp = TempDir::new()?;
    let ws = tmp.path().join("ws");
    fs::create_dir_all(&ws)?;
    let app = build_test_app(&tmp, &ws, false)?;

    let pubkey: PublicKeyInfo = send_json(
        &app,
        Method::GET,
        "/v1/git/public-key",
        None,
        StatusCode::OK,
    )
    .await?;
    assert_eq!(pubkey.algorithm, "ssh-ed25519");
    assert!(pubkey.public_key.starts_with("ssh-ed25519 "));
    assert!(pubkey.fingerprint.starts_with("SHA256:"));

    let commit_payload = "tree 4b825dc642cb6eb9a060e54bf8d69288fbee4904\n\
author Alice <alice@smortbox.dev> 1766950000 +0000\n\
committer Alice <alice@smortbox.dev> 1766950000 +0000\n\n\
feat: add Live Teleport engine\n";

    let signed: SignedCommitPayload = send_json(
        &app,
        Method::POST,
        "/v1/git/sign",
        Some(json!({ "payload": commit_payload, "namespace": "git" })),
        StatusCode::OK,
    )
    .await?;
    assert_eq!(signed.public_key, pubkey.public_key);
    assert_eq!(signed.fingerprint, pubkey.fingerprint);
    assert!(signed.signature.contains("-----BEGIN SSH SIGNATURE-----"));

    let valid_resp: GitVerifyResponse = send_json(
        &app,
        Method::POST,
        "/v1/git/verify",
        Some(json!({
            "payload": commit_payload,
            "signature": signed.signature,
            "namespace": "git",
            "public_key": pubkey.public_key
        })),
        StatusCode::OK,
    )
    .await?;
    assert!(valid_resp.valid);

    let tampered_resp: GitVerifyResponse = send_json(
        &app,
        Method::POST,
        "/v1/git/verify",
        Some(json!({
            "payload": format!("{commit_payload}tampered"),
            "signature": signed.signature,
            "namespace": "git"
        })),
        StatusCode::OK,
    )
    .await?;
    assert!(!tampered_resp.valid);
    Ok(())
}

#[tokio::test]
async fn live_teleport_over_http_between_two_runner_nodes() -> TestResult {
    let local_tmp = TempDir::new()?;
    let cloud_tmp = TempDir::new()?;

    let local_repo = local_tmp.path().join("repo");
    fs::create_dir_all(&local_repo)?;
    let _sha = init_temp_git_repo(&local_repo)?;

    let cloud_repo = cloud_tmp.path().join("repo");
    run_git(
        cloud_tmp.path(),
        &[
            "clone",
            &local_repo.to_string_lossy(),
            &cloud_repo.to_string_lossy(),
        ],
    )?;

    // Dirty local repo with modified tracked file + untracked file.
    fs::write(local_repo.join("src/lib.rs"), "pub fn answer() -> u32 { 777 }\n")?;
    fs::write(local_repo.join("TELEPORTED.md"), "sent over HTTP via ureq\n")?;

    // Start a real remote Axum TCP listener representing a Cloud Smortbox Runner node.
    let cloud_app = build_test_app(&cloud_tmp, &cloud_repo, false)?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let cloud_addr = listener.local_addr()?;
    let server_task = tokio::spawn(async move {
        let _ = axum::serve(listener, cloud_app).await;
    });

    let local_app = build_test_app(&local_tmp, &local_repo, false)?;
    let local_thread: ThreadRecord = send_json(
        &local_app,
        Method::POST,
        "/v1/threads",
        Some(json!({
            "title": "Remote HTTP teleport",
            "harness": "mock",
            "mode": "local",
            "workspace_path": local_repo
        })),
        StatusCode::CREATED,
    )
    .await?;

    let _turn: PromptResponse = send_json(
        &local_app,
        Method::POST,
        &format!("/v1/threads/{}/prompts", local_thread.id),
        Some(json!({ "prompt": "Ship work to remote cloud runner" })),
        StatusCode::OK,
    )
    .await?;

    let tp: TeleportResponse = send_json(
        &local_app,
        Method::POST,
        &format!("/v1/threads/{}/teleport", local_thread.id),
        Some(json!({
            "target_mode": "cloud",
            "target_url": format!("http://{cloud_addr}"),
            "target_workspace_path": cloud_repo,
            "target_sandbox_id": "remote-vm-9"
        })),
        StatusCode::OK,
    )
    .await?;

    let remote_thread = tp.target_thread.ok_or("expected remote target_thread")?;
    assert_eq!(remote_thread.mode, ExecutionMode::Cloud);
    assert_eq!(remote_thread.sandbox_id.as_deref(), Some("remote-vm-9"));
    assert_eq!(
        fs::read_to_string(cloud_repo.join("src/lib.rs"))?,
        "pub fn answer() -> u32 { 777 }\n"
    );
    assert_eq!(
        fs::read_to_string(cloud_repo.join("TELEPORTED.md"))?,
        "sent over HTTP via ureq\n"
    );

    server_task.abort();
    Ok(())
}

// ---------------------------------------------------------------------------
// Real Local Axum Mock Smortbox MicroVM Node Server for Multi-Server Tests
// ---------------------------------------------------------------------------

const TEST_SMORTBOX_KEY: &str = "sbk_test_live_runner_key_0123456789abcdef";
const TINY_PNG_BYTES: &[u8] = &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 0];

#[derive(Debug, Clone)]
struct RecordedExec {
    sandbox_id: String,
    command: String,
    cwd: Option<String>,
    auto_wake: bool,
}

#[derive(Debug, Clone)]
struct RecordedFork {
    parent_id: String,
    count: u32,
    child_ids: Vec<String>,
}

#[derive(Debug, Clone)]
struct RecordedBrowserOp {
    sandbox_id: String,
    op: String,
    auto_wake: bool,
    payload: Value,
}

#[derive(Debug, Clone)]
struct RecordedSnapshot {
    sandbox_id: String,
    snapshot_id: String,
    name: String,
}

#[derive(Debug, Clone)]
struct RecordedRestore {
    sandbox_id: String,
    snapshot_id: String,
}

#[derive(Debug, Clone)]
struct MockSnapshotRecord {
    files: BTreeMap<String, Vec<u8>>,
}

#[derive(Debug, Clone)]
struct MockSandboxRecord {
    info: SandboxInfo,
    files: BTreeMap<String, Vec<u8>>,
}

#[derive(Debug, Default)]
struct MockSmortboxInner {
    next_id: u64,
    expected_api_key: Option<String>,
    sandboxes: BTreeMap<String, MockSandboxRecord>,
    snapshots: BTreeMap<String, MockSnapshotRecord>,
    exec_log: Vec<RecordedExec>,
    fork_log: Vec<RecordedFork>,
    browser_log: Vec<RecordedBrowserOp>,
    snapshot_log: Vec<RecordedSnapshot>,
    restore_log: Vec<RecordedRestore>,
    list_files_log: Vec<(String, String)>,
    auto_wake_count: u64,
}

#[derive(Clone)]
struct MockSmortboxState {
    inner: Arc<Mutex<MockSmortboxInner>>,
}

impl MockSmortboxState {
    fn new(expected_api_key: Option<String>) -> Self {
        Self {
            inner: Arc::new(Mutex::new(MockSmortboxInner {
                expected_api_key,
                ..MockSmortboxInner::default()
            })),
        }
    }

    fn exec_log(&self) -> Vec<RecordedExec> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .exec_log
            .clone()
    }

    fn fork_log(&self) -> Vec<RecordedFork> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .fork_log
            .clone()
    }

    fn browser_log(&self) -> Vec<RecordedBrowserOp> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .browser_log
            .clone()
    }

    fn snapshot_log(&self) -> Vec<RecordedSnapshot> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .snapshot_log
            .clone()
    }

    fn restore_log(&self) -> Vec<RecordedRestore> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .restore_log
            .clone()
    }

    fn list_files_log(&self) -> Vec<(String, String)> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .list_files_log
            .clone()
    }

    fn auto_wake_count(&self) -> u64 {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .auto_wake_count
    }

    fn sandbox_state(&self, id: &str) -> Option<String> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .sandboxes
            .get(id)
            .map(|s| s.info.state.clone())
    }

    fn sandbox_file(&self, id: &str, path: &str) -> Option<Vec<u8>> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .sandboxes
            .get(id)
            .and_then(|s| s.files.get(&normalize_mock_path(path)).cloned())
    }

    fn put_sandbox_file(&self, id: &str, path: &str, content: Vec<u8>) {
        if let Some(sbx) = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .sandboxes
            .get_mut(id)
        {
            sbx.files.insert(normalize_mock_path(path), content);
        }
    }
}

#[derive(Debug, Default, Deserialize)]
struct MockCreateReq {
    #[serde(default)]
    name: String,
    image: Option<String>,
    cpus: Option<u32>,
    memory_mb: Option<u32>,
}

#[derive(Debug, Deserialize)]
struct MockExecReq {
    #[serde(default)]
    command: String,
    cwd: Option<String>,
    #[serde(default)]
    auto_wake: bool,
}

#[derive(Debug, Default, Deserialize)]
struct MockForkReq {
    count: Option<u32>,
    name: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
struct MockSnapshotReq {
    name: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct MockRestoreReq {
    snapshot: String,
}

#[derive(Debug, Deserialize)]
struct MockPathQuery {
    path: String,
}

fn check_mock_auth(state: &MockSmortboxInner, headers: &HeaderMap) -> Result<(), StatusCode> {
    let Some(expected) = state.expected_api_key.as_deref() else {
        return Ok(());
    };
    let supplied = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|raw| raw.strip_prefix("Bearer "));
    if supplied == Some(expected) {
        Ok(())
    } else {
        Err(StatusCode::UNAUTHORIZED)
    }
}

fn normalize_mock_path(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed == "/" {
        return "/".to_owned();
    }
    let with_slash = if trimmed.starts_with('/') {
        trimmed.to_owned()
    } else {
        format!("/{trimmed}")
    };
    with_slash.trim_end_matches('/').to_owned()
}

async fn mock_create_sandbox(
    AxumState(state): AxumState<MockSmortboxState>,
    headers: HeaderMap,
    Json(req): Json<MockCreateReq>,
) -> Result<(StatusCode, Json<SandboxInfo>), StatusCode> {
    let mut inner = state
        .inner
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    check_mock_auth(&inner, &headers)?;
    inner.next_id += 1;
    let id = format!("sbx-mock-{}", inner.next_id);
    let info = SandboxInfo {
        id: id.clone(),
        name: if req.name.is_empty() {
            id.clone()
        } else {
            req.name
        },
        state: "running".to_owned(),
        reason: String::new(),
        created_at: "2026-12-28T21:00:00Z".to_owned(),
        expires_at: String::new(),
        image: req.image.unwrap_or_else(|| "default".to_owned()),
        cpus: req.cpus.unwrap_or(2),
        memory_mb: req.memory_mb.unwrap_or(1024),
        internet: true,
    };
    inner.sandboxes.insert(
        id,
        MockSandboxRecord {
            info: info.clone(),
            files: BTreeMap::new(),
        },
    );
    Ok((StatusCode::CREATED, Json(info)))
}

async fn mock_delete_sandbox(
    AxumState(state): AxumState<MockSmortboxState>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Result<StatusCode, StatusCode> {
    let mut inner = state
        .inner
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    check_mock_auth(&inner, &headers)?;
    inner
        .sandboxes
        .remove(&id)
        .ok_or(StatusCode::NOT_FOUND)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn mock_pause_sandbox(
    AxumState(state): AxumState<MockSmortboxState>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<SandboxInfo>, StatusCode> {
    let mut inner = state
        .inner
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    check_mock_auth(&inner, &headers)?;
    let sbx = inner.sandboxes.get_mut(&id).ok_or(StatusCode::NOT_FOUND)?;
    "paused".clone_into(&mut sbx.info.state);
    Ok(Json(sbx.info.clone()))
}

async fn mock_resume_sandbox(
    AxumState(state): AxumState<MockSmortboxState>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<SandboxInfo>, StatusCode> {
    let mut inner = state
        .inner
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    check_mock_auth(&inner, &headers)?;
    let sbx = inner.sandboxes.get_mut(&id).ok_or(StatusCode::NOT_FOUND)?;
    "running".clone_into(&mut sbx.info.state);
    Ok(Json(sbx.info.clone()))
}

async fn mock_create_snapshot(
    AxumState(state): AxumState<MockSmortboxState>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    body: Bytes,
) -> Result<(StatusCode, Json<SandboxSnapshotInfo>), StatusCode> {
    let req: MockSnapshotReq = if body.is_empty() {
        MockSnapshotReq::default()
    } else {
        serde_json::from_slice(&body).map_err(|_| StatusCode::BAD_REQUEST)?
    };
    if req.name.len() > 40
        || !req
            .name
            .bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-'))
    {
        return Err(StatusCode::BAD_REQUEST);
    }

    let mut inner = state
        .inner
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    check_mock_auth(&inner, &headers)?;
    let sbx = inner
        .sandboxes
        .get(&id)
        .cloned()
        .ok_or(StatusCode::NOT_FOUND)?;
    inner.next_id += 1;
    let snap_id = format!("snap-mock-{}", inner.next_id);
    let info = SandboxSnapshotInfo {
        id: snap_id.clone(),
        name: req.name.clone(),
        created_at: "2026-12-29T23:00:00Z".to_owned(),
        image: sbx.info.image.clone(),
        cpus: sbx.info.cpus,
        memory_mb: sbx.info.memory_mb,
        internet: sbx.info.internet,
    };
    inner.snapshots.insert(
        snap_id.clone(),
        MockSnapshotRecord { files: sbx.files },
    );
    inner.snapshot_log.push(RecordedSnapshot {
        sandbox_id: id,
        snapshot_id: snap_id,
        name: req.name,
    });
    Ok((StatusCode::CREATED, Json(info)))
}

async fn mock_restore_sandbox(
    AxumState(state): AxumState<MockSmortboxState>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<MockRestoreReq>,
) -> Result<Json<SandboxInfo>, StatusCode> {
    let mut inner = state
        .inner
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    check_mock_auth(&inner, &headers)?;
    let snap = inner
        .snapshots
        .get(&req.snapshot)
        .cloned()
        .ok_or(StatusCode::NOT_FOUND)?;
    let updated_info = {
        let sbx = inner.sandboxes.get_mut(&id).ok_or(StatusCode::NOT_FOUND)?;
        sbx.files = snap.files;
        "running".clone_into(&mut sbx.info.state);
        sbx.info.clone()
    };
    inner.restore_log.push(RecordedRestore {
        sandbox_id: id,
        snapshot_id: req.snapshot,
    });
    Ok(Json(updated_info))
}

async fn mock_fork_sandbox(
    AxumState(state): AxumState<MockSmortboxState>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<MockForkReq>,
) -> Result<(StatusCode, Json<Vec<SandboxInfo>>), StatusCode> {
    let mut inner = state
        .inner
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    check_mock_auth(&inner, &headers)?;
    let parent = inner
        .sandboxes
        .get(&id)
        .cloned()
        .ok_or(StatusCode::NOT_FOUND)?;
    let count = req.count.unwrap_or(1).max(1);
    let base_name = req.name.unwrap_or_else(|| parent.info.name.clone());

    let mut children = Vec::with_capacity(count as usize);
    let mut child_ids = Vec::with_capacity(count as usize);
    for idx in 1..=count {
        inner.next_id += 1;
        let child_id = format!("sbx-fork-{}", inner.next_id);
        let mut child_info = parent.info.clone();
        child_info.id.clone_from(&child_id);
        child_info.name = format!("{base_name}-{idx}");
        "running".clone_into(&mut child_info.state);
        inner.sandboxes.insert(
            child_id.clone(),
            MockSandboxRecord {
                info: child_info.clone(),
                files: parent.files.clone(),
            },
        );
        child_ids.push(child_id);
        children.push(child_info);
    }

    inner.fork_log.push(RecordedFork {
        parent_id: id,
        count,
        child_ids,
    });
    Ok((StatusCode::CREATED, Json(children)))
}

async fn mock_exec(
    AxumState(state): AxumState<MockSmortboxState>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<MockExecReq>,
) -> Result<Json<ExecResult>, StatusCode> {
    let mut inner = state
        .inner
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    check_mock_auth(&inner, &headers)?;
    let header_auto_wake = headers
        .get("x-auto-wake")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
    let auto_wake = req.auto_wake || header_auto_wake;

    let mut woke = false;
    let stdout = {
        let sbx = inner.sandboxes.get_mut(&id).ok_or(StatusCode::NOT_FOUND)?;
        if sbx.info.state == "paused" {
            if !auto_wake {
                return Err(StatusCode::CONFLICT);
            }
            "running".clone_into(&mut sbx.info.state);
            woke = true;
        }
        evaluate_mock_command(&sbx.files, &req.command, req.cwd.as_deref())
    };
    if woke {
        inner.auto_wake_count += 1;
    }

    inner.exec_log.push(RecordedExec {
        sandbox_id: id,
        command: req.command,
        cwd: req.cwd,
        auto_wake,
    });

    Ok(Json(ExecResult {
        stdout,
        stderr: String::new(),
        exit_code: Some(0),
        timed_out: false,
        truncated: false,
    }))
}

fn evaluate_mock_command(
    files: &BTreeMap<String, Vec<u8>>,
    command: &str,
    cwd: Option<&str>,
) -> String {
    let trimmed = command.trim();
    if let Some(rest) = trimmed.strip_prefix("echo ") {
        return format!("{}\n", rest.trim_matches(|c| c == '\'' || c == '"'));
    }
    if let Some(target) = trimmed.strip_prefix("cat ") {
        let path = normalize_mock_path(target.trim());
        if let Some(bytes) = files.get(&path) {
            return String::from_utf8_lossy(bytes).into_owned();
        }
        return String::new();
    }
    if trimmed.starts_with("ls") {
        let names: Vec<String> = files.keys().cloned().collect();
        return format!("{}\n", names.join("\n"));
    }
    format!(
        "mock-exec ok: {trimmed} (cwd={})\n",
        cwd.unwrap_or("/work")
    )
}

async fn mock_write_file(
    AxumState(state): AxumState<MockSmortboxState>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    AxumQuery(q): AxumQuery<MockPathQuery>,
    body: Bytes,
) -> Result<StatusCode, StatusCode> {
    let mut inner = state
        .inner
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    check_mock_auth(&inner, &headers)?;
    let sbx = inner.sandboxes.get_mut(&id).ok_or(StatusCode::NOT_FOUND)?;
    sbx.files.insert(normalize_mock_path(&q.path), body.to_vec());
    Ok(StatusCode::NO_CONTENT)
}

async fn mock_read_file(
    AxumState(state): AxumState<MockSmortboxState>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    AxumQuery(q): AxumQuery<MockPathQuery>,
) -> Result<Bytes, StatusCode> {
    let inner = state
        .inner
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    check_mock_auth(&inner, &headers)?;
    let sbx = inner.sandboxes.get(&id).ok_or(StatusCode::NOT_FOUND)?;
    let bytes = sbx
        .files
        .get(&normalize_mock_path(&q.path))
        .ok_or(StatusCode::NOT_FOUND)?;
    Ok(Bytes::from(bytes.clone()))
}

async fn mock_list_files(
    AxumState(state): AxumState<MockSmortboxState>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    AxumQuery(q): AxumQuery<MockPathQuery>,
) -> Result<Json<Vec<SandboxFileEntry>>, StatusCode> {
    let mut inner = state
        .inner
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    check_mock_auth(&inner, &headers)?;
    let base = normalize_mock_path(&q.path);
    inner.list_files_log.push((id.clone(), base.clone()));
    let sbx = inner.sandboxes.get(&id).ok_or(StatusCode::NOT_FOUND)?;
    let prefix = if base == "/" {
        "/".to_owned()
    } else {
        format!("{base}/")
    };

    let mut dirs = BTreeSet::new();
    let mut direct_files = BTreeMap::new();
    for (path, data) in &sbx.files {
        let Some(rest) = path.strip_prefix(&prefix) else {
            continue;
        };
        if let Some((dir_name, _)) = rest.split_once('/') {
            dirs.insert(dir_name.to_owned());
        } else if !rest.is_empty() {
            direct_files.insert(rest.to_owned(), data.len() as u64);
        }
    }

    let mut entries = Vec::with_capacity(dirs.len() + direct_files.len());
    for dir in dirs {
        entries.push(SandboxFileEntry {
            name: dir,
            is_dir: true,
            bytes: 0,
        });
    }
    for (name, bytes) in direct_files {
        entries.push(SandboxFileEntry {
            name,
            is_dir: false,
            bytes,
        });
    }
    Ok(Json(entries))
}

async fn mock_desktop_screenshot(
    AxumState(state): AxumState<MockSmortboxState>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Result<([(header::HeaderName, &'static str); 1], Bytes), StatusCode> {
    let inner = state
        .inner
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    check_mock_auth(&inner, &headers)?;
    if !inner.sandboxes.contains_key(&id) {
        return Err(StatusCode::NOT_FOUND);
    }
    Ok((
        [(header::CONTENT_TYPE, "image/png")],
        Bytes::from_static(TINY_PNG_BYTES),
    ))
}

async fn mock_sandbox_browser_op(
    AxumState(state): AxumState<MockSmortboxState>,
    headers: HeaderMap,
    AxumPath((id, op)): AxumPath<(String, String)>,
    Json(payload): Json<Value>,
) -> Result<([(header::HeaderName, &'static str); 1], Bytes), StatusCode> {
    let mut inner = state
        .inner
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    check_mock_auth(&inner, &headers)?;
    let auto_wake = headers
        .get("x-auto-wake")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
    let mut woke = false;
    {
        let sbx = inner.sandboxes.get_mut(&id).ok_or(StatusCode::NOT_FOUND)?;
        if sbx.info.state == "paused" {
            if !auto_wake {
                return Err(StatusCode::CONFLICT);
            }
            "running".clone_into(&mut sbx.info.state);
            woke = true;
        }
    }
    if woke {
        inner.auto_wake_count += 1;
    }
    inner.browser_log.push(RecordedBrowserOp {
        sandbox_id: id,
        op: op.clone(),
        auto_wake,
        payload: payload.clone(),
    });
    Ok(render_mock_browser_response(&op, &payload, "sandbox"))
}

fn render_mock_browser_response(
    op: &str,
    payload: &Value,
    source: &str,
) -> ([(header::HeaderName, &'static str); 1], Bytes) {
    let url = payload
        .get("url")
        .and_then(Value::as_str)
        .unwrap_or("inline-html");
    match op {
        "screenshot" => (
            [(header::CONTENT_TYPE, "image/png")],
            Bytes::from_static(TINY_PNG_BYTES),
        ),
        "pdf" => (
            [(header::CONTENT_TYPE, "application/pdf")],
            Bytes::from_static(b"%PDF-1.4\n%mock-blood-browser-pdf\n%%EOF\n"),
        ),
        "links" | "metadata" | "tables" | "extract" | "evaluate" => {
            let body = serde_json::to_vec(&json!({
                "source": source,
                "op": op,
                "url": url,
                "items": ["https://rust-lang.org/learn", "https://docs.rs"],
            }))
            .unwrap_or_default();
            ([(header::CONTENT_TYPE, "application/json")], Bytes::from(body))
        }
        _ => (
            [(header::CONTENT_TYPE, "text/markdown; charset=utf-8")],
            Bytes::from(format!("# Mock {source} {op}\n\nFetched `{url}` cleanly.\n")),
        ),
    }
}

async fn spawn_mock_smortbox_server(
    expected_api_key: Option<&str>,
) -> TestResult<(SocketAddr, MockSmortboxState, tokio::task::JoinHandle<()>)> {
    let state = MockSmortboxState::new(expected_api_key.map(ToOwned::to_owned));
    let app = Router::new()
        .route("/v1/sandboxes", post(mock_create_sandbox))
        .route("/v1/sandboxes/{id}", axum::routing::delete(mock_delete_sandbox))
        .route("/v1/sandboxes/{id}/exec", post(mock_exec))
        .route(
            "/v1/sandboxes/{id}/files",
            get(mock_read_file).put(mock_write_file),
        )
        .route("/v1/sandboxes/{id}/files/list", get(mock_list_files))
        .route("/v1/sandboxes/{id}/fork", post(mock_fork_sandbox))
        .route("/v1/sandboxes/{id}/snapshot", post(mock_create_snapshot))
        .route("/v1/sandboxes/{id}/restore", post(mock_restore_sandbox))
        .route("/v1/sandboxes/{id}/pause", post(mock_pause_sandbox))
        .route("/v1/sandboxes/{id}/resume", post(mock_resume_sandbox))
        .route(
            "/v1/sandboxes/{id}/desktop/screenshot",
            get(mock_desktop_screenshot),
        )
        .route(
            "/v1/sandboxes/{id}/browser/{op}",
            post(mock_sandbox_browser_op),
        )
        .with_state(state.clone());

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((addr, state, handle))
}

fn build_test_app_with_smortbox(
    tmp: &TempDir,
    default_workspace: &Path,
    simulate_external: bool,
    smortbox_url: &str,
    api_key: Option<&str>,
) -> TestResult<axum::Router> {
    let mut cfg = RunnerConfig::new(
        tmp.path().join("runner.sqlite"),
        default_workspace.to_path_buf(),
    )
    .with_smortbox(smortbox_url, api_key.map(ToOwned::to_owned));
    cfg.worktrees_dir = tmp.path().join("worktrees");
    cfg.signing_key_path = Some(tmp.path().join("host-signing.pkcs8"));
    cfg.sandbox_auth_dir = tmp.path().join("sandbox-auth");
    cfg.simulate_external_harnesses = simulate_external;
    let state = AppState::from_config(&cfg)?;
    Ok(router(state))
}

#[tokio::test]
async fn sandbox_client_direct_lifecycle_files_fork_and_screenshot() -> TestResult {
    let (addr, mock_state, server_task) = spawn_mock_smortbox_server(Some(TEST_SMORTBOX_KEY)).await?;
    let url = format!("http://{addr}");

    let report = tokio::task::spawn_blocking(move || -> TestResult<(String, Vec<String>, Vec<u8>)> {
        let client = SandboxClient::new(&url, Some(TEST_SMORTBOX_KEY.to_owned()));
        let created = client.create_sandbox("Warm Base_VM", Some("default"), Some(2), Some(1024))?;
        assert_eq!(created.name, "warm-base-vm");

        client.write_file(&created.id, "/work/src/app.rs", b"fn main() {}\n")?;
        let read_back = client.read_file(&created.id, "/work/src/app.rs")?;
        assert_eq!(read_back, b"fn main() {}\n");

        let root_entries = client.list_files(&created.id, "/work")?;
        assert_eq!(root_entries.len(), 1);
        assert!(root_entries[0].is_dir);
        assert_eq!(root_entries[0].name, "src");

        let paused = client.pause_sandbox(&created.id)?;
        assert_eq!(paused.state, "paused");

        let exec_res = client.exec(&created.id, "echo woke-up", Some("/work"), true)?;
        assert_eq!(exec_res.exit_code, Some(0));
        assert_eq!(exec_res.stdout.trim(), "woke-up");

        let resumed = client.resume_sandbox(&created.id)?;
        assert_eq!(resumed.state, "running");

        let forks = client.fork_sandbox(&created.id, 2, Some("child-vm"))?;
        assert_eq!(forks.len(), 2);
        // CoW isolation: writing to fork 0 must not alter fork 1.
        client.write_file(&forks[0].id, "/work/src/app.rs", b"fn main() { /* fork 0 */ }\n")?;
        assert_eq!(
            client.read_file(&forks[1].id, "/work/src/app.rs")?,
            b"fn main() {}\n"
        );

        let png = client.desktop_screenshot(&created.id)?;
        client.delete_sandbox(&created.id)?;
        Ok((
            created.id,
            forks.into_iter().map(|s| s.id).collect(),
            png,
        ))
    })
    .await??;

    assert_eq!(report.1.len(), 2);
    assert!(report.2.starts_with(b"\x89PNG"));
    assert_eq!(mock_state.auto_wake_count(), 1);
    assert!(mock_state.sandbox_state(&report.0).is_none());

    server_task.abort();
    Ok(())
}

#[tokio::test]
async fn cloud_thread_auto_provisions_sandbox_and_executes_with_command_guard() -> TestResult {
    let (addr, mock_state, server_task) = spawn_mock_smortbox_server(Some(TEST_SMORTBOX_KEY)).await?;
    let tmp = TempDir::new()?;
    let ws = tmp.path().join("ws");
    fs::create_dir_all(&ws)?;
    let app = build_test_app_with_smortbox(
        &tmp,
        &ws,
        false,
        &format!("http://{addr}"),
        Some(TEST_SMORTBOX_KEY),
    )?;

    // Creating a cloud thread with no sandbox_id auto-provisions a real sandbox.
    let cloud_thread: ThreadRecord = send_json(
        &app,
        Method::POST,
        "/v1/threads",
        Some(json!({
            "title": "Live Cloud MicroVM Thread",
            "harness": "mock",
            "mode": "cloud",
            "computer_access": "full"
        })),
        StatusCode::CREATED,
    )
    .await?;

    let sandbox_id = cloud_thread
        .sandbox_id
        .clone()
        .ok_or("expected auto-provisioned sandbox_id")?;
    assert!(sandbox_id.starts_with("sbx-mock-"));
    assert_eq!(cloud_thread.workspace_path, "/work");
    assert_eq!(
        mock_state.sandbox_state(&sandbox_id).as_deref(),
        Some("running")
    );

    // Pause the sandbox via prepare-sleep, then verify prompt exec wakes it with auto_wake: true!
    let sleep_report: SleepPrepReport = send_json(
        &app,
        Method::POST,
        &format!("/v1/threads/{}/prepare-sleep", cloud_thread.id),
        None,
        StatusCode::OK,
    )
    .await?;
    assert_eq!(sleep_report.state, ThreadState::Paused);
    assert_eq!(
        mock_state.sandbox_state(&sandbox_id).as_deref(),
        Some("paused")
    );

    let ok_prompt: PromptResponse = send_json(
        &app,
        Method::POST,
        &format!("/v1/threads/{}/prompts", cloud_thread.id),
        Some(json!({ "prompt": "RUN_CMD:echo hello from live microvm" })),
        StatusCode::OK,
    )
    .await?;
    assert!(!ok_prompt.guard_blocked);
    assert_eq!(mock_state.auto_wake_count(), 1);
    assert_eq!(
        mock_state.sandbox_state(&sandbox_id).as_deref(),
        Some("running")
    );
    assert!(ok_prompt.events.iter().any(|e| {
        e.kind == "tool.result" && e.payload_json.contains("hello from live microvm")
    }));

    let execs = mock_state.exec_log();
    let exec_count_before_block = execs.len();
    assert_eq!(exec_count_before_block, 1);
    assert_eq!(execs[0].sandbox_id, sandbox_id);
    assert_eq!(execs[0].command, "echo hello from live microvm");
    assert_eq!(execs[0].cwd.as_deref(), Some("/work"));
    assert!(execs[0].auto_wake);

    // Catastrophic command must be blocked by Command Guard BEFORE reaching the remote sandbox!
    let blocked_prompt: PromptResponse = send_json(
        &app,
        Method::POST,
        &format!("/v1/threads/{}/prompts", cloud_thread.id),
        Some(json!({ "prompt": "RUN_CMD:rm -rf /" })),
        StatusCode::OK,
    )
    .await?;
    assert!(blocked_prompt.guard_blocked);
    assert_eq!(
        blocked_prompt.guard_decision.as_ref().map(|d| d.verdict),
        Some(GuardVerdict::Block)
    );
    assert_eq!(
        mock_state.exec_log().len(),
        exec_count_before_block,
        "blocked command must never reach the remote sandbox"
    );

    server_task.abort();
    Ok(())
}

fn assert_sandbox_received_local_files(mock_state: &MockSmortboxState, sandbox_id: &str) {
    assert_eq!(
        mock_state.sandbox_file(sandbox_id, "/work/README.md"),
        Some(b"# Smortbox Demo\nline two\nstaged teleport change\n".to_vec())
    );
    assert_eq!(
        mock_state.sandbox_file(sandbox_id, "/work/src/lib.rs"),
        Some(b"pub fn answer() -> u32 { 99 }\n".to_vec())
    );
    assert_eq!(
        mock_state.sandbox_file(sandbox_id, "/work/notes/plan.txt"),
        Some(b"survive local -> cloud teleport!\n".to_vec())
    );
}

fn assert_restored_local_files(restored_repo: &Path) -> TestResult {
    assert_eq!(
        fs::read_to_string(restored_repo.join("README.md"))?,
        "# Smortbox Demo\nline two\nstaged teleport change\n"
    );
    assert_eq!(
        fs::read_to_string(restored_repo.join("src/lib.rs"))?,
        "pub fn answer() -> u32 { 2026 }"
    );
    assert_eq!(
        fs::read_to_string(restored_repo.join("notes/plan.txt"))?,
        "survive local -> cloud teleport!\n"
    );
    assert_eq!(
        fs::read_to_string(restored_repo.join("cloud/result.txt"))?,
        "generated inside live microvm\n"
    );
    Ok(())
}

#[tokio::test]
async fn local_to_cloud_sandbox_remote_edit_to_local_teleport_roundtrip() -> TestResult {
    let (addr, mock_state, server_task) = spawn_mock_smortbox_server(Some(TEST_SMORTBOX_KEY)).await?;
    let tmp = TempDir::new()?;
    let (source_repo, restored_repo) = prepare_dirty_teleport_repos(&tmp)?;

    let app = build_test_app_with_smortbox(
        &tmp,
        &source_repo,
        false,
        &format!("http://{addr}"),
        Some(TEST_SMORTBOX_KEY),
    )?;

    let local_thread: ThreadRecord = send_json(
        &app,
        Method::POST,
        "/v1/threads",
        Some(json!({
            "title": "Full Live Sandbox Teleport Roundtrip",
            "harness": "mock",
            "mode": "local",
            "workspace_path": source_repo,
            "computer_access": "full"
        })),
        StatusCode::CREATED,
    )
    .await?;

    let first_turn: PromptResponse = send_json(
        &app,
        Method::POST,
        &format!("/v1/threads/{}/prompts", local_thread.id),
        Some(json!({ "prompt": "Start feature locally before cloud handoff" })),
        StatusCode::OK,
    )
    .await?;
    let native_sid = first_turn.thread.native_session_id.clone();

    let to_cloud: TeleportResponse = send_json(
        &app,
        Method::POST,
        &format!("/v1/threads/{}/teleport", local_thread.id),
        Some(json!({ "target_mode": "cloud" })),
        StatusCode::OK,
    )
    .await?;
    let cloud_thread = to_cloud.target_thread.ok_or("expected cloud target_thread")?;
    assert_eq!(cloud_thread.mode, ExecutionMode::Cloud);
    assert_eq!(cloud_thread.workspace_path, "/work");
    assert_eq!(cloud_thread.native_session_id, native_sid);
    let sandbox_id = cloud_thread
        .sandbox_id
        .clone()
        .ok_or("expected provisioned sandbox_id on teleported cloud thread")?;
    assert_sandbox_received_local_files(&mock_state, &sandbox_id);

    // Perform remote edits inside the live Cloud sandbox.
    let cloud_edit: PromptResponse = send_json(
        &app,
        Method::POST,
        &format!("/v1/threads/{}/prompts", cloud_thread.id),
        Some(json!({ "prompt": "EDIT_FILE:src/lib.rs:pub fn answer() -> u32 { 2026 }\n" })),
        StatusCode::OK,
    )
    .await?;
    assert!(cloud_edit.events.iter().any(|e| e.kind == "file.edited"));
    mock_state.put_sandbox_file(
        &sandbox_id,
        "/work/cloud/result.txt",
        b"generated inside live microvm\n".to_vec(),
    );

    // Teleport Cloud -> Local: pulls files from /work and reconstructs them cleanly on disk!
    let to_local: TeleportResponse = send_json(
        &app,
        Method::POST,
        &format!("/v1/threads/{}/teleport", cloud_thread.id),
        Some(json!({
            "target_mode": "local",
            "target_workspace_path": restored_repo
        })),
        StatusCode::OK,
    )
    .await?;
    let resumed_local = to_local
        .target_thread
        .ok_or("expected resumed local target_thread")?;
    assert_eq!(resumed_local.mode, ExecutionMode::Local);
    assert_eq!(resumed_local.state, ThreadState::Idle);
    assert!(resumed_local.sandbox_id.is_none());
    assert_eq!(resumed_local.native_session_id, native_sid);
    assert_eq!(to_local.bundle.sandbox_files.len(), 4);
    assert_restored_local_files(&restored_repo)?;

    let resumed_turn: PromptResponse = send_json(
        &app,
        Method::POST,
        &format!("/v1/threads/{}/prompts", resumed_local.id),
        Some(json!({ "prompt": "Continue working locally after cloud return" })),
        StatusCode::OK,
    )
    .await?;
    assert!(resumed_turn.events.iter().any(|e| e.kind == "turn.completed"));

    server_task.abort();
    Ok(())
}

#[tokio::test]
async fn vm_forked_zerg_swarm_forks_warm_sandbox_into_three_isolated_microvms() -> TestResult {
    let (addr, mock_state, server_task) = spawn_mock_smortbox_server(Some(TEST_SMORTBOX_KEY)).await?;
    let smortbox_url = format!("http://{addr}");
    let tmp = TempDir::new()?;
    let ws = tmp.path().join("ws");
    fs::create_dir_all(&ws)?;

    // Pre-provision a warm sandbox with seeded workspace state.
    let url_for_seed = smortbox_url.clone();
    let warm_sandbox_id = tokio::task::spawn_blocking(move || -> TestResult<String> {
        let client = SandboxClient::new(&url_for_seed, Some(TEST_SMORTBOX_KEY.to_owned()));
        let warm = client.create_sandbox("warm-zerg-seed", Some("default"), Some(2), Some(2048))?;
        client.write_file(&warm.id, "/work/seed.txt", b"shared-cow-snapshot-state\n")?;
        Ok(warm.id)
    })
    .await??;

    let app = build_test_app_with_smortbox(
        &tmp,
        &ws,
        true,
        &smortbox_url,
        Some(TEST_SMORTBOX_KEY),
    )?;

    let swarm: SwarmResponse = send_json(
        &app,
        Method::POST,
        "/v1/swarms",
        Some(json!({
            "name": "CoW VM-Forked Zerg Audit",
            "prompt": "RUN_CMD:cat /work/seed.txt",
            "source_sandbox_id": warm_sandbox_id,
            "computer_access": "full",
            "targets": [
                { "harness": "claude_code", "effort": "high" },
                { "harness": "codex", "effort": "medium" },
                { "harness": "pi", "effort": "high" }
            ]
        })),
        StatusCode::CREATED,
    )
    .await?;

    assert_eq!(swarm.results.len(), 3);
    assert_eq!(
        swarm.source_sandbox_id.as_deref(),
        Some(warm_sandbox_id.as_str())
    );
    assert_eq!(swarm.forked_sandbox_ids.len(), 3);

    // Verify fork API was invoked once for count=3 on the warm sandbox.
    let forks = mock_state.fork_log();
    assert_eq!(forks.len(), 1);
    assert_eq!(forks[0].parent_id, warm_sandbox_id);
    assert_eq!(forks[0].count, 3);

    let mut unique_child_ids = BTreeSet::new();
    let expected_harnesses = [HarnessKind::ClaudeCode, HarnessKind::Codex, HarnessKind::Pi];
    for (res, expected_harness) in swarm.results.iter().zip(expected_harnesses) {
        assert_eq!(res.harness, expected_harness);
        assert_eq!(res.mode, ExecutionMode::Cloud);
        let child_sid = res
            .thread
            .sandbox_id
            .clone()
            .ok_or("expected forked sandbox_id")?;
        assert_ne!(child_sid, warm_sandbox_id);
        assert!(forks[0].child_ids.contains(&child_sid));
        assert!(unique_child_ids.insert(child_sid));

        // Verify each worker executed inside its own CoW-forked sandbox and saw the inherited seed file.
        let evs: Value = send_json(
            &app,
            Method::GET,
            &format!("/v1/threads/{}/events", res.thread.id),
            None,
            StatusCode::OK,
        )
        .await?;
        let arr = evs["events"].as_array().ok_or("events array")?;
        assert!(arr.iter().any(|e| {
            e["kind"] == "tool.result"
                && e["payload_json"]
                    .as_str()
                    .is_some_and(|p| p.contains("shared-cow-snapshot-state"))
        }));
    }
    assert_eq!(unique_child_ids.len(), 3);

    server_task.abort();
    Ok(())
}

fn assert_dirty_worktree_diff(
    diff: &ThreadDiffResponse,
    initial_sha: &str,
    expected_branch: Option<&str>,
) -> TestResult {
    assert!(!diff.clean);
    assert_eq!(diff.head, initial_sha);
    assert_eq!(Some(diff.branch.as_str()), expected_branch);
    assert_eq!(diff.files.len(), 2);

    let lib_stat = diff
        .files
        .iter()
        .find(|f| f.path == "src/lib.rs")
        .ok_or("expected src/lib.rs in diff files")?;
    assert_eq!(lib_stat.status, "modified");
    assert_eq!(lib_stat.additions, 2);
    assert_eq!(lib_stat.deletions, 1);

    let doc_stat = diff
        .files
        .iter()
        .find(|f| f.path == "docs/release.md")
        .ok_or("expected docs/release.md in diff files")?;
    assert_eq!(doc_stat.status, "untracked");
    assert_eq!(doc_stat.additions, 2);
    assert_eq!(doc_stat.deletions, 0);

    assert!(diff.unified_diff.contains("pub fn answer() -> u32 { 42 }"));
    assert!(diff.unified_diff.contains("Signed by host Ed25519 key"));
    Ok(())
}

fn verify_real_git_ssh_commit(
    tmp: &TempDir,
    wt_path: &Path,
    commit_sha: &str,
    pubkey: &PublicKeyInfo,
) -> TestResult {
    assert_eq!(run_git(wt_path, &["rev-parse", "HEAD"])?.trim(), commit_sha);
    let raw_commit = run_git(wt_path, &["cat-file", "-p", commit_sha])?;
    assert!(raw_commit.contains("gpgsig -----BEGIN SSH SIGNATURE-----"));
    assert!(raw_commit.contains("feat: compute answer and add release notes"));

    let allowed_signers = tmp.path().join("allowed_signers");
    fs::write(
        &allowed_signers,
        format!("tester@smortbox.local {}\n", pubkey.public_key),
    )?;
    let verify_out = Command::new("git")
        .arg("-C")
        .arg(wt_path)
        .args([
            "-c",
            "gpg.format=ssh",
            "-c",
            &format!("gpg.ssh.allowedSignersFile={}", allowed_signers.display()),
            "verify-commit",
            commit_sha,
        ])
        .output()?;
    assert!(
        verify_out.status.success(),
        "real git verify-commit failed: {}",
        String::from_utf8_lossy(&verify_out.stderr)
    );
    Ok(())
}

#[tokio::test]
async fn git_diff_inspection_and_server_signed_ed25519_commit() -> TestResult {
    let tmp = TempDir::new()?;
    let repo_dir = tmp.path().join("repo");
    fs::create_dir_all(&repo_dir)?;
    let initial_sha = init_temp_git_repo(&repo_dir)?;
    let app = build_test_app(&tmp, &repo_dir, false)?;

    let wt_thread: ThreadRecord = send_json(
        &app,
        Method::POST,
        "/v1/threads",
        Some(json!({
            "title": "Signed diff & commit thread",
            "harness": "mock",
            "mode": "worktree",
            "workspace_path": repo_dir,
            "computer_access": "full"
        })),
        StatusCode::CREATED,
    )
    .await?;

    let wt_path = Path::new(&wt_thread.workspace_path);
    fs::write(
        wt_path.join("src/lib.rs"),
        "pub fn answer() -> u32 { 42 }\npub fn double() -> u32 { 84 }\n",
    )?;
    fs::create_dir_all(wt_path.join("docs"))?;
    fs::write(
        wt_path.join("docs/release.md"),
        "# Release Notes\nSigned by host Ed25519 key\n",
    )?;

    let diff: ThreadDiffResponse = send_json(
        &app,
        Method::GET,
        &format!("/v1/threads/{}/diff", wt_thread.id),
        None,
        StatusCode::OK,
    )
    .await?;
    assert_dirty_worktree_diff(&diff, &initial_sha, wt_thread.git_branch.as_deref())?;

    let commit: CommitThreadResponse = send_json(
        &app,
        Method::POST,
        &format!("/v1/threads/{}/commit", wt_thread.id),
        Some(json!({ "message": "feat: compute answer and add release notes" })),
        StatusCode::OK,
    )
    .await?;
    let pubkey: PublicKeyInfo = send_json(
        &app,
        Method::GET,
        "/v1/git/public-key",
        None,
        StatusCode::OK,
    )
    .await?;
    assert_ne!(commit.commit_sha, initial_sha);
    assert_eq!(commit.public_key_fingerprint, pubkey.fingerprint);
    assert!(commit.signature.contains("-----BEGIN SSH SIGNATURE-----"));
    verify_real_git_ssh_commit(&tmp, wt_path, &commit.commit_sha, &pubkey)?;

    let verify: GitVerifyResponse = send_json(
        &app,
        Method::POST,
        "/v1/git/verify",
        Some(json!({
            "payload": commit.unsigned_payload,
            "signature": commit.signature,
            "namespace": "git",
            "public_key": pubkey.public_key
        })),
        StatusCode::OK,
    )
    .await?;
    assert!(verify.valid);

    let after_diff: ThreadDiffResponse = send_json(
        &app,
        Method::GET,
        &format!("/v1/threads/{}/diff", wt_thread.id),
        None,
        StatusCode::OK,
    )
    .await?;
    assert!(after_diff.clean);
    assert_eq!(after_diff.head, commit.commit_sha);
    assert!(after_diff.files.is_empty());

    assert_cloud_diff_returns_clean_summary(&app).await?;
    Ok(())
}

async fn assert_cloud_diff_returns_clean_summary(app: &axum::Router) -> TestResult {
    let cloud_thread: ThreadRecord = send_json(
        app,
        Method::POST,
        "/v1/threads",
        Some(json!({
            "title": "Cloud diff summary check",
            "harness": "mock",
            "mode": "cloud",
            "workspace_path": "/work"
        })),
        StatusCode::CREATED,
    )
    .await?;
    let cloud_diff: ThreadDiffResponse = send_json(
        app,
        Method::GET,
        &format!("/v1/threads/{}/diff", cloud_thread.id),
        None,
        StatusCode::OK,
    )
    .await?;
    assert!(cloud_diff.clean);
    assert!(cloud_diff.files.is_empty());
    Ok(())
}

#[tokio::test]
async fn live_sse_follow_streams_historical_and_realtime_events_until_thread_closed() -> TestResult {
    let tmp = TempDir::new()?;
    let ws = tmp.path().join("ws");
    fs::create_dir_all(&ws)?;
    let app = build_test_app(&tmp, &ws, false)?;

    let thread: ThreadRecord = send_json(
        &app,
        Method::POST,
        "/v1/threads",
        Some(json!({
            "title": "Real-Time SSE Follow Thread",
            "harness": "mock",
            "mode": "local",
            "workspace_path": ws
        })),
        StatusCode::CREATED,
    )
    .await?;

    // Open a live SSE stream using `?follow=1` BEFORE any prompt executes!
    let sse_req = Request::builder()
        .method(Method::GET)
        .uri(format!("/v1/threads/{}/events?follow=1", thread.id))
        .header(header::ACCEPT, "text/event-stream")
        .body(Body::empty())?;
    let sse_resp = app.clone().oneshot(sse_req).await?;
    assert_eq!(sse_resp.status(), StatusCode::OK);
    let content_type = sse_resp
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    assert!(content_type.contains("text/event-stream"));

    let mut body = sse_resp.into_body();

    // First, read the replayed historical `thread.created` event.
    let mut collected = String::new();
    while !collected.contains("event: thread.created") {
        let frame = tokio::time::timeout(Duration::from_secs(3), body.frame())
            .await?
            .ok_or("SSE stream closed before historical replay")??;
        if let Some(data) = frame.data_ref() {
            collected.push_str(&String::from_utf8_lossy(data));
        }
    }

    // While the SSE stream is actively open, execute a live prompt and then close the thread!
    let app_for_actions = app.clone();
    let tid = thread.id.clone();
    let driver = tokio::spawn(async move {
        let _prompt: PromptResponse = send_json(
            &app_for_actions,
            Method::POST,
            &format!("/v1/threads/{tid}/prompts"),
            Some(json!({ "prompt": "Stream live events in real time!" })),
            StatusCode::OK,
        )
        .await?;
        let _closed: ThreadRecord = send_json(
            &app_for_actions,
            Method::POST,
            &format!("/v1/threads/{tid}/close"),
            None,
            StatusCode::OK,
        )
        .await?;
        Ok::<(), Box<dyn std::error::Error + Send + Sync>>(())
    });

    // Drain the live SSE stream until it terminates cleanly upon `thread.closed`!
    loop {
        let next = tokio::time::timeout(Duration::from_secs(5), body.frame()).await?;
        match next {
            Some(Ok(frame)) => {
                if let Some(data) = frame.data_ref() {
                    collected.push_str(&String::from_utf8_lossy(data));
                }
            }
            Some(Err(err)) => return Err(err.into()),
            None => break,
        }
    }

    driver.await??;

    assert!(collected.contains("event: thread.created"));
    assert!(collected.contains("event: user.prompt"));
    assert!(collected.contains("Stream live events in real time!"));
    assert!(collected.contains("event: assistant.delta"));
    assert!(collected.contains("event: turn.completed"));
    assert!(collected.contains("event: thread.closed"));
    Ok(())
}

// ---------------------------------------------------------------------------
// Wave 3 Integration Tests: Direct Exec, Approval Workflow, Cloud Git Signing,
// and Encrypted BYOS Credential Vault
// ---------------------------------------------------------------------------

async fn spawn_sse_collector(
    app: &axum::Router,
    thread_id: &str,
) -> TestResult<tokio::task::JoinHandle<TestResult<String>>> {
    let sse_req = Request::builder()
        .method(Method::GET)
        .uri(format!("/v1/threads/{thread_id}/events?follow=1"))
        .header(header::ACCEPT, "text/event-stream")
        .body(Body::empty())?;
    let sse_resp = app.clone().oneshot(sse_req).await?;
    assert_eq!(sse_resp.status(), StatusCode::OK);
    let mut body = sse_resp.into_body();

    // Wait for initial historical replay before returning so live events are guaranteed captured.
    let mut collected = String::new();
    while !collected.contains("event: thread.created") {
        let frame = tokio::time::timeout(Duration::from_secs(3), body.frame())
            .await?
            .ok_or("SSE stream closed before thread.created replay")??;
        if let Some(data) = frame.data_ref() {
            collected.push_str(&String::from_utf8_lossy(data));
        }
    }

    Ok(tokio::spawn(async move {
        loop {
            let next = tokio::time::timeout(Duration::from_secs(5), body.frame()).await?;
            match next {
                Some(Ok(frame)) => {
                    if let Some(data) = frame.data_ref() {
                        collected.push_str(&String::from_utf8_lossy(data));
                    }
                }
                Some(Err(err)) => return Err(err.into()),
                None => break,
            }
        }
        Ok(collected)
    }))
}

async fn assert_exec_allow_and_block(app: &axum::Router, thread_id: &str) -> TestResult {
    let allow_res: ThreadExecResponse = send_json(
        app,
        Method::POST,
        &format!("/v1/threads/{thread_id}/exec"),
        Some(json!({ "command": "echo direct-exec-allowed" })),
        StatusCode::OK,
    )
    .await?;
    assert!(allow_res.ok);
    assert_eq!(allow_res.exit_code, Some(0));
    assert_eq!(allow_res.stdout.trim(), "direct-exec-allowed");
    assert!(!allow_res.guard_blocked);
    assert!(!allow_res.approval_required);
    assert!(allow_res.approval_id.is_none());
    assert!(allow_res.pending_approval_id.is_none());
    assert_eq!(allow_res.guard_decision.verdict, GuardVerdict::Allow);

    let block_res: ThreadExecResponse = send_json(
        app,
        Method::POST,
        &format!("/v1/threads/{thread_id}/exec"),
        Some(json!({ "command": "rm -rf /" })),
        StatusCode::OK,
    )
    .await?;
    assert!(!block_res.ok);
    assert!(block_res.guard_blocked);
    assert!(!block_res.approval_required);
    assert!(block_res.approval_id.is_none());
    assert!(block_res.stdout.is_empty());
    assert!(!block_res.stderr.is_empty());
    assert_eq!(block_res.guard_decision.verdict, GuardVerdict::Block);
    Ok(())
}

async fn assert_approve_and_deny_resolutions(
    app: &axum::Router,
    thread_id: &str,
    ws: &Path,
    apr_approve_id: &str,
    apr_deny_id: &str,
) -> TestResult {
    let approvals: Vec<ApprovalRecord> = send_json(
        app,
        Method::GET,
        &format!("/v1/threads/{thread_id}/approvals"),
        None,
        StatusCode::OK,
    )
    .await?;
    assert_eq!(approvals.len(), 2);
    assert_eq!(approvals[0].id, apr_deny_id);
    assert_eq!(approvals[1].id, apr_approve_id);
    assert_eq!(approvals[0].status, ApprovalStatus::Pending);
    assert_eq!(approvals[1].status, ApprovalStatus::Pending);

    // Approving executes the real command in workspace and persists output & exit_code.
    let approved_resp: ResolveApprovalResponse = send_json(
        app,
        Method::POST,
        &format!("/v1/threads/{thread_id}/approvals/{apr_approve_id}"),
        Some(json!({ "decision": "approve" })),
        StatusCode::OK,
    )
    .await?;
    assert!(approved_resp.ok);
    assert_eq!(approved_resp.exit_code, Some(0));
    assert_eq!(approved_resp.stdout.trim(), "executed-after-approval");
    assert_eq!(approved_resp.approval.status, ApprovalStatus::Approved);
    assert_eq!(approved_resp.approval.exit_code, Some(0));
    assert!(
        approved_resp
            .approval
            .output
            .as_deref()
            .is_some_and(|out| out.contains("executed-after-approval"))
    );
    assert!(approved_resp.approval.resolved_at.is_some());
    assert!(ws.join("approved-marker.txt").exists());

    // Re-resolving an approved request returns 409 Conflict.
    let _conflict: Value = send_json(
        app,
        Method::POST,
        &format!("/v1/threads/{thread_id}/approvals/{apr_approve_id}"),
        Some(json!({ "decision": "approve" })),
        StatusCode::CONFLICT,
    )
    .await?;

    // Denying marks denied without executing the command.
    let denied_resp: ResolveApprovalResponse = send_json(
        app,
        Method::POST,
        &format!("/v1/threads/{thread_id}/approvals/{apr_deny_id}"),
        Some(json!({ "decision": "deny" })),
        StatusCode::OK,
    )
    .await?;
    assert!(!denied_resp.ok);
    assert_eq!(denied_resp.approval.status, ApprovalStatus::Denied);
    assert!(denied_resp.approval.resolved_at.is_some());
    assert!(!ws.join("denied-marker.txt").exists());

    // Re-resolving a denied request also returns 409 Conflict.
    let _conflict_deny: Value = send_json(
        app,
        Method::POST,
        &format!("/v1/threads/{thread_id}/approvals/{apr_deny_id}"),
        Some(json!({ "decision": "approve" })),
        StatusCode::CONFLICT,
    )
    .await?;
    Ok(())
}

#[tokio::test]
async fn direct_thread_exec_and_persisted_approval_workflow_with_sse() -> TestResult {
    let tmp = TempDir::new()?;
    let ws = tmp.path().join("ws");
    fs::create_dir_all(&ws)?;
    let app = build_test_app(&tmp, &ws, false)?;

    let thread: ThreadRecord = send_json(
        &app,
        Method::POST,
        "/v1/threads",
        Some(json!({
            "title": "Exec & Approval Workflow",
            "harness": "mock",
            "mode": "local",
            "workspace_path": ws,
            "computer_access": "ask"
        })),
        StatusCode::CREATED,
    )
    .await?;

    let sse_handle = spawn_sse_collector(&app, &thread.id).await?;
    assert_exec_allow_and_block(&app, &thread.id).await?;

    // Ask verdict on direct exec persists a pending approval without executing.
    let ask_res: ThreadExecResponse = send_json(
        &app,
        Method::POST,
        &format!("/v1/threads/{}/exec", thread.id),
        Some(json!({ "command": "touch approved-marker.txt && echo executed-after-approval" })),
        StatusCode::OK,
    )
    .await?;
    assert!(!ask_res.ok);
    assert!(!ask_res.guard_blocked);
    assert!(ask_res.approval_required);
    assert_eq!(ask_res.guard_decision.verdict, GuardVerdict::Ask);
    assert!(ask_res.stdout.is_empty());
    let apr_approve_id = ask_res
        .approval_id
        .clone()
        .ok_or("expected approval_id on ask verdict")?;
    assert_eq!(
        ask_res.pending_approval_id.as_deref(),
        Some(apr_approve_id.as_str())
    );
    assert!(apr_approve_id.starts_with("apr_"));
    assert!(!ws.join("approved-marker.txt").exists());

    // Ask verdict during a prompt turn also persists a pending approval.
    let ask_prompt: PromptResponse = send_json(
        &app,
        Method::POST,
        &format!("/v1/threads/{}/prompts", thread.id),
        Some(json!({ "prompt": "RUN_CMD:touch denied-marker.txt && echo should-never-run" })),
        StatusCode::OK,
    )
    .await?;
    assert!(!ask_prompt.guard_blocked);
    let apr_deny_id = ask_prompt
        .pending_approval_id
        .clone()
        .ok_or("expected pending_approval_id on prompt ask verdict")?;
    assert!(apr_deny_id.starts_with("apr_"));
    assert!(
        ask_prompt
            .events
            .iter()
            .any(|e| e.kind == "guard.approval_required" && e.payload_json.contains(&apr_deny_id))
    );
    assert!(!ws.join("denied-marker.txt").exists());

    assert_approve_and_deny_resolutions(&app, &thread.id, &ws, &apr_approve_id, &apr_deny_id)
        .await?;

    let _closed: ThreadRecord = send_json(
        &app,
        Method::POST,
        &format!("/v1/threads/{}/close", thread.id),
        None,
        StatusCode::OK,
    )
    .await?;
    let sse_text = sse_handle.await??;
    assert!(sse_text.contains("event: guard.approval_required"));
    assert!(sse_text.contains("event: guard.approved"));
    assert!(sse_text.contains("executed-after-approval"));
    assert!(sse_text.contains("event: guard.denied"));
    Ok(())
}

#[tokio::test]
async fn cloud_thread_exec_approval_executes_inside_live_sandbox() -> TestResult {
    let (addr, mock_state, server_task) = spawn_mock_smortbox_server(Some(TEST_SMORTBOX_KEY)).await?;
    let tmp = TempDir::new()?;
    let ws = tmp.path().join("ws");
    fs::create_dir_all(&ws)?;
    let app = build_test_app_with_smortbox(
        &tmp,
        &ws,
        false,
        &format!("http://{addr}"),
        Some(TEST_SMORTBOX_KEY),
    )?;

    let cloud_thread: ThreadRecord = send_json(
        &app,
        Method::POST,
        "/v1/threads",
        Some(json!({
            "title": "Cloud Exec Approval",
            "harness": "mock",
            "mode": "cloud",
            "computer_access": "ask"
        })),
        StatusCode::CREATED,
    )
    .await?;

    let ask_res: ThreadExecResponse = send_json(
        &app,
        Method::POST,
        &format!("/v1/threads/{}/exec", cloud_thread.id),
        Some(json!({ "command": "echo cloud-approved > /work/out.txt" })),
        StatusCode::OK,
    )
    .await?;
    assert!(ask_res.approval_required);
    assert!(mock_state.exec_log().is_empty());
    let apr_id = ask_res.approval_id.ok_or("expected approval_id")?;

    let approved: ResolveApprovalResponse = send_json(
        &app,
        Method::POST,
        &format!("/v1/threads/{}/approvals/{apr_id}", cloud_thread.id),
        Some(json!({ "decision": "approve" })),
        StatusCode::OK,
    )
    .await?;
    assert!(approved.ok);
    assert_eq!(approved.exit_code, Some(0));
    assert_eq!(mock_state.exec_log().len(), 1);
    assert_eq!(
        mock_state.exec_log()[0].command,
        "echo cloud-approved > /work/out.txt"
    );

    server_task.abort();
    Ok(())
}

// ---------------------------------------------------------------------------
// Real-Shell Mock Smortbox Server for Cloud Git Diff & Host-Only Commit Tests
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct RealSandboxExecRecord {
    command: String,
    env: BTreeMap<String, String>,
}

#[derive(Clone)]
struct RealGitMockSandboxState {
    root_dir: std::path::PathBuf,
    exec_records: Arc<Mutex<Vec<RealSandboxExecRecord>>>,
    next_id: Arc<Mutex<u64>>,
    sandbox_dirs: Arc<Mutex<BTreeMap<String, std::path::PathBuf>>>,
}

impl RealGitMockSandboxState {
    fn new(root_dir: std::path::PathBuf) -> Self {
        Self {
            root_dir,
            exec_records: Arc::new(Mutex::new(Vec::new())),
            next_id: Arc::new(Mutex::new(0)),
            sandbox_dirs: Arc::new(Mutex::new(BTreeMap::new())),
        }
    }

    fn sandbox_dir(&self, id: &str) -> Option<std::path::PathBuf> {
        self.sandbox_dirs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(id)
            .cloned()
    }

    fn exec_records(&self) -> Vec<RealSandboxExecRecord> {
        self.exec_records
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

#[derive(Debug, Deserialize)]
struct RealMockExecReq {
    command: String,
    #[serde(default)]
    env: BTreeMap<String, String>,
}

async fn real_mock_create_sandbox(
    AxumState(state): AxumState<RealGitMockSandboxState>,
    Json(req): Json<MockCreateReq>,
) -> Result<(StatusCode, Json<SandboxInfo>), StatusCode> {
    let id = {
        let mut n = state
            .next_id
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *n += 1;
        format!("sbx-git-{}", *n)
    };
    let sbx_dir = state.root_dir.join(&id);
    fs::create_dir_all(&sbx_dir).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    state
        .sandbox_dirs
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(id.clone(), sbx_dir);

    Ok((
        StatusCode::CREATED,
        Json(SandboxInfo {
            id: id.clone(),
            name: if req.name.is_empty() { id } else { req.name },
            state: "running".to_owned(),
            reason: String::new(),
            created_at: "2026-12-28T21:00:00Z".to_owned(),
            expires_at: String::new(),
            image: req.image.unwrap_or_else(|| "default".to_owned()),
            cpus: req.cpus.unwrap_or(2),
            memory_mb: req.memory_mb.unwrap_or(1024),
            internet: true,
        }),
    ))
}

async fn real_mock_exec(
    AxumState(state): AxumState<RealGitMockSandboxState>,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<RealMockExecReq>,
) -> Result<Json<ExecResult>, StatusCode> {
    let dir = state.sandbox_dir(&id).ok_or(StatusCode::NOT_FOUND)?;
    state
        .exec_records
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push(RealSandboxExecRecord {
            command: req.command.clone(),
            env: req.env.clone(),
        });

    let mut cmd = Command::new("sh");
    cmd.arg("-c").arg(&req.command).current_dir(&dir);
    for (k, v) in &req.env {
        cmd.env(k, v);
    }
    let output = cmd
        .output()
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    Ok(Json(ExecResult {
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        exit_code: output.status.code(),
        timed_out: false,
        truncated: false,
    }))
}

async fn real_mock_read_file(
    AxumState(state): AxumState<RealGitMockSandboxState>,
    AxumPath(id): AxumPath<String>,
    AxumQuery(q): AxumQuery<MockPathQuery>,
) -> Result<Bytes, StatusCode> {
    let dir = state.sandbox_dir(&id).ok_or(StatusCode::NOT_FOUND)?;
    let rel = q
        .path
        .strip_prefix("/work/")
        .or_else(|| q.path.strip_prefix('/'))
        .unwrap_or(&q.path);
    let bytes = fs::read(dir.join(rel)).map_err(|_| StatusCode::NOT_FOUND)?;
    Ok(Bytes::from(bytes))
}

async fn spawn_real_git_mock_sandbox_server(
    root_dir: std::path::PathBuf,
) -> TestResult<(SocketAddr, RealGitMockSandboxState, tokio::task::JoinHandle<()>)> {
    let state = RealGitMockSandboxState::new(root_dir);
    let app = Router::new()
        .route("/v1/sandboxes", post(real_mock_create_sandbox))
        .route("/v1/sandboxes/{id}/exec", post(real_mock_exec))
        .route("/v1/sandboxes/{id}/files", get(real_mock_read_file))
        .with_state(state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((addr, state, handle))
}

fn assert_cloud_sandbox_dirty_diff(dirty_diff: &ThreadDiff, initial_sha: &str) {
    assert!(!dirty_diff.clean);
    assert_eq!(dirty_diff.branch, "main");
    assert_eq!(dirty_diff.head, initial_sha);
    assert_eq!(dirty_diff.files.len(), 2);
    assert!(dirty_diff.files.iter().any(|f| {
        f.path == "src/lib.rs" && f.status == "modified" && f.additions == 2 && f.deletions == 1
    }));
    assert!(
        dirty_diff
            .files
            .iter()
            .any(|f| f.path == "docs/cloud.md" && f.status == "untracked" && f.additions == 2)
    );
    assert!(
        dirty_diff
            .unified_diff
            .contains("pub fn cloud_signed() -> bool { true }")
    );
    assert!(dirty_diff.unified_diff.contains("Signed exclusively on host"));
}

fn verify_cloud_host_signed_commit(
    tmp: &TempDir,
    key_path: &Path,
    sandbox_dir: &Path,
    commit: &ThreadCommitResult,
    pubkey: &PublicKeyInfo,
    mock_state: &RealGitMockSandboxState,
) -> TestResult {
    // Verify signature directly via CommitSigner::verify_payload!
    let host_signer = CommitSigner::load_or_generate(key_path, "smortbox-runner@host")?;
    assert!(host_signer.verify_payload(
        commit.unsigned_payload.as_bytes(),
        &commit.signature,
        "git",
        Some(&pubkey.public_key),
    )?);
    assert!(!host_signer.verify_payload(
        b"tampered commit payload",
        &commit.signature,
        "git",
        None,
    )?);

    // Verify private Ed25519 key material NEVER leaked into any sandbox command or env var!
    let private_key_bytes = fs::read(key_path)?;
    let private_key_b64 = base64::Engine::encode(
        &base64::engine::general_purpose::STANDARD,
        &private_key_bytes,
    );
    for rec in mock_state.exec_records() {
        assert!(!rec.command.contains(&private_key_b64));
        assert!(!rec.command.contains("PRIVATE KEY"));
        assert!(!rec.env.contains_key("SMORTBOX_SIGNING_KEY"));
        for val in rec.env.values() {
            assert!(!val.contains(&private_key_b64));
        }
    }

    // Verify with real `git verify-commit` inside the sandbox's git repository!
    let allowed_signers = tmp.path().join("cloud_allowed_signers");
    fs::write(
        &allowed_signers,
        format!("tester@smortbox.local {}\n", pubkey.public_key),
    )?;
    let verify_out = Command::new("git")
        .arg("-C")
        .arg(sandbox_dir)
        .args([
            "-c",
            "gpg.format=ssh",
            "-c",
            &format!("gpg.ssh.allowedSignersFile={}", allowed_signers.display()),
            "verify-commit",
            &commit.commit_sha,
        ])
        .output()?;
    assert!(
        verify_out.status.success(),
        "real git verify-commit failed on cloud sandbox repo: {}",
        String::from_utf8_lossy(&verify_out.stderr)
    );
    Ok(())
}

#[tokio::test]
async fn cloud_sandbox_git_diff_and_host_only_ed25519_signed_commit() -> TestResult {
    let tmp = TempDir::new()?;
    let ws = tmp.path().join("host-ws");
    let sandboxes_root = tmp.path().join("mock-sandboxes");
    fs::create_dir_all(&ws)?;
    fs::create_dir_all(&sandboxes_root)?;

    let (addr, mock_state, server_task) =
        spawn_real_git_mock_sandbox_server(sandboxes_root).await?;
    let key_path = tmp.path().join("host-signing.pkcs8");
    let mut cfg = RunnerConfig::new(tmp.path().join("runner.sqlite"), ws)
        .with_smortbox(format!("http://{addr}"), None);
    cfg.signing_key_path = Some(key_path.clone());
    let state = AppState::from_config(&cfg)?;
    let app = router(state);

    let cloud_thread: ThreadRecord = send_json(
        &app,
        Method::POST,
        "/v1/threads",
        Some(json!({
            "title": "Cloud Git Diff & Host Signed Commit",
            "harness": "mock",
            "mode": "cloud",
            "computer_access": "full"
        })),
        StatusCode::CREATED,
    )
    .await?;
    let sandbox_id = cloud_thread
        .sandbox_id
        .clone()
        .ok_or("expected auto-provisioned sandbox_id")?;
    let sandbox_dir = mock_state
        .sandbox_dir(&sandbox_id)
        .ok_or("expected mock sandbox dir")?;

    // Before `/work` is a git repo, diff degrades gracefully instead of failing.
    let non_git_diff: ThreadDiff = send_json(
        &app,
        Method::GET,
        &format!("/v1/threads/{}/diff", cloud_thread.id),
        None,
        StatusCode::OK,
    )
    .await?;
    assert!(non_git_diff.clean);
    assert!(non_git_diff.files.is_empty());
    assert!(non_git_diff.head.is_empty());

    // Initialize a real git repo in the sandbox's `/work` directory and dirty it.
    let initial_sha = init_temp_git_repo(&sandbox_dir)?;
    fs::write(
        sandbox_dir.join("src/lib.rs"),
        "pub fn answer() -> u32 { 42 }\npub fn cloud_signed() -> bool { true }\n",
    )?;
    fs::create_dir_all(sandbox_dir.join("docs"))?;
    fs::write(
        sandbox_dir.join("docs/cloud.md"),
        "# Cloud Sandbox Diff\nSigned exclusively on host\n",
    )?;

    let dirty_diff: ThreadDiff = send_json(
        &app,
        Method::GET,
        &format!("/v1/threads/{}/diff", cloud_thread.id),
        None,
        StatusCode::OK,
    )
    .await?;
    assert_cloud_sandbox_dirty_diff(&dirty_diff, &initial_sha);

    let commit: ThreadCommitResult = send_json(
        &app,
        Method::POST,
        &format!("/v1/threads/{}/commit", cloud_thread.id),
        Some(json!({ "message": "feat: sign cloud sandbox commit on host" })),
        StatusCode::OK,
    )
    .await?;
    let pubkey: PublicKeyInfo = send_json(
        &app,
        Method::GET,
        "/v1/git/public-key",
        None,
        StatusCode::OK,
    )
    .await?;
    assert!(commit.signed_on_host);
    assert_eq!(commit.branch, "main");
    assert_eq!(commit.message, "feat: sign cloud sandbox commit on host");
    assert_ne!(commit.commit_sha, initial_sha);
    assert_eq!(commit.public_key_fingerprint, pubkey.fingerprint);
    assert!(commit.signature.contains("-----BEGIN SSH SIGNATURE-----"));
    verify_cloud_host_signed_commit(&tmp, &key_path, &sandbox_dir, &commit, &pubkey, &mock_state)?;

    let clean_diff: ThreadDiff = send_json(
        &app,
        Method::GET,
        &format!("/v1/threads/{}/diff", cloud_thread.id),
        None,
        StatusCode::OK,
    )
    .await?;
    assert!(clean_diff.clean);
    assert_eq!(clean_diff.head, commit.commit_sha);
    assert!(clean_diff.files.is_empty());

    server_task.abort();
    Ok(())
}

fn assert_encrypted_credential_at_rest(
    db_path: &Path,
    state: &AppState,
    secret_token: &str,
    refresh_token: &str,
) -> TestResult {
    let conn = rusqlite::Connection::open(db_path)?;
    let (payload_enc, payload_nonce): (Vec<u8>, Vec<u8>) = conn.query_row(
        "SELECT payload_enc, payload_nonce FROM byos_credentials WHERE provider = 'claude_code'",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    assert_eq!(payload_nonce.len(), 12);
    assert!(!payload_enc.is_empty());
    assert!(
        !payload_enc
            .windows(secret_token.len())
            .any(|w| w == secret_token.as_bytes())
    );

    let (resolved_meta, resolved_creds) = state
        .store()
        .resolve_byos_credential(HarnessKind::ClaudeCode)?
        .ok_or("expected stored claude_code credential")?;
    assert_eq!(resolved_meta.label, "Work Claude Max");
    assert_eq!(resolved_creds["accessToken"], secret_token);
    assert_eq!(resolved_creds["refreshToken"], refresh_token);
    Ok(())
}

async fn assert_credential_deletion(app: &axum::Router) -> TestResult {
    let deleted: Value = send_json(
        app,
        Method::DELETE,
        "/v1/credentials/claude_code",
        None,
        StatusCode::OK,
    )
    .await?;
    assert_eq!(deleted["deleted"], true);
    assert_eq!(deleted["provider"], "claude_code");

    let _missing: Value = send_json(
        app,
        Method::DELETE,
        "/v1/credentials/claude_code",
        None,
        StatusCode::NOT_FOUND,
    )
    .await?;
    let _unknown: Value = send_json(
        app,
        Method::DELETE,
        "/v1/credentials/nonexistent",
        None,
        StatusCode::NOT_FOUND,
    )
    .await?;

    let remaining: Vec<ByosCredentialRecord> =
        send_json(app, Method::GET, "/v1/credentials", None, StatusCode::OK).await?;
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].provider, HarnessKind::Codex);
    Ok(())
}

#[tokio::test]
async fn byos_credential_vault_crud_redaction_and_encryption_roundtrip() -> TestResult {
    let tmp = TempDir::new()?;
    let ws = tmp.path().join("ws");
    fs::create_dir_all(&ws)?;
    let db_path = tmp.path().join("runner.sqlite");
    let cfg = RunnerConfig::new(db_path.clone(), ws);
    let state = AppState::from_config(&cfg)?;
    let app = router(state.clone());

    let empty: Vec<ByosCredentialRecord> =
        send_json(&app, Method::GET, "/v1/credentials", None, StatusCode::OK).await?;
    assert!(empty.is_empty());

    let _bad_provider: Value = send_json(
        &app,
        Method::POST,
        "/v1/credentials",
        Some(json!({ "provider": "not_a_harness", "credentials": { "token": "x" } })),
        StatusCode::BAD_REQUEST,
    )
    .await?;
    let _bad_payload: Value = send_json(
        &app,
        Method::POST,
        "/v1/credentials",
        Some(json!({ "provider": "claude_code", "credentials": "not-an-object" })),
        StatusCode::BAD_REQUEST,
    )
    .await?;

    let secret_token = "sk-ant-oat01-top-secret-byos-token-98765";
    let refresh_token = "rt-secret-refresh-54321";
    let created_claude: ByosCredentialRecord = send_json(
        &app,
        Method::POST,
        "/v1/credentials",
        Some(json!({
            "provider": "claude_code",
            "label": "Work Claude Max",
            "credentials": {
                "accessToken": secret_token,
                "refreshToken": refresh_token
            }
        })),
        StatusCode::CREATED,
    )
    .await?;
    assert_eq!(created_claude.provider, HarnessKind::ClaudeCode);
    assert_eq!(created_claude.label, "Work Claude Max");
    assert_eq!(created_claude.auth_paths, HarnessKind::ClaudeCode.auth_paths());
    assert!(!created_claude.updated_at.is_empty());

    let created_codex: ByosCredentialRecord = send_json(
        &app,
        Method::POST,
        "/v1/credentials",
        Some(json!({
            "provider": "codex",
            "credentials": { "OPENAI_API_KEY": "sk-codex-secret-11111" }
        })),
        StatusCode::CREATED,
    )
    .await?;
    assert_eq!(created_codex.provider, HarnessKind::Codex);
    assert_eq!(created_codex.label, "Codex");

    // GET /v1/credentials returns metadata only and NEVER exposes plaintext secrets.
    let list_req = Request::builder()
        .method(Method::GET)
        .uri("/v1/credentials")
        .body(Body::empty())?;
    let list_resp = app.clone().oneshot(list_req).await?;
    assert_eq!(list_resp.status(), StatusCode::OK);
    let raw_list_str =
        String::from_utf8(list_resp.into_body().collect().await?.to_bytes().to_vec())?;
    assert!(!raw_list_str.contains(secret_token));
    assert!(!raw_list_str.contains(refresh_token));
    assert!(!raw_list_str.contains("sk-codex-secret-11111"));

    let listed: Vec<ByosCredentialRecord> = serde_json::from_str(&raw_list_str)?;
    assert_eq!(listed.len(), 2);
    assert_eq!(listed[0].provider, HarnessKind::ClaudeCode);
    assert_eq!(listed[1].provider, HarnessKind::Codex);

    assert_encrypted_credential_at_rest(&db_path, &state, secret_token, refresh_token)?;
    assert_credential_deletion(&app).await?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Wave 5 Tests: Blood Browser Tool, Thread Patch/Search/Export, Automation Runs
// ---------------------------------------------------------------------------

const TEST_BLOOD_BROWSER_TOKEN: &str = "bb-test-secret-token-xyz";

#[derive(Debug, Clone)]
struct RecordedPoolBrowserCall {
    op: String,
    payload: Value,
}

#[derive(Clone)]
struct MockBloodBrowserPoolState {
    expected_token: String,
    calls: Arc<Mutex<Vec<RecordedPoolBrowserCall>>>,
}

impl MockBloodBrowserPoolState {
    fn new(expected_token: &str) -> Self {
        Self {
            expected_token: expected_token.to_owned(),
            calls: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn calls(&self) -> Vec<RecordedPoolBrowserCall> {
        self.calls
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

async fn mock_blood_browser_pool_op(
    AxumState(state): AxumState<MockBloodBrowserPoolState>,
    headers: HeaderMap,
    AxumPath(op): AxumPath<String>,
    Json(payload): Json<Value>,
) -> Result<([(header::HeaderName, &'static str); 1], Bytes), StatusCode> {
    let supplied = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|raw| raw.strip_prefix("Bearer "));
    if supplied != Some(state.expected_token.as_str()) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    state
        .calls
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push(RecordedPoolBrowserCall {
            op: op.clone(),
            payload: payload.clone(),
        });
    Ok(render_mock_browser_response(&op, &payload, "pool"))
}

async fn spawn_mock_blood_browser_pool(
    expected_token: &str,
) -> TestResult<(
    SocketAddr,
    MockBloodBrowserPoolState,
    tokio::task::JoinHandle<()>,
)> {
    let state = MockBloodBrowserPoolState::new(expected_token);
    let app = Router::new()
        .route("/v1/{op}", post(mock_blood_browser_pool_op))
        .with_state(state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((addr, state, handle))
}

async fn assert_browse_validation_and_guards(
    app: &axum::Router,
    unconfigured_app: &axum::Router,
    local_ws: &Path,
    thread_id: &str,
) -> TestResult {
    for bad_url in [
        "file:///etc/passwd",
        "javascript:alert(1)",
        "ftp://example.com/archive.tar",
    ] {
        let _bad: Value = send_json(
            app,
            Method::POST,
            &format!("/v1/threads/{thread_id}/browse"),
            Some(json!({ "op": "markdown", "url": bad_url })),
            StatusCode::BAD_REQUEST,
        )
        .await?;
    }

    let _bad_op: Value = send_json(
        app,
        Method::POST,
        &format!("/v1/threads/{thread_id}/browse"),
        Some(json!({ "op": "arbitrary_exec", "url": "https://example.com" })),
        StatusCode::BAD_REQUEST,
    )
    .await?;

    let off_thread: ThreadRecord = send_json(
        app,
        Method::POST,
        "/v1/threads",
        Some(json!({
            "title": "Off-Access Browser Thread",
            "harness": "mock",
            "mode": "local",
            "workspace_path": local_ws,
            "computer_access": "off"
        })),
        StatusCode::CREATED,
    )
    .await?;

    let _forbidden: Value = send_json(
        app,
        Method::POST,
        &format!("/v1/threads/{}/browse", off_thread.id),
        Some(json!({
            "op": "evaluate",
            "url": "https://example.com",
            "script": "document.title"
        })),
        StatusCode::FORBIDDEN,
    )
    .await?;

    let unconfigured_thread: ThreadRecord = send_json(
        unconfigured_app,
        Method::POST,
        "/v1/threads",
        Some(json!({
            "title": "No Browser Configured",
            "harness": "mock",
            "mode": "local",
            "workspace_path": local_ws
        })),
        StatusCode::CREATED,
    )
    .await?;

    let unavail: Value = send_json(
        unconfigured_app,
        Method::POST,
        &format!("/v1/threads/{}/browse", unconfigured_thread.id),
        Some(json!({ "op": "markdown", "url": "https://example.com" })),
        StatusCode::SERVICE_UNAVAILABLE,
    )
    .await?;
    assert!(
        unavail["error"]
            .as_str()
            .is_some_and(|e| e.contains("--blood-browser-url"))
    );
    Ok(())
}

async fn assert_cloud_sandbox_browse_and_sse(
    app: &axum::Router,
    mock_smortbox: &MockSmortboxState,
) -> TestResult {
    let cloud_thread: ThreadRecord = send_json(
        app,
        Method::POST,
        "/v1/threads",
        Some(json!({
            "title": "Cloud Blood Browser Thread",
            "harness": "mock",
            "mode": "cloud",
            "computer_access": "full"
        })),
        StatusCode::CREATED,
    )
    .await?;
    let sandbox_id = cloud_thread.sandbox_id.clone().ok_or("expected sandbox_id")?;
    let browse_uri = format!("/v1/threads/{}/browse", cloud_thread.id);
    let sse_handle = spawn_sse_collector(app, &cloud_thread.id).await?;

    // Markdown operation hits mock smortbox-node sandbox with X-Auto-Wake: true.
    let md_resp: ThreadBrowseResponse = send_json(
        app,
        Method::POST,
        &browse_uri,
        Some(json!({ "op": "markdown", "url": "https://docs.example.com/guide" })),
        StatusCode::OK,
    )
    .await?;
    assert!(md_resp.ok && md_resp.op == "markdown" && md_resp.base64.is_none());
    assert!(md_resp.bytes_len > 0);
    assert!(
        md_resp
            .content
            .as_ref()
            .and_then(Value::as_str)
            .is_some_and(|s| s.contains("Mock sandbox markdown") && s.contains("docs.example.com"))
    );

    // Screenshot operation returns PNG base64 output.
    let png_resp: ThreadBrowseResponse = send_json(
        app,
        Method::POST,
        &browse_uri,
        Some(json!({ "op": "screenshot", "url": "https://docs.example.com/guide" })),
        StatusCode::OK,
    )
    .await?;
    assert!(png_resp.ok && png_resp.op == "screenshot" && png_resp.content.is_none());
    assert_eq!(png_resp.content_type, "image/png");
    let decoded_png = base64::Engine::decode(
        &base64::engine::general_purpose::STANDARD,
        png_resp.base64.ok_or("expected base64 PNG")?,
    )?;
    assert_eq!(decoded_png, TINY_PNG_BYTES);
    assert_eq!(png_resp.bytes_len, TINY_PNG_BYTES.len());

    // BROWSE: directive inside a cloud prompt turn executes cleanly through sandbox.
    let prompt_resp: PromptResponse = send_json(
        app,
        Method::POST,
        &format!("/v1/threads/{}/prompts", cloud_thread.id),
        Some(json!({ "prompt": "BROWSE: markdown https://docs.example.com/directive" })),
        StatusCode::OK,
    )
    .await?;
    assert!(prompt_resp.events.iter().any(|e| {
        e.kind == "tool.call" && e.payload_json.contains("\"blood_browser\"")
    }));
    assert!(prompt_resp.events.iter().any(|e| {
        e.kind == "tool.result" && e.payload_json.contains("docs.example.com/directive")
    }));

    let browser_log = mock_smortbox.browser_log();
    assert_eq!(browser_log.len(), 3);
    assert!(browser_log.iter().all(|rec| rec.sandbox_id == sandbox_id && rec.auto_wake));
    assert_eq!(browser_log[0].op, "markdown");
    assert_eq!(browser_log[0].payload["url"], "https://docs.example.com/guide");
    assert_eq!(browser_log[1].op, "screenshot");
    assert_eq!(browser_log[2].op, "markdown");
    assert_eq!(browser_log[2].payload["url"], "https://docs.example.com/directive");

    let _closed: ThreadRecord = send_json(
        app,
        Method::POST,
        &format!("/v1/threads/{}/close", cloud_thread.id),
        None,
        StatusCode::OK,
    )
    .await?;
    let sse_text = sse_handle.await??;
    assert!(sse_text.contains("event: tool.call") && sse_text.contains("blood_browser"));
    assert!(sse_text.contains("event: tool.result"));
    Ok(())
}

async fn assert_local_pool_browse_and_env_isolation(
    app: &axum::Router,
    mock_pool: &MockBloodBrowserPoolState,
    ws: &Path,
) -> TestResult<String> {
    let local_thread: ThreadRecord = send_json(
        app,
        Method::POST,
        "/v1/threads",
        Some(json!({
            "title": "Local Blood Browser Thread",
            "harness": "mock",
            "mode": "local",
            "workspace_path": ws,
            "computer_access": "full"
        })),
        StatusCode::CREATED,
    )
    .await?;

    let links_resp: ThreadBrowseResponse = send_json(
        app,
        Method::POST,
        &format!("/v1/threads/{}/browse", local_thread.id),
        Some(json!({
            "op": "links",
            "url": "https://rust-lang.org",
            "selector": "a"
        })),
        StatusCode::OK,
    )
    .await?;
    assert!(links_resp.ok);
    assert_eq!(links_resp.op, "links");
    assert!(links_resp.base64.is_none());
    let parsed_links = links_resp.content.ok_or("expected JSON content for links")?;
    assert_eq!(parsed_links["source"], "pool");
    assert_eq!(parsed_links["url"], "https://rust-lang.org");

    let pdf_resp: ThreadBrowseResponse = send_json(
        app,
        Method::POST,
        &format!("/v1/threads/{}/browse", local_thread.id),
        Some(json!({ "op": "pdf", "url": "https://rust-lang.org" })),
        StatusCode::OK,
    )
    .await?;
    assert!(pdf_resp.ok);
    assert_eq!(pdf_resp.content_type, "application/pdf");
    assert!(pdf_resp.content.is_none());
    let pdf_bytes = base64::Engine::decode(
        &base64::engine::general_purpose::STANDARD,
        pdf_resp.base64.ok_or("expected base64 PDF")?,
    )?;
    assert!(pdf_bytes.starts_with(b"%PDF-1.4"));

    // Local BROWSE: prompt directive routes through the configured pool before turn.completed.
    let local_prompt: PromptResponse = send_json(
        app,
        Method::POST,
        &format!("/v1/threads/{}/prompts", local_thread.id),
        Some(json!({ "prompt": "BROWSE: markdown https://rust-lang.org/learn" })),
        StatusCode::OK,
    )
    .await?;
    let tool_idx = local_prompt
        .events
        .iter()
        .position(|e| e.kind == "tool.result" && e.payload_json.contains("rust-lang.org/learn"))
        .ok_or("expected blood_browser tool.result event")?;
    let done_idx = local_prompt
        .events
        .iter()
        .position(|e| e.kind == "turn.completed")
        .ok_or("expected turn.completed event")?;
    assert!(tool_idx < done_idx);

    let pool_calls = mock_pool.calls();
    assert_eq!(pool_calls.len(), 3);
    assert_eq!(pool_calls[0].op, "links");
    assert_eq!(pool_calls[0].payload["selector"], "a");
    assert_eq!(pool_calls[1].op, "pdf");
    assert_eq!(pool_calls[2].op, "markdown");
    assert_eq!(pool_calls[2].payload["url"], "https://rust-lang.org/learn");

    // Untrusted shell exec must NEVER receive SMORTBOX_BLOOD_BROWSER_TOKEN.
    let exec_resp: ThreadExecResponse = send_json(
        app,
        Method::POST,
        &format!("/v1/threads/{}/exec", local_thread.id),
        Some(json!({ "command": "printf '%s' \"$SMORTBOX_BLOOD_BROWSER_TOKEN\"" })),
        StatusCode::OK,
    )
    .await?;
    assert!(exec_resp.ok);
    assert!(exec_resp.stdout.is_empty());
    Ok(local_thread.id)
}

#[tokio::test]
async fn blood_browser_cloud_sandbox_and_local_pool_with_sse_and_security_guards() -> TestResult {
    let (sbx_addr, mock_smortbox, sbx_task) =
        spawn_mock_smortbox_server(Some(TEST_SMORTBOX_KEY)).await?;
    let (pool_addr, mock_pool, pool_task) =
        spawn_mock_blood_browser_pool(TEST_BLOOD_BROWSER_TOKEN).await?;

    let tmp = TempDir::new()?;
    let ws = tmp.path().join("ws");
    fs::create_dir_all(&ws)?;

    let cfg = RunnerConfig::new(tmp.path().join("runner.sqlite"), ws.clone())
        .with_smortbox(
            format!("http://{sbx_addr}"),
            Some(TEST_SMORTBOX_KEY.to_owned()),
        )
        .with_blood_browser(
            format!("http://{pool_addr}"),
            Some(TEST_BLOOD_BROWSER_TOKEN.to_owned()),
        );
    let app = router(AppState::from_config(&cfg)?);

    let unconfigured_tmp = TempDir::new()?;
    let unconfigured_app = build_test_app(&unconfigured_tmp, &ws, false)?;

    assert_cloud_sandbox_browse_and_sse(&app, &mock_smortbox).await?;
    let local_thread_id =
        assert_local_pool_browse_and_env_isolation(&app, &mock_pool, &ws).await?;
    assert_browse_validation_and_guards(&app, &unconfigured_app, &ws, &local_thread_id).await?;

    sbx_task.abort();
    pool_task.abort();
    Ok(())
}

async fn assert_patch_and_archive_filtering(
    app: &axum::Router,
    thread_id: &str,
    other_thread_id: &str,
) -> TestResult {
    let patched: ThreadRecord = send_json(
        app,
        Method::PATCH,
        &format!("/v1/threads/{thread_id}"),
        Some(json!({
            "title": "Renamed Telemetry Refactor",
            "model": "claude-opus-4-6",
            "effort": "max",
            "computer_access": "full",
            "archived": true
        })),
        StatusCode::OK,
    )
    .await?;
    assert_eq!(patched.title, "Renamed Telemetry Refactor");
    assert_eq!(patched.model, "claude-opus-4-6");
    assert_eq!(patched.effort, EffortLevel::Max);
    assert_eq!(patched.computer_access, ComputerAccess::Full);
    assert!(patched.archived);

    // Blank title is rejected with 400.
    let _blank: Value = send_json(
        app,
        Method::PATCH,
        &format!("/v1/threads/{thread_id}"),
        Some(json!({ "title": "   " })),
        StatusCode::BAD_REQUEST,
    )
    .await?;

    // Default GET /v1/threads hides archived threads; ?include_archived=true reveals them.
    let active_list: Vec<ThreadRecord> =
        send_json(app, Method::GET, "/v1/threads", None, StatusCode::OK).await?;
    assert!(!active_list.iter().any(|t| t.id == thread_id));
    assert!(active_list.iter().any(|t| t.id == other_thread_id));

    let full_list: Vec<ThreadRecord> = send_json(
        app,
        Method::GET,
        "/v1/threads?include_archived=true",
        None,
        StatusCode::OK,
    )
    .await?;
    assert!(full_list.iter().any(|t| t.id == thread_id && t.archived));

    // Verify `thread.updated` event persisted in journal.
    let evs_val: Value = send_json(
        app,
        Method::GET,
        &format!("/v1/threads/{thread_id}/events"),
        None,
        StatusCode::OK,
    )
    .await?;
    assert!(
        evs_val["events"]
            .as_array()
            .ok_or("events array")?
            .iter()
            .any(|e| e["kind"] == "thread.updated"
                && e["payload_json"]
                    .as_str()
                    .is_some_and(|p| p.contains("Renamed Telemetry Refactor")))
    );
    Ok(())
}

async fn assert_search_and_export(
    app: &axum::Router,
    primary_id: &str,
    archived_id: &str,
    commit_sha: &str,
) -> TestResult {
    // Archived thread hidden from search unless include_archived=true.
    let hidden_hits: Vec<ThreadSearchHit> = send_json(
        app,
        Method::GET,
        "/v1/threads/search?q=Telemetry",
        None,
        StatusCode::OK,
    )
    .await?;
    assert!(hidden_hits.is_empty());

    let archived_hits: Vec<ThreadSearchHit> = send_json(
        app,
        Method::GET,
        "/v1/threads/search?q=Telemetry&include_archived=true",
        None,
        StatusCode::OK,
    )
    .await?;
    assert_eq!(archived_hits.len(), 1);
    assert_eq!(archived_hits[0].thread.id, archived_id);
    assert!(archived_hits[0].matched_fields.iter().any(|f| f == "title"));

    // Search matching inside event journal payload returns snippet & match count.
    let event_hits: Vec<ThreadSearchHit> = send_json(
        app,
        Method::GET,
        "/v1/threads/search?q=quantum_flux_capacitor_42",
        None,
        StatusCode::OK,
    )
    .await?;
    assert_eq!(event_hits.len(), 1);
    assert_eq!(event_hits[0].thread.id, primary_id);
    assert!(event_hits[0].matching_events_count >= 1);
    assert!(
        event_hits[0]
            .snippet
            .as_deref()
            .is_some_and(|s| s.contains("quantum_flux_capacitor_42"))
    );

    // Unarchive and confirm search + list restore it.
    let unarchived: ThreadRecord = send_json(
        app,
        Method::PATCH,
        &format!("/v1/threads/{archived_id}"),
        Some(json!({ "archived": false })),
        StatusCode::OK,
    )
    .await?;
    assert!(!unarchived.archived);

    // Export as Markdown (default & explicit format=markdown).
    let md_req = Request::builder()
        .method(Method::GET)
        .uri(format!("/v1/threads/{primary_id}/export?format=markdown"))
        .body(Body::empty())?;
    let md_resp = app.clone().oneshot(md_req).await?;
    assert_eq!(md_resp.status(), StatusCode::OK);
    let ct = md_resp
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    assert!(ct.starts_with("text/markdown"));
    let md_text = String::from_utf8(md_resp.into_body().collect().await?.to_bytes().to_vec())?;
    assert!(md_text.contains("# Primary Export Session"));
    assert!(md_text.contains("quantum_flux_capacitor_42"));
    assert!(md_text.contains(commit_sha));
    assert!(md_text.contains("## Command Guard Approvals"));

    // Export as JSON returns full structured session envelope.
    let json_export: ThreadExportJson = send_json(
        app,
        Method::GET,
        &format!("/v1/threads/{primary_id}/export?format=json"),
        None,
        StatusCode::OK,
    )
    .await?;
    assert_eq!(json_export.thread.id, primary_id);
    assert!(!json_export.events.is_empty());
    assert_eq!(json_export.approvals.len(), 1);
    assert!(!json_export.exported_at.is_empty());

    let _bad_fmt: Value = send_json(
        app,
        Method::GET,
        &format!("/v1/threads/{primary_id}/export?format=xml"),
        None,
        StatusCode::BAD_REQUEST,
    )
    .await?;
    Ok(())
}

#[tokio::test]
async fn thread_patch_archive_full_text_search_and_transcript_export() -> TestResult {
    let tmp = TempDir::new()?;
    let repo_dir = tmp.path().join("repo");
    fs::create_dir_all(&repo_dir)?;
    let _sha = init_temp_git_repo(&repo_dir)?;
    let app = build_test_app(&tmp, &repo_dir, false)?;

    let primary: ThreadRecord = send_json(
        &app,
        Method::POST,
        "/v1/threads",
        Some(json!({
            "title": "Primary Export Session",
            "harness": "mock",
            "mode": "local",
            "workspace_path": repo_dir,
            "computer_access": "ask"
        })),
        StatusCode::CREATED,
    )
    .await?;

    let secondary: ThreadRecord = send_json(
        &app,
        Method::POST,
        "/v1/threads",
        Some(json!({
            "title": "Secondary Scratchpad",
            "harness": "mock",
            "mode": "local",
            "workspace_path": repo_dir
        })),
        StatusCode::CREATED,
    )
    .await?;

    // Populate primary thread with prompt, file edit, approval, and signed commit.
    let _turn: PromptResponse = send_json(
        &app,
        Method::POST,
        &format!("/v1/threads/{}/prompts", primary.id),
        Some(json!({
            "prompt": "Investigate quantum_flux_capacitor_42\nEDIT_FILE:src/lib.rs:pub fn answer() -> u32 { 42 }\n"
        })),
        StatusCode::OK,
    )
    .await?;

    let ask_exec: ThreadExecResponse = send_json(
        &app,
        Method::POST,
        &format!("/v1/threads/{}/exec", primary.id),
        Some(json!({ "command": "touch export-marker.txt" })),
        StatusCode::OK,
    )
    .await?;
    assert!(ask_exec.approval_required);

    let commit: CommitThreadResponse = send_json(
        &app,
        Method::POST,
        &format!("/v1/threads/{}/commit", primary.id),
        Some(json!({
            "message": "feat: verify transcript export",
            "paths": ["src/lib.rs"]
        })),
        StatusCode::OK,
    )
    .await?;

    assert_patch_and_archive_filtering(&app, &secondary.id, &primary.id).await?;
    assert_search_and_export(&app, &primary.id, &secondary.id, &commit.commit_sha).await?;
    Ok(())
}

#[tokio::test]
async fn automation_run_history_records_manual_and_scheduled_executions() -> TestResult {
    let tmp = TempDir::new()?;
    let ws = tmp.path().join("ws");
    fs::create_dir_all(&ws)?;
    let cfg = RunnerConfig::new(tmp.path().join("runner.sqlite"), ws.clone());
    let state = AppState::from_config(&cfg)?;
    let app = router(state.clone());

    let auto: AutomationRecord = send_json(
        &app,
        Method::POST,
        "/v1/automations",
        Some(json!({
            "name": "Hourly Health Sweep",
            "harness": "mock",
            "mode": "local",
            "prompt": "Verify workspace status for scheduled run history",
            "workspace_path": ws,
            "computer_access": "read",
            "interval_seconds": 3600,
            "enabled": true
        })),
        StatusCode::CREATED,
    )
    .await?;

    // Background scheduler executes due automation immediately on initial tick.
    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    let scheduler = spawn_automation_scheduler(state.clone(), shutdown_rx);

    let mut scheduled_runs = Vec::new();
    for _ in 0..40 {
        let runs: Vec<AutomationRunRecord> = send_json(
            &app,
            Method::GET,
            &format!("/v1/automations/{}/runs", auto.id),
            None,
            StatusCode::OK,
        )
        .await?;
        if !runs.is_empty() {
            scheduled_runs = runs;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let _ = shutdown_tx.send(true);
    let _ = scheduler.await;

    assert_eq!(scheduled_runs.len(), 1);
    assert!(scheduled_runs[0].id.starts_with("run_"));
    assert_eq!(scheduled_runs[0].automation_id, auto.id);
    assert_eq!(scheduled_runs[0].trigger, AutomationTrigger::Scheduled);
    assert_eq!(scheduled_runs[0].status, AutomationRunStatus::Ok);
    assert!(scheduled_runs[0].thread_id.is_some());
    assert!(scheduled_runs[0].error.is_none());

    // Manual trigger appends a second run and appears first (newest-first).
    let manual_resp: AutomationRunResponse = send_json(
        &app,
        Method::POST,
        &format!("/v1/automations/{}/run", auto.id),
        None,
        StatusCode::OK,
    )
    .await?;
    assert_eq!(manual_resp.automation.run_count, 2);
    let manual_run = manual_resp.run.ok_or("expected AutomationRunRecord")?;
    assert_eq!(manual_run.trigger, AutomationTrigger::Manual);
    assert_eq!(manual_run.status, AutomationRunStatus::Ok);

    let all_runs: Vec<AutomationRunRecord> = send_json(
        &app,
        Method::GET,
        &format!("/v1/automations/{}/runs?limit=50", auto.id),
        None,
        StatusCode::OK,
    )
    .await?;
    assert_eq!(all_runs.len(), 2);
    assert_eq!(all_runs[0].trigger, AutomationTrigger::Manual);
    assert_eq!(all_runs[0].id, manual_run.id);
    assert_eq!(all_runs[1].trigger, AutomationTrigger::Scheduled);
    assert_eq!(all_runs[1].id, scheduled_runs[0].id);

    let limited: Vec<AutomationRunRecord> = send_json(
        &app,
        Method::GET,
        &format!("/v1/automations/{}/runs?limit=1", auto.id),
        None,
        StatusCode::OK,
    )
    .await?;
    assert_eq!(limited.len(), 1);
    assert_eq!(limited[0].id, manual_run.id);

    let _missing: Value = send_json(
        &app,
        Method::GET,
        "/v1/automations/auto_nonexistent/runs",
        None,
        StatusCode::NOT_FOUND,
    )
    .await?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Wave 6A Tests: Checkpoints & Rollback, Full Thread Forking, Unified File
// Browser (Local Jail + Cloud Proxy), and Prometheus /metrics + Auth
// ---------------------------------------------------------------------------

async fn assert_local_and_nongit_checkpoints(
    app: &axum::Router,
    repo_dir: &Path,
    plain_dir: &Path,
    initial_sha: &str,
) -> TestResult {
    let local_thread: ThreadRecord = send_json(
        app,
        Method::POST,
        "/v1/threads",
        Some(json!({
            "title": "Local Checkpoint Thread",
            "harness": "mock",
            "mode": "local",
            "workspace_path": repo_dir
        })),
        StatusCode::CREATED,
    )
    .await?;

    let sse_handle = spawn_sse_collector(app, &local_thread.id).await?;

    let chk1: CheckpointRecord = send_json(
        app,
        Method::POST,
        &format!("/v1/threads/{}/checkpoints", local_thread.id),
        Some(json!({ "label": "before refactor" })),
        StatusCode::CREATED,
    )
    .await?;
    assert!(chk1.id.starts_with("chk_"));
    assert_eq!(chk1.label, "before refactor");
    assert_eq!(chk1.kind, CheckpointKind::WorkspaceBundle);
    assert_eq!(chk1.files_count, 2);

    // Mutate workspace heavily: edit tracked file, delete README, create extra nested files.
    fs::write(repo_dir.join("src/lib.rs"), "pub fn answer() -> u32 { 999 }\n")?;
    fs::remove_file(repo_dir.join("README.md"))?;
    fs::create_dir_all(repo_dir.join("scratch/nested"))?;
    fs::write(repo_dir.join("scratch/nested/temp.txt"), "remove on rollback\n")?;

    let chk2: CheckpointRecord = send_json(
        app,
        Method::POST,
        &format!("/v1/threads/{}/checkpoints", local_thread.id),
        Some(json!({ "label": "mid refactor" })),
        StatusCode::CREATED,
    )
    .await?;

    let listed: ListCheckpointsResponse = send_json(
        app,
        Method::GET,
        &format!("/v1/threads/{}/checkpoints", local_thread.id),
        None,
        StatusCode::OK,
    )
    .await?;
    assert_eq!(listed.checkpoints.len(), 2);
    assert_eq!(listed.checkpoints[0].id, chk2.id);
    assert_eq!(listed.checkpoints[1].id, chk1.id);

    let restored: RestoreCheckpointResponse = send_json(
        app,
        Method::POST,
        &format!("/v1/threads/{}/checkpoints/{}/restore", local_thread.id, chk1.id),
        None,
        StatusCode::OK,
    )
    .await?;
    assert!(restored.restored);
    assert_eq!(restored.checkpoint.id, chk1.id);
    assert_eq!(restored.files_restored, 2);

    assert_eq!(
        fs::read_to_string(repo_dir.join("src/lib.rs"))?,
        "pub fn answer() -> u32 { 41 }\n"
    );
    assert_eq!(
        fs::read_to_string(repo_dir.join("README.md"))?,
        "# Smortbox Demo\nline two\n"
    );
    assert!(!repo_dir.join("scratch").exists());
    assert_eq!(run_git(repo_dir, &["rev-parse", "HEAD"])?.trim(), initial_sha);

    let _closed: ThreadRecord = send_json(
        app,
        Method::POST,
        &format!("/v1/threads/{}/close", local_thread.id),
        None,
        StatusCode::OK,
    )
    .await?;
    let sse_text = sse_handle.await??;
    assert!(sse_text.contains("event: checkpoint.created"));
    assert!(sse_text.contains("event: checkpoint.restored"));
    assert_nongit_checkpoint_roundtrip(app, plain_dir).await
}

async fn assert_nongit_checkpoint_roundtrip(app: &axum::Router, plain_dir: &Path) -> TestResult {
    // Plain non-git workspace checkpoint & rollback.
    fs::write(plain_dir.join("notes.txt"), "v1 plain\n")?;
    let plain_thread: ThreadRecord = send_json(
        app,
        Method::POST,
        "/v1/threads",
        Some(json!({
            "title": "Non-Git Checkpoint Thread",
            "harness": "mock",
            "mode": "local",
            "workspace_path": plain_dir
        })),
        StatusCode::CREATED,
    )
    .await?;
    let plain_chk: CheckpointRecord = send_json(
        app,
        Method::POST,
        &format!("/v1/threads/{}/checkpoints", plain_thread.id),
        Some(json!({ "label": "clean plain" })),
        StatusCode::CREATED,
    )
    .await?;
    fs::write(plain_dir.join("notes.txt"), "v2 broken\n")?;
    fs::write(plain_dir.join("stray.txt"), "unwanted\n")?;
    let plain_restore: RestoreCheckpointResponse = send_json(
        app,
        Method::POST,
        &format!("/v1/threads/{}/checkpoints/{}/restore", plain_thread.id, plain_chk.id),
        None,
        StatusCode::OK,
    )
    .await?;
    assert!(plain_restore.restored);
    assert_eq!(plain_restore.files_restored, 1);
    assert_eq!(fs::read_to_string(plain_dir.join("notes.txt"))?, "v1 plain\n");
    assert!(!plain_dir.join("stray.txt").exists());
    Ok(())
}

#[tokio::test]
async fn checkpoints_save_and_restore_local_workspace_and_cloud_vm_snapshot() -> TestResult {
    let (sbx_addr, mock_state, sbx_task) =
        spawn_mock_smortbox_server(Some(TEST_SMORTBOX_KEY)).await?;
    let tmp = TempDir::new()?;
    let repo_dir = tmp.path().join("repo");
    let plain_dir = tmp.path().join("plain-ws");
    fs::create_dir_all(&repo_dir)?;
    fs::create_dir_all(&plain_dir)?;
    let initial_sha = init_temp_git_repo(&repo_dir)?;

    let app = build_test_app_with_smortbox(
        &tmp,
        &repo_dir,
        false,
        &format!("http://{sbx_addr}"),
        Some(TEST_SMORTBOX_KEY),
    )?;

    assert_local_and_nongit_checkpoints(&app, &repo_dir, &plain_dir, &initial_sha).await?;

    // Cloud Sandbox VM snapshot checkpoint & instant in-place restore.
    let cloud_thread: ThreadRecord = send_json(
        &app,
        Method::POST,
        "/v1/threads",
        Some(json!({
            "title": "Cloud Snapshot Thread",
            "harness": "mock",
            "mode": "cloud",
            "computer_access": "full"
        })),
        StatusCode::CREATED,
    )
    .await?;
    let sandbox_id = cloud_thread.sandbox_id.clone().ok_or("expected sandbox_id")?;
    mock_state.put_sandbox_file(&sandbox_id, "/work/app.rs", b"fn v() -> u32 { 1 }\n".to_vec());

    let vm_chk: CheckpointRecord = send_json(
        &app,
        Method::POST,
        &format!("/v1/threads/{}/checkpoints", cloud_thread.id),
        Some(json!({ "label": "Before Cloud Upgrade" })),
        StatusCode::CREATED,
    )
    .await?;
    assert!(vm_chk.id.starts_with("chk_"));
    assert_eq!(vm_chk.kind, CheckpointKind::VmSnapshot);
    assert!(vm_chk.ref_value.starts_with("snap-mock-"));

    let snaps = mock_state.snapshot_log();
    assert_eq!(snaps.len(), 1);
    assert_eq!(snaps[0].sandbox_id, sandbox_id);
    assert_eq!(snaps[0].snapshot_id, vm_chk.ref_value);
    assert_eq!(snaps[0].name, "before-cloud-upgrade");

    // Mutate cloud sandbox filesystem after snapshot, then roll back via restore.
    mock_state.put_sandbox_file(&sandbox_id, "/work/app.rs", b"fn v() -> u32 { 2 }\n".to_vec());
    mock_state.put_sandbox_file(&sandbox_id, "/work/extra.txt", b"post-snap\n".to_vec());

    let vm_restore: RestoreCheckpointResponse = send_json(
        &app,
        Method::POST,
        &format!("/v1/threads/{}/checkpoints/{}/restore", cloud_thread.id, vm_chk.id),
        None,
        StatusCode::OK,
    )
    .await?;
    assert!(vm_restore.restored);
    assert_eq!(vm_restore.checkpoint.id, vm_chk.id);

    let restores = mock_state.restore_log();
    assert_eq!(restores.len(), 1);
    assert_eq!(restores[0].sandbox_id, sandbox_id);
    assert_eq!(restores[0].snapshot_id, vm_chk.ref_value);
    assert_eq!(
        mock_state.sandbox_file(&sandbox_id, "/work/app.rs"),
        Some(b"fn v() -> u32 { 1 }\n".to_vec())
    );
    assert_eq!(mock_state.sandbox_file(&sandbox_id, "/work/extra.txt"), None);

    sbx_task.abort();
    Ok(())
}

async fn assert_git_worktree_thread_fork(app: &axum::Router, repo_dir: &Path) -> TestResult {
    let parent: ThreadRecord = send_json(
        app,
        Method::POST,
        "/v1/threads",
        Some(json!({
            "title": "Primary Refactor Thread",
            "harness": "mock",
            "mode": "local",
            "workspace_path": repo_dir
        })),
        StatusCode::CREATED,
    )
    .await?;

    let turn1: PromptResponse = send_json(
        app,
        Method::POST,
        &format!("/v1/threads/{}/prompts", parent.id),
        Some(json!({ "prompt": "Step one alpha baseline" })),
        StatusCode::OK,
    )
    .await?;
    let cutoff_seq = turn1
        .events
        .last()
        .map(|e| e.seq)
        .ok_or("expected turn1 events")?;

    let _turn2: PromptResponse = send_json(
        app,
        Method::POST,
        &format!("/v1/threads/{}/prompts", parent.id),
        Some(json!({ "prompt": "Step two beta excluded from fork" })),
        StatusCode::OK,
    )
    .await?;

    // Uncommitted working tree changes: staged + unstaged + untracked.
    fs::write(repo_dir.join("README.md"), "# Smortbox Demo\nstaged fork line\n")?;
    run_git(repo_dir, &["add", "README.md"])?;
    fs::write(repo_dir.join("src/lib.rs"), "pub fn answer() -> u32 { 88 }\n")?;
    fs::create_dir_all(repo_dir.join("notes"))?;
    fs::write(repo_dir.join("notes/fork-me.txt"), "carried into worktree fork\n")?;

    let parent_sse = spawn_sse_collector(app, &parent.id).await?;

    let forked: ForkThreadResponse = send_json(
        app,
        Method::POST,
        &format!("/v1/threads/{}/fork", parent.id),
        Some(json!({
            "title": "Alternative Codex Strategy",
            "harness": "codex",
            "up_to_event_id": cutoff_seq
        })),
        StatusCode::CREATED,
    )
    .await?;

    assert_eq!(forked.forked_from, parent.id);
    assert!(!forked.thread.is_side_chat);
    assert_eq!(forked.thread.parent_thread_id.as_deref(), Some(parent.id.as_str()));
    assert_eq!(forked.thread.title, "Alternative Codex Strategy");
    assert_eq!(forked.thread.harness, HarnessKind::Codex);
    assert_eq!(forked.thread.mode, ExecutionMode::Worktree);
    assert_ne!(Path::new(&forked.thread.workspace_path), repo_dir);
    assert!(
        forked
            .thread
            .git_branch
            .as_deref()
            .is_some_and(|b| b.starts_with("smortbox/"))
    );
    assert!(forked.copied_events >= 2);

    // First-class thread appears in default GET /v1/threads listing.
    let active_threads: Vec<ThreadRecord> =
        send_json(app, Method::GET, "/v1/threads", None, StatusCode::OK).await?;
    assert!(active_threads.iter().any(|t| t.id == forked.thread.id));

    assert_forked_worktree_files_and_events(app, repo_dir, &parent.id, &forked, parent_sse).await
}

async fn assert_forked_worktree_files_and_events(
    app: &axum::Router,
    repo_dir: &Path,
    parent_id: &str,
    forked: &ForkThreadResponse,
    parent_sse: tokio::task::JoinHandle<TestResult<String>>,
) -> TestResult {
    // Verify forked worktree received exact uncommitted changes and is isolated from parent.
    let wt_path = Path::new(&forked.thread.workspace_path);
    assert_eq!(
        fs::read_to_string(wt_path.join("README.md"))?,
        "# Smortbox Demo\nstaged fork line\n"
    );
    assert_eq!(
        fs::read_to_string(wt_path.join("src/lib.rs"))?,
        "pub fn answer() -> u32 { 88 }\n"
    );
    assert_eq!(
        fs::read_to_string(wt_path.join("notes/fork-me.txt"))?,
        "carried into worktree fork\n"
    );
    fs::write(wt_path.join("src/lib.rs"), "pub fn answer() -> u32 { 101 }\n")?;
    assert_eq!(
        fs::read_to_string(repo_dir.join("src/lib.rs"))?,
        "pub fn answer() -> u32 { 88 }\n"
    );

    // Verify event history respects up_to_event_id and includes thread.forked.
    let child_events_val: Value = send_json(
        app,
        Method::GET,
        &format!("/v1/threads/{}/events", forked.thread.id),
        None,
        StatusCode::OK,
    )
    .await?;
    let child_events = child_events_val["events"].as_array().ok_or("events array")?;
    assert!(child_events.iter().any(|e| {
        e["payload_json"]
            .as_str()
            .is_some_and(|p| p.contains("Step one alpha baseline"))
    }));
    assert!(!child_events.iter().any(|e| {
        e["payload_json"]
            .as_str()
            .is_some_and(|p| p.contains("Step two beta excluded from fork"))
    }));
    assert!(child_events.iter().any(|e| e["kind"] == "thread.forked"));

    let _closed: ThreadRecord = send_json(
        app,
        Method::POST,
        &format!("/v1/threads/{parent_id}/close"),
        None,
        StatusCode::OK,
    )
    .await?;
    let parent_sse_text = parent_sse.await??;
    assert!(parent_sse_text.contains("event: thread.forked"));
    assert!(parent_sse_text.contains(&forked.thread.id));
    Ok(())
}

#[tokio::test]
async fn full_thread_fork_clones_history_and_forks_git_worktree_and_cloud_vm() -> TestResult {
    let (sbx_addr, mock_state, sbx_task) =
        spawn_mock_smortbox_server(Some(TEST_SMORTBOX_KEY)).await?;
    let tmp = TempDir::new()?;
    let repo_dir = tmp.path().join("repo");
    let plain_dir = tmp.path().join("plain");
    fs::create_dir_all(&repo_dir)?;
    fs::create_dir_all(&plain_dir)?;
    let _sha = init_temp_git_repo(&repo_dir)?;

    let app = build_test_app_with_smortbox(
        &tmp,
        &repo_dir,
        true,
        &format!("http://{sbx_addr}"),
        Some(TEST_SMORTBOX_KEY),
    )?;

    assert_git_worktree_thread_fork(&app, &repo_dir).await?;

    // Non-git plain directory fork copies workspace into isolated sibling dir.
    fs::write(plain_dir.join("draft.txt"), "plain-workspace-content\n")?;
    let plain_parent: ThreadRecord = send_json(
        &app,
        Method::POST,
        "/v1/threads",
        Some(json!({
            "title": "Plain Dir Parent",
            "harness": "mock",
            "mode": "local",
            "workspace_path": plain_dir
        })),
        StatusCode::CREATED,
    )
    .await?;
    let plain_fork: ForkThreadResponse = send_json(
        &app,
        Method::POST,
        &format!("/v1/threads/{}/fork", plain_parent.id),
        None,
        StatusCode::CREATED,
    )
    .await?;
    assert_eq!(plain_fork.thread.mode, ExecutionMode::Local);
    assert_ne!(Path::new(&plain_fork.thread.workspace_path), plain_dir.as_path());
    assert_eq!(
        fs::read_to_string(Path::new(&plain_fork.thread.workspace_path).join("draft.txt"))?,
        "plain-workspace-content\n"
    );

    // Cloud Sandbox thread fork invokes live POST /v1/sandboxes/{id}/fork (count=1).
    let cloud_parent: ThreadRecord = send_json(
        &app,
        Method::POST,
        "/v1/threads",
        Some(json!({
            "title": "Cloud Parent VM",
            "harness": "mock",
            "mode": "cloud",
            "computer_access": "full"
        })),
        StatusCode::CREATED,
    )
    .await?;
    let parent_sid = cloud_parent.sandbox_id.clone().ok_or("expected cloud sandbox_id")?;
    mock_state.put_sandbox_file(&parent_sid, "/work/state.txt", b"parent-vm-state\n".to_vec());

    let cloud_fork: ForkThreadResponse = send_json(
        &app,
        Method::POST,
        &format!("/v1/threads/{}/fork", cloud_parent.id),
        Some(json!({ "title": "Cloud Forked VM" })),
        StatusCode::CREATED,
    )
    .await?;
    assert!(!cloud_fork.thread.is_side_chat);
    assert_eq!(cloud_fork.thread.mode, ExecutionMode::Cloud);
    assert_eq!(cloud_fork.forked_from, cloud_parent.id);
    let forked_sid = cloud_fork
        .thread
        .sandbox_id
        .clone()
        .ok_or("expected forked cloud sandbox_id")?;
    assert_ne!(forked_sid, parent_sid);

    let fork_log = mock_state.fork_log();
    assert_eq!(fork_log.len(), 1);
    assert_eq!(fork_log[0].parent_id, parent_sid);
    assert_eq!(fork_log[0].count, 1);
    assert_eq!(fork_log[0].child_ids, vec![forked_sid.clone()]);
    assert_eq!(
        mock_state.sandbox_file(&forked_sid, "/work/state.txt"),
        Some(b"parent-vm-state\n".to_vec())
    );
    // Isolation: mutating forked VM does not alter parent VM.
    mock_state.put_sandbox_file(&forked_sid, "/work/state.txt", b"forked-vm-state\n".to_vec());
    assert_eq!(
        mock_state.sandbox_file(&parent_sid, "/work/state.txt"),
        Some(b"parent-vm-state\n".to_vec())
    );

    sbx_task.abort();
    Ok(())
}

async fn assert_local_file_browser_and_jail(
    app: &axum::Router,
    ws: &Path,
    outside_secret: &Path,
) -> TestResult<String> {
    fs::create_dir_all(ws.join("src"))?;
    fs::create_dir_all(ws.join("assets"))?;
    fs::write(ws.join("README.md"), "# Workspace Browser\n")?;
    fs::write(ws.join("src/main.rs"), "fn main() { println!(\"ok\"); }\n")?;
    fs::write(ws.join("assets/logo.png"), TINY_PNG_BYTES)?;
    fs::write(ws.join("huge.bin"), vec![b'A'; 2 * 1024 * 1024 + 1])?;

    #[cfg(unix)]
    std::os::unix::fs::symlink(outside_secret, ws.join("escape_link"))?;

    let local_thread: ThreadRecord = send_json(
        app,
        Method::POST,
        "/v1/threads",
        Some(json!({
            "title": "Local File Browser Thread",
            "harness": "mock",
            "mode": "local",
            "workspace_path": ws,
            "computer_access": "ask"
        })),
        StatusCode::CREATED,
    )
    .await?;

    let root_listing: ListFilesResponse = send_json(
        app,
        Method::GET,
        &format!("/v1/threads/{}/files", local_thread.id),
        None,
        StatusCode::OK,
    )
    .await?;
    assert_eq!(root_listing.path, ".");
    assert!(root_listing.entries.iter().any(|e| e.name == "src" && e.is_dir));
    assert!(root_listing.entries.iter().any(|e| e.name == "README.md" && !e.is_dir));
    assert!(!root_listing.entries.iter().any(|e| e.name == "escape_link"));

    let src_listing: ListFilesResponse = send_json(
        app,
        Method::GET,
        &format!("/v1/threads/{}/files?path=src", local_thread.id),
        None,
        StatusCode::OK,
    )
    .await?;
    assert_eq!(src_listing.path, "src");
    assert_eq!(src_listing.entries.len(), 1);
    assert_eq!(src_listing.entries[0].path, "src/main.rs");

    let text_file: FileContentResponse = send_json(
        app,
        Method::GET,
        &format!("/v1/threads/{}/files/content?path=src/main.rs", local_thread.id),
        None,
        StatusCode::OK,
    )
    .await?;
    assert!(!text_file.is_binary);
    assert!(text_file.base64.is_none());
    assert_eq!(
        text_file.content.as_deref(),
        Some("fn main() { println!(\"ok\"); }\n")
    );

    let bin_file: FileContentResponse = send_json(
        app,
        Method::GET,
        &format!("/v1/threads/{}/files/content?path=assets/logo.png", local_thread.id),
        None,
        StatusCode::OK,
    )
    .await?;
    assert!(bin_file.is_binary);
    assert!(bin_file.content.is_none());
    assert_eq!(bin_file.bytes_len, TINY_PNG_BYTES.len());
    let decoded = base64::Engine::decode(
        &base64::engine::general_purpose::STANDARD,
        bin_file.base64.ok_or("expected base64 PNG")?,
    )?;
    assert_eq!(decoded, TINY_PNG_BYTES);

    assert_local_file_jail_rejections(app, &local_thread.id).await?;
    Ok(local_thread.id)
}

async fn assert_local_file_jail_rejections(app: &axum::Router, thread_id: &str) -> TestResult {
    // Path traversal, absolute path, symlink escape, and 2 MiB size cap enforcement.
    for bad_uri in [
        format!("/v1/threads/{thread_id}/files?path=.."),
        format!("/v1/threads/{thread_id}/files/content?path=../outside-secret.txt"),
        format!("/v1/threads/{thread_id}/files/content?path=/etc/passwd"),
    ] {
        let _bad: Value =
            send_json(app, Method::GET, &bad_uri, None, StatusCode::BAD_REQUEST).await?;
    }

    #[cfg(unix)]
    {
        let _esc: Value = send_json(
            app,
            Method::GET,
            &format!("/v1/threads/{thread_id}/files/content?path=escape_link"),
            None,
            StatusCode::FORBIDDEN,
        )
        .await?;
    }

    let _too_big: Value = send_json(
        app,
        Method::GET,
        &format!("/v1/threads/{thread_id}/files/content?path=huge.bin"),
        None,
        StatusCode::PAYLOAD_TOO_LARGE,
    )
    .await?;
    Ok(())
}

async fn fetch_metrics_raw(
    app: &axum::Router,
    auth_header: Option<(&str, &str)>,
) -> TestResult<(StatusCode, String, String)> {
    let mut builder = Request::builder().method(Method::GET).uri("/metrics");
    if let Some((k, v)) = auth_header {
        builder = builder.header(k, v);
    }
    let resp = app.clone().oneshot(builder.body(Body::empty())?).await?;
    let status = resp.status();
    let content_type = resp
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    let body = String::from_utf8(resp.into_body().collect().await?.to_bytes().to_vec())?;
    Ok((status, content_type, body))
}

fn parse_metric_u64(metrics: &str, metric_line_prefix: &str) -> TestResult<u64> {
    let line = metrics
        .lines()
        .find(|l| l.starts_with(metric_line_prefix))
        .ok_or_else(|| format!("missing metric `{metric_line_prefix}` in:\n{metrics}"))?;
    let val_str = line
        .split_whitespace()
        .nth(1)
        .ok_or_else(|| format!("malformed metric line `{line}`"))?;
    Ok(val_str.parse::<u64>()?)
}

async fn assert_prometheus_metrics_and_token_gate(
    app: &axum::Router,
    tmp: &TempDir,
    repo_dir: &Path,
    local_thread_id: &str,
) -> TestResult {
    // Seed worktree thread, archive it, create a checkpoint, pending approval, and automation run.
    let wt_thread: ThreadRecord = send_json(
        app,
        Method::POST,
        "/v1/threads",
        Some(json!({
            "title": "Archived Worktree Metric Thread",
            "harness": "mock",
            "mode": "worktree",
            "workspace_path": repo_dir
        })),
        StatusCode::CREATED,
    )
    .await?;
    let _archived: ThreadRecord = send_json(
        app,
        Method::PATCH,
        &format!("/v1/threads/{}", wt_thread.id),
        Some(json!({ "archived": true })),
        StatusCode::OK,
    )
    .await?;
    let _chk: CheckpointRecord = send_json(
        app,
        Method::POST,
        &format!("/v1/threads/{}/checkpoints", wt_thread.id),
        Some(json!({ "label": "metrics-chk" })),
        StatusCode::CREATED,
    )
    .await?;
    let ask_exec: ThreadExecResponse = send_json(
        app,
        Method::POST,
        &format!("/v1/threads/{local_thread_id}/exec"),
        Some(json!({ "command": "touch metrics-pending-approval.txt" })),
        StatusCode::OK,
    )
    .await?;
    assert!(ask_exec.approval_required);

    let auto: AutomationRecord = send_json(
        app,
        Method::POST,
        "/v1/automations",
        Some(json!({
            "name": "Metrics Probe Automation",
            "harness": "mock",
            "mode": "local",
            "prompt": "Collect metrics probe",
            "workspace_path": repo_dir,
            "interval_seconds": 3600,
            "enabled": true
        })),
        StatusCode::CREATED,
    )
    .await?;
    let _run: AutomationRunResponse = send_json(
        app,
        Method::POST,
        &format!("/v1/automations/{}/run", auto.id),
        None,
        StatusCode::OK,
    )
    .await?;

    let (status1, ct1, body1) = fetch_metrics_raw(app, None).await?;
    assert_eq!(status1, StatusCode::OK);
    assert_eq!(ct1, "text/plain; version=0.0.4; charset=utf-8");

    assert!(parse_metric_u64(&body1, "smortbox_runner_threads_total{mode=\"local\"}")? >= 2);
    assert_eq!(
        parse_metric_u64(&body1, "smortbox_runner_threads_total{mode=\"worktree\"}")?,
        1
    );
    assert_eq!(
        parse_metric_u64(&body1, "smortbox_runner_threads_total{mode=\"cloud\"}")?,
        1
    );
    assert_eq!(
        parse_metric_u64(&body1, "smortbox_runner_archived_threads_total ")?,
        1
    );
    assert_eq!(parse_metric_u64(&body1, "smortbox_runner_checkpoints_total ")?, 1);
    assert_eq!(parse_metric_u64(&body1, "smortbox_runner_approvals_pending ")?, 1);
    assert_eq!(parse_metric_u64(&body1, "smortbox_runner_automations_total ")?, 1);
    assert_eq!(
        parse_metric_u64(&body1, "smortbox_runner_automation_runs_total ")?,
        1
    );
    let reqs1 = parse_metric_u64(&body1, "smortbox_runner_http_requests_total ")?;
    assert!(reqs1 >= 8);
    let _uptime = parse_metric_u64(&body1, "smortbox_runner_uptime_seconds ")?;

    let (status2, _, body2) = fetch_metrics_raw(app, None).await?;
    assert_eq!(status2, StatusCode::OK);
    let reqs2 = parse_metric_u64(&body2, "smortbox_runner_http_requests_total ")?;
    assert_eq!(reqs2, reqs1 + 1);

    assert_metrics_runner_token_gate(tmp, repo_dir).await
}

async fn assert_metrics_runner_token_gate(tmp: &TempDir, repo_dir: &Path) -> TestResult {
    // When RUNNER_TOKEN is configured, /metrics requires valid token while /healthz stays open.
    let gated_cfg = RunnerConfig::new(tmp.path().join("gated.sqlite"), repo_dir.to_path_buf())
        .with_runner_token(Some("runner-secret-tok-42".to_owned()));
    let gated_app = router(AppState::from_config(&gated_cfg)?);

    let health: Value =
        send_json(&gated_app, Method::GET, "/healthz", None, StatusCode::OK).await?;
    assert_eq!(health["status"], "ok");

    let (unauth, _, _) = fetch_metrics_raw(&gated_app, None).await?;
    assert_eq!(unauth, StatusCode::UNAUTHORIZED);
    let (wrong, _, _) = fetch_metrics_raw(
        &gated_app,
        Some(("authorization", "Bearer wrong-token")),
    )
    .await?;
    assert_eq!(wrong, StatusCode::UNAUTHORIZED);
    let (bearer_ok, bearer_ct, bearer_body) = fetch_metrics_raw(
        &gated_app,
        Some(("authorization", "Bearer runner-secret-tok-42")),
    )
    .await?;
    assert_eq!(bearer_ok, StatusCode::OK);
    assert_eq!(bearer_ct, "text/plain; version=0.0.4; charset=utf-8");
    assert!(bearer_body.contains("smortbox_runner_http_requests_total "));

    let (hdr_ok, _, _) = fetch_metrics_raw(
        &gated_app,
        Some(("x-runner-token", "runner-secret-tok-42")),
    )
    .await?;
    assert_eq!(hdr_ok, StatusCode::OK);
    Ok(())
}

#[tokio::test]
async fn workspace_file_browser_local_jail_and_cloud_proxy_plus_prometheus_metrics() -> TestResult {
    let (sbx_addr, mock_state, sbx_task) =
        spawn_mock_smortbox_server(Some(TEST_SMORTBOX_KEY)).await?;
    let tmp = TempDir::new()?;
    let ws = tmp.path().join("browser-ws");
    let repo_dir = tmp.path().join("metrics-repo");
    fs::create_dir_all(&ws)?;
    fs::create_dir_all(&repo_dir)?;
    let _sha = init_temp_git_repo(&repo_dir)?;
    let outside_secret = tmp.path().join("outside-secret.txt");
    fs::write(&outside_secret, "do-not-leak\n")?;

    let app = build_test_app_with_smortbox(
        &tmp,
        &ws,
        false,
        &format!("http://{sbx_addr}"),
        Some(TEST_SMORTBOX_KEY),
    )?;

    let local_thread_id = assert_local_file_browser_and_jail(&app, &ws, &outside_secret).await?;

    // Cloud workspace file browser proxy through live SandboxClient.
    let cloud_thread: ThreadRecord = send_json(
        &app,
        Method::POST,
        "/v1/threads",
        Some(json!({
            "title": "Cloud File Browser Thread",
            "harness": "mock",
            "mode": "cloud"
        })),
        StatusCode::CREATED,
    )
    .await?;
    let sandbox_id = cloud_thread.sandbox_id.clone().ok_or("expected sandbox_id")?;
    mock_state.put_sandbox_file(
        &sandbox_id,
        "/work/src/cloud.rs",
        b"pub fn cloud() -> bool { true }\n".to_vec(),
    );
    mock_state.put_sandbox_file(&sandbox_id, "/work/img.png", TINY_PNG_BYTES.to_vec());

    let cloud_root: ListFilesResponse = send_json(
        &app,
        Method::GET,
        &format!("/v1/threads/{}/files", cloud_thread.id),
        None,
        StatusCode::OK,
    )
    .await?;
    assert_eq!(cloud_root.path, "/work");
    assert!(cloud_root.entries.iter().any(|e| e.name == "src" && e.is_dir));
    assert!(cloud_root.entries.iter().any(|e| e.name == "img.png" && !e.is_dir));
    assert!(
        mock_state
            .list_files_log()
            .iter()
            .any(|(sid, p)| sid == &sandbox_id && p == "/work")
    );

    let cloud_text: FileContentResponse = send_json(
        &app,
        Method::GET,
        &format!("/v1/threads/{}/files/content?path=src/cloud.rs", cloud_thread.id),
        None,
        StatusCode::OK,
    )
    .await?;
    assert!(!cloud_text.is_binary);
    assert_eq!(cloud_text.path, "/work/src/cloud.rs");
    assert_eq!(
        cloud_text.content.as_deref(),
        Some("pub fn cloud() -> bool { true }\n")
    );

    let cloud_bin: FileContentResponse = send_json(
        &app,
        Method::GET,
        &format!("/v1/threads/{}/files/content?path=/work/img.png", cloud_thread.id),
        None,
        StatusCode::OK,
    )
    .await?;
    assert!(cloud_bin.is_binary);
    assert_eq!(cloud_bin.bytes_len, TINY_PNG_BYTES.len());
    let cloud_png = base64::Engine::decode(
        &base64::engine::general_purpose::STANDARD,
        cloud_bin.base64.ok_or("expected cloud base64 PNG")?,
    )?;
    assert_eq!(cloud_png, TINY_PNG_BYTES);

    let _bad_cloud: Value = send_json(
        &app,
        Method::GET,
        &format!("/v1/threads/{}/files/content?path=../etc/passwd", cloud_thread.id),
        None,
        StatusCode::BAD_REQUEST,
    )
    .await?;

    assert_prometheus_metrics_and_token_gate(&app, &tmp, &repo_dir, &local_thread_id).await?;

    sbx_task.abort();
    Ok(())
}
