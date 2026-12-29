//! Multi-harness AI coding agent adapter abstraction.
//!
//! Builds native CLI invocations for `ClaudeCode`, `Codex`, `OpenCode`, `Pi`,
//! `Gemini`, `Cursor`, `Hermes`, and a deterministic `Mock` harness while
//! preserving BYOS logins, injecting CPU/thread isolation environment variables,
//! stripping runner control tokens, and parsing structured streaming JSON output.

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt as _, BufReader};
use tokio::process::Command;
use tokio::sync::watch;

use crate::git::validate_relative_path;
use crate::guard::{CommandGuard, ComputerAccess, GuardDecision, GuardVerdict};

/// Supported AI coding agent harnesses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HarnessKind {
    ClaudeCode,
    Codex,
    #[serde(rename = "opencode")]
    OpenCode,
    Pi,
    Gemini,
    Cursor,
    Hermes,
    Mock,
}

impl HarnessKind {
    /// Returns every supported harness kind in canonical display order.
    #[must_use]
    pub const fn all() -> [Self; 8] {
        [
            Self::ClaudeCode,
            Self::Codex,
            Self::OpenCode,
            Self::Pi,
            Self::Gemini,
            Self::Cursor,
            Self::Hermes,
            Self::Mock,
        ]
    }

    /// Returns the canonical snake-case identifier.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ClaudeCode => "claude_code",
            Self::Codex => "codex",
            Self::OpenCode => "opencode",
            Self::Pi => "pi",
            Self::Gemini => "gemini",
            Self::Cursor => "cursor",
            Self::Hermes => "hermes",
            Self::Mock => "mock",
        }
    }

    /// Human-friendly harness name.
    #[must_use]
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::ClaudeCode => "Claude Code",
            Self::Codex => "Codex",
            Self::OpenCode => "OpenCode",
            Self::Pi => "Pi",
            Self::Gemini => "Gemini CLI",
            Self::Cursor => "Cursor Agent",
            Self::Hermes => "Hermes",
            Self::Mock => "Mock Harness",
        }
    }

    /// Native CLI binary invoked for this harness.
    #[must_use]
    pub const fn binary(self) -> &'static str {
        match self {
            Self::ClaudeCode => "claude",
            Self::Codex => "codex",
            Self::OpenCode => "opencode",
            Self::Pi => "pi",
            Self::Gemini => "gemini",
            Self::Cursor => "cursor-agent",
            Self::Hermes => "hermes",
            Self::Mock => "mock",
        }
    }

    /// Default model identifier used when a thread omits an explicit model.
    #[must_use]
    pub const fn default_model(self) -> &'static str {
        match self {
            Self::ClaudeCode | Self::Pi | Self::Cursor => "claude-sonnet-4-6",
            Self::Codex => "gpt-5.3-codex",
            Self::OpenCode => "anthropic/claude-sonnet-4-6",
            Self::Gemini => "gemini-2.5-pro",
            Self::Hermes => "hermes-3-llama-3.1-70b",
            Self::Mock => "mock-deterministic-v1",
        }
    }

    /// Known BYOS auth file paths relative to a sandbox home/auth mount.
    #[must_use]
    pub fn auth_paths(self) -> Vec<String> {
        let paths: &[&str] = match self {
            Self::ClaudeCode => &[".claude.json", ".claude/.credentials.json"],
            Self::Codex => &[".codex/auth.json"],
            Self::OpenCode => &[".config/opencode/auth.json", ".local/share/opencode/auth.json"],
            Self::Pi => &[".pi/agent/auth.json"],
            Self::Gemini => &[".gemini/oauth_creds.json", ".gemini/google_accounts.json"],
            Self::Cursor => &[".cursor/auth.json"],
            Self::Hermes => &[".hermes/auth.json"],
            Self::Mock => &[".mock/auth.json"],
        };
        paths.iter().map(|s| (*s).to_owned()).collect()
    }

    /// Builds a [`HarnessDescriptor`] including local binary availability detection.
    #[must_use]
    pub fn descriptor(self) -> HarnessDescriptor {
        let available = self == Self::Mock || binary_on_path(self.binary());
        HarnessDescriptor {
            kind: self,
            display_name: self.display_name().to_owned(),
            binary: self.binary().to_owned(),
            default_model: self.default_model().to_owned(),
            supports_resume: true,
            supports_streaming_json: true,
            auth_paths: self.auth_paths(),
            available,
        }
    }
}

impl fmt::Display for HarnessKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for HarnessKind {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "claude_code" | "claude-code" | "claude" => Ok(Self::ClaudeCode),
            "codex" => Ok(Self::Codex),
            "opencode" | "open_code" | "open-code" => Ok(Self::OpenCode),
            "pi" => Ok(Self::Pi),
            "gemini" | "gemini_cli" | "gemini-cli" => Ok(Self::Gemini),
            "cursor" | "cursor_agent" | "cursor-agent" => Ok(Self::Cursor),
            "hermes" => Ok(Self::Hermes),
            "mock" => Ok(Self::Mock),
            other => Err(format!("unsupported harness: {other}")),
        }
    }
}

/// Public capabilities metadata returned by `GET /v1/harnesses`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HarnessDescriptor {
    pub kind: HarnessKind,
    pub display_name: String,
    pub binary: String,
    pub default_model: String,
    pub supports_resume: bool,
    pub supports_streaming_json: bool,
    pub auth_paths: Vec<String>,
    pub available: bool,
}

/// Environment variables stripped from every harness child process so runner
/// control-plane credentials and host signing keys never leak into agents.
pub const STRIPPED_CONTROL_ENV_VARS: &[&str] = &[
    "SMORTBOX_CONTROL_TOKEN",
    "SMORTBOX_ADMIN_TOKEN",
    "SMORTBOX_RUNNER_TOKEN",
    "RUNNER_TOKEN",
    "SMORTBOX_API_TOKEN",
    "SMORTBOX_BLOOD_BROWSER_TOKEN",
    "SMORTBOX_SIGNING_KEY",
    "SMORTBOX_SIGNING_KEY_PATH",
    "SMORTBOX_MASTER_KEY",
    "RUNNER_ADMIN_SECRET",
];

/// Returns `true` when `kind` and `access` represent a trusted native harness
/// eligible to receive an explicitly configured `SMORTBOX_BLOOD_BROWSER_TOKEN`.
#[must_use]
pub const fn is_trusted_browser_harness(kind: HarnessKind, access: ComputerAccess) -> bool {
    !matches!(kind, HarnessKind::Mock) && !matches!(access, ComputerAccess::Off)
}

/// Concrete CLI invocation prepared for a harness turn.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HarnessInvocation {
    pub program: String,
    pub args: Vec<String>,
    pub env_set: BTreeMap<String, String>,
    pub env_remove: Vec<String>,
    pub cwd: PathBuf,
}

/// Parameters required to execute a single prompt turn on a harness.
#[derive(Debug, Clone)]
pub struct HarnessTurnRequest {
    pub thread_id: String,
    pub harness: HarnessKind,
    pub model: String,
    pub effort: String,
    pub mode: String,
    pub prompt: String,
    pub workspace_path: PathBuf,
    pub native_session_id: Option<String>,
    pub computer_access: ComputerAccess,
    pub extra_env: BTreeMap<String, String>,
    pub simulate_external: bool,
}

/// Normalized streaming events produced by any harness adapter.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum HarnessEvent {
    SessionInitialized {
        native_session_id: String,
        invocation_program: String,
        invocation_args: Vec<String>,
    },
    AssistantDelta {
        text: String,
    },
    ToolCall {
        tool: String,
        command: Option<String>,
        arguments: Value,
    },
    GuardEvaluated {
        command: String,
        decision: GuardDecision,
    },
    ToolResult {
        tool: String,
        ok: bool,
        output: String,
    },
    FileEdited {
        path: String,
        summary: String,
    },
    TurnCompleted {
        summary: String,
        native_session_id: Option<String>,
    },
    Error {
        message: String,
    },
}

impl HarnessEvent {
    /// Returns the event journal `kind` string for SQLite/SSE persistence.
    #[must_use]
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::SessionInitialized { .. } => "session.initialized",
            Self::AssistantDelta { .. } => "assistant.delta",
            Self::ToolCall { .. } => "tool.call",
            Self::GuardEvaluated { .. } => "guard.evaluated",
            Self::ToolResult { .. } => "tool.result",
            Self::FileEdited { .. } => "file.edited",
            Self::TurnCompleted { .. } => "turn.completed",
            Self::Error { .. } => "harness.error",
        }
    }
}

/// Final summary returned after executing a harness turn.
#[derive(Debug, Clone)]
pub struct HarnessTurnOutcome {
    pub native_session_id: Option<String>,
    pub guard_blocked: bool,
    pub interrupted: bool,
}

/// Builds a native CLI invocation with safe isolation environment variables while
/// preserving BYOS logins and stripping runner control tokens.
#[must_use]
pub fn build_invocation(req: &HarnessTurnRequest) -> HarnessInvocation {
    let args = build_harness_args(req);
    let mut env_set = build_safe_isolation_env(&req.extra_env);
    env_set.insert("SMORTBOX_THREAD_ID".to_owned(), req.thread_id.clone());
    env_set.insert("SMORTBOX_HARNESS".to_owned(), req.harness.as_str().to_owned());
    env_set.insert(
        "SMORTBOX_COMPUTER_ACCESS".to_owned(),
        req.computer_access.as_str().to_owned(),
    );

    // Only forward `SMORTBOX_BLOOD_BROWSER_TOKEN` into explicitly trusted native harness
    // child processes when a Blood Browser URL is also configured; never forward into mock
    // harnesses, simulated runs, computer_access=off threads, or untrusted shell prompts.
    if is_trusted_browser_harness(req.harness, req.computer_access)
        && !req.simulate_external
        && env_set.contains_key("SMORTBOX_BLOOD_BROWSER_URL")
        && let Some(token) = req
            .extra_env
            .get("SMORTBOX_BLOOD_BROWSER_TOKEN")
            .map(|t| t.trim())
            .filter(|t| !t.is_empty())
    {
        env_set.insert("SMORTBOX_BLOOD_BROWSER_TOKEN".to_owned(), token.to_owned());
    }

    let env_remove = STRIPPED_CONTROL_ENV_VARS
        .iter()
        .map(|s| (*s).to_owned())
        .collect();

    HarnessInvocation {
        program: req.harness.binary().to_owned(),
        args,
        env_set,
        env_remove,
        cwd: req.workspace_path.clone(),
    }
}

fn build_harness_args(req: &HarnessTurnRequest) -> Vec<String> {
    let mut args = Vec::new();
    match req.harness {
        HarnessKind::ClaudeCode => {
            args.extend(["-p", req.prompt.as_str(), "--output-format", "stream-json", "--verbose"].map(ToOwned::to_owned));
            push_opt_flag(&mut args, "--model", non_empty(&req.model));
            push_opt_flag(&mut args, "--resume", req.native_session_id.as_deref());
        }
        HarnessKind::Codex => {
            args.push("exec".to_owned());
            push_opt_flag(&mut args, "resume", req.native_session_id.as_deref());
            args.push("--json".to_owned());
            push_opt_flag(&mut args, "--model", non_empty(&req.model));
            args.push(req.prompt.clone());
        }
        HarnessKind::OpenCode => {
            args.extend(["run", "--format", "json"].map(ToOwned::to_owned));
            push_opt_flag(&mut args, "--model", non_empty(&req.model));
            push_opt_flag(&mut args, "--session", req.native_session_id.as_deref());
            args.push(req.prompt.clone());
        }
        HarnessKind::Pi => {
            args.extend(["--mode", "json"].map(ToOwned::to_owned));
            push_opt_flag(&mut args, "--model", non_empty(&req.model));
            push_opt_flag(&mut args, "--session", req.native_session_id.as_deref());
            args.extend(["-p".to_owned(), req.prompt.clone()]);
        }
        HarnessKind::Gemini => {
            args.extend(["--output-format", "stream-json"].map(ToOwned::to_owned));
            push_opt_flag(&mut args, "--model", non_empty(&req.model));
            push_opt_flag(&mut args, "--resume", req.native_session_id.as_deref());
            args.extend(["-p".to_owned(), req.prompt.clone()]);
        }
        HarnessKind::Cursor => {
            args.extend(["-p", "--output-format", "stream-json"].map(ToOwned::to_owned));
            push_opt_flag(&mut args, "--model", non_empty(&req.model));
            push_opt_flag(&mut args, "--resume", req.native_session_id.as_deref());
            args.push(req.prompt.clone());
        }
        HarnessKind::Hermes => {
            args.extend(["chat", "--json"].map(ToOwned::to_owned));
            push_opt_flag(&mut args, "--model", non_empty(&req.model));
            push_opt_flag(&mut args, "--session", req.native_session_id.as_deref());
            args.push(req.prompt.clone());
        }
        HarnessKind::Mock => {
            args.extend([
                "--model".to_owned(),
                req.model.clone(),
                "--effort".to_owned(),
                req.effort.clone(),
                req.prompt.clone(),
            ]);
        }
    }
    args
}

fn non_empty(s: &str) -> Option<&str> {
    (!s.is_empty()).then_some(s)
}

fn push_opt_flag(args: &mut Vec<String>, flag: &str, value: Option<&str>) {
    if let Some(val) = value {
        args.push(flag.to_owned());
        args.push(val.to_owned());
    }
}

/// Builds the isolation environment map without overwriting BYOS auth paths or tokens.
#[must_use]
pub fn build_safe_isolation_env(
    extra_env: &BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();
    env.insert("OMP_NUM_THREADS".to_owned(), "1".to_owned());
    env.insert("OPENBLAS_NUM_THREADS".to_owned(), "1".to_owned());
    env.insert("MKL_NUM_THREADS".to_owned(), "1".to_owned());
    env.insert("RAYON_NUM_THREADS".to_owned(), "2".to_owned());
    env.insert("PYTHON_CPU_COUNT".to_owned(), "2".to_owned());
    env.insert("CI".to_owned(), "true".to_owned());
    env.insert("NO_COLOR".to_owned(), "1".to_owned());

    for (k, v) in extra_env {
        if !STRIPPED_CONTROL_ENV_VARS.contains(&k.as_str()) {
            env.insert(k.clone(), v.clone());
        }
    }
    env
}

/// Parses one NDJSON or plain-text output line from any supported harness into normalized events.
#[must_use]
pub fn parse_stream_line(kind: HarnessKind, line: &str) -> Vec<HarnessEvent> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }

    let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
        return vec![HarnessEvent::AssistantDelta {
            text: trimmed.to_owned(),
        }];
    };

    let mut events = Vec::new();
    let event_type = val.get("type").and_then(Value::as_str).unwrap_or_default();

    if let Some(sid) = extract_session_id(&val)
        && matches!(event_type, "system" | "thread.started" | "session" | "init")
    {
        events.push(HarnessEvent::SessionInitialized {
            native_session_id: sid,
            invocation_program: kind.binary().to_owned(),
            invocation_args: Vec::new(),
        });
    }

    if let Some(ev) = parse_typed_event(&val, event_type) {
        events.push(ev);
    }

    events
}

fn extract_session_id(val: &Value) -> Option<String> {
    val.get("session_id")
        .or_else(|| val.get("thread_id"))
        .or_else(|| val.get("sessionId"))
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
}

fn parse_typed_event(val: &Value, event_type: &str) -> Option<HarnessEvent> {
    match event_type {
        "tool_use" | "tool_call" | "command_execution" => {
            let tool = val
                .get("name")
                .or_else(|| val.get("tool"))
                .and_then(Value::as_str)
                .unwrap_or("shell")
                .to_owned();
            let arguments = val
                .get("input")
                .or_else(|| val.get("arguments"))
                .cloned()
                .unwrap_or_else(|| json!({}));
            let command = val
                .get("command")
                .and_then(Value::as_str)
                .or_else(|| arguments.get("command").and_then(Value::as_str))
                .map(ToOwned::to_owned);
            Some(HarnessEvent::ToolCall {
                tool,
                command,
                arguments,
            })
        }
        "tool_result" => {
            let tool = val
                .get("tool")
                .or_else(|| val.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("tool")
                .to_owned();
            let ok = val
                .get("is_error")
                .and_then(Value::as_bool)
                .is_none_or(|is_err| !is_err);
            let output = val
                .get("output")
                .or_else(|| val.get("content"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            Some(HarnessEvent::ToolResult { tool, ok, output })
        }
        "file_edit" | "file_edited" => Some(HarnessEvent::FileEdited {
            path: val
                .get("path")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            summary: val
                .get("summary")
                .and_then(Value::as_str)
                .unwrap_or("file updated")
                .to_owned(),
        }),
        "result" | "turn.completed" | "done" => Some(HarnessEvent::TurnCompleted {
            summary: val
                .get("result")
                .or_else(|| val.get("summary"))
                .and_then(Value::as_str)
                .unwrap_or("turn completed")
                .to_owned(),
            native_session_id: extract_session_id(val),
        }),
        "error" => Some(HarnessEvent::Error {
            message: val
                .get("message")
                .or_else(|| val.get("error"))
                .and_then(Value::as_str)
                .unwrap_or("harness reported an error")
                .to_owned(),
        }),
        _ => extract_text_payload(val).map(|text| HarnessEvent::AssistantDelta { text }),
    }
}

fn extract_text_payload(val: &Value) -> Option<String> {
    if let Some(s) = val.get("text").and_then(Value::as_str) {
        return Some(s.to_owned());
    }
    if let Some(s) = val.get("delta").and_then(Value::as_str) {
        return Some(s.to_owned());
    }
    if let Some(s) = val.get("content").and_then(Value::as_str) {
        return Some(s.to_owned());
    }
    if let Some(arr) = val
        .get("message")
        .and_then(|m| m.get("content"))
        .and_then(Value::as_array)
    {
        let joined: String = arr
            .iter()
            .filter_map(|item| item.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("");
        if !joined.is_empty() {
            return Some(joined);
        }
    }
    None
}

/// Executes a prompt turn against the selected harness, streaming normalized events
/// via `emit` and enforcing Command Guard on shell tool invocations.
pub async fn execute_turn<F>(
    req: &HarnessTurnRequest,
    cancel_rx: &mut watch::Receiver<bool>,
    mut emit: F,
) -> HarnessTurnOutcome
where
    F: FnMut(HarnessEvent),
{
    let invocation = build_invocation(req);

    if req.harness == HarnessKind::Mock || req.simulate_external {
        return execute_deterministic_turn(req, &invocation, cancel_rx, &mut emit).await;
    }

    execute_native_cli_turn(req, &invocation, cancel_rx, &mut emit).await
}

async fn execute_deterministic_turn<F>(
    req: &HarnessTurnRequest,
    invocation: &HarnessInvocation,
    cancel_rx: &mut watch::Receiver<bool>,
    emit: &mut F,
) -> HarnessTurnOutcome
where
    F: FnMut(HarnessEvent),
{
    let native_session_id = req.native_session_id.clone().unwrap_or_else(|| {
        format!("{}-sess-{}", req.harness.as_str(), req.thread_id)
    });

    emit(HarnessEvent::SessionInitialized {
        native_session_id: native_session_id.clone(),
        invocation_program: invocation.program.clone(),
        invocation_args: invocation.args.clone(),
    });

    if *cancel_rx.borrow() {
        return HarnessTurnOutcome {
            native_session_id: Some(native_session_id),
            guard_blocked: false,
            interrupted: true,
        };
    }

    let intro_line = json!({
        "type": "assistant_delta",
        "text": format!(
            "[{} | model={} | mode={}] analyzing prompt: {}",
            req.harness.display_name(),
            req.model,
            req.mode,
            req.prompt
        )
    })
    .to_string();
    emit_parsed(req.harness, &intro_line, emit);

    let guard_blocked = handle_mock_run_cmd(req, emit);

    if let Some(edit_spec) = extract_directive(&req.prompt, "EDIT_FILE:") {
        handle_mock_edit_file(req, &edit_spec, emit).await;
    } else if extract_directive(&req.prompt, "BROWSE:").is_some() {
        // Executed asynchronously by the runner's Blood Browser router before turn completion.
    } else if !guard_blocked {
        emit(HarnessEvent::ToolCall {
            tool: "inspect_workspace".to_owned(),
            command: Some("git status --short".to_owned()),
            arguments: json!({ "workspace": req.workspace_path }),
        });
        emit(HarnessEvent::ToolResult {
            tool: "inspect_workspace".to_owned(),
            ok: true,
            output: format!("workspace {} ready", req.workspace_path.display()),
        });
    }

    if *cancel_rx.borrow() {
        return HarnessTurnOutcome {
            native_session_id: Some(native_session_id),
            guard_blocked,
            interrupted: true,
        };
    }

    let final_delta = json!({
        "type": "assistant_delta",
        "text": format!(
            "[{}] completed turn in {} mode (effort={})",
            req.harness.display_name(),
            req.mode,
            req.effort
        )
    })
    .to_string();
    emit_parsed(req.harness, &final_delta, emit);

    let done_line = json!({
        "type": "turn.completed",
        "summary": format!("{} turn finished", req.harness.display_name()),
        "session_id": native_session_id
    })
    .to_string();
    emit_parsed(req.harness, &done_line, emit);

    HarnessTurnOutcome {
        native_session_id: Some(native_session_id),
        guard_blocked,
        interrupted: false,
    }
}

fn emit_parsed<F: FnMut(HarnessEvent)>(kind: HarnessKind, line: &str, emit: &mut F) {
    for ev in parse_stream_line(kind, line) {
        emit(ev);
    }
}

fn handle_mock_run_cmd<F: FnMut(HarnessEvent)>(req: &HarnessTurnRequest, emit: &mut F) -> bool {
    let Some(cmd) = extract_directive(&req.prompt, "RUN_CMD:") else {
        return false;
    };
    let tool_line = json!({
        "type": "tool_call",
        "tool": "shell",
        "command": cmd,
        "arguments": { "command": cmd }
    })
    .to_string();
    emit_parsed(req.harness, &tool_line, emit);

    let decision = CommandGuard::evaluate(&cmd, req.computer_access);
    let verdict = decision.verdict;
    emit(HarnessEvent::GuardEvaluated {
        command: cmd.clone(),
        decision,
    });

    match verdict {
        GuardVerdict::Block => {
            emit(HarnessEvent::ToolResult {
                tool: "shell".to_owned(),
                ok: false,
                output: format!("command blocked by Command Guard: {cmd}"),
            });
            true
        }
        GuardVerdict::Ask => {
            emit(HarnessEvent::ToolResult {
                tool: "shell".to_owned(),
                ok: false,
                output: format!("command requires human approval under ask mode: {cmd}"),
            });
            false
        }
        GuardVerdict::Allow => {
            emit(HarnessEvent::ToolResult {
                tool: "shell".to_owned(),
                ok: true,
                output: format!("executed safe command: {cmd}"),
            });
            false
        }
    }
}

async fn handle_mock_edit_file<F: FnMut(HarnessEvent)>(
    req: &HarnessTurnRequest,
    edit_spec: &str,
    emit: &mut F,
) {
    let Some((rel_path, content)) = edit_spec.split_once(':') else {
        return;
    };
    let rel_path = rel_path.trim();
    emit(HarnessEvent::ToolCall {
        tool: "write_file".to_owned(),
        command: None,
        arguments: json!({ "path": rel_path, "bytes": content.len() }),
    });

    if let Err(err) = validate_relative_path(rel_path) {
        emit(HarnessEvent::ToolResult {
            tool: "write_file".to_owned(),
            ok: false,
            output: err.to_string(),
        });
        return;
    }

    let target = req.workspace_path.join(rel_path);
    let write_res = async {
        if let Some(parent) = target.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        tokio::fs::write(&target, content.as_bytes()).await
    }
    .await;

    match write_res {
        Ok(()) => {
            emit(HarnessEvent::FileEdited {
                path: rel_path.to_owned(),
                summary: format!("wrote {} bytes to {rel_path}", content.len()),
            });
            emit(HarnessEvent::ToolResult {
                tool: "write_file".to_owned(),
                ok: true,
                output: format!("updated {rel_path}"),
            });
        }
        Err(err) => {
            emit(HarnessEvent::ToolResult {
                tool: "write_file".to_owned(),
                ok: false,
                output: format!("failed to write {rel_path}: {err}"),
            });
        }
    }
}

async fn execute_native_cli_turn<F>(
    req: &HarnessTurnRequest,
    invocation: &HarnessInvocation,
    cancel_rx: &mut watch::Receiver<bool>,
    emit: &mut F,
) -> HarnessTurnOutcome
where
    F: FnMut(HarnessEvent),
{
    let mut cmd = Command::new(&invocation.program);
    cmd.args(&invocation.args)
        .current_dir(&invocation.cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    for removed in &invocation.env_remove {
        cmd.env_remove(removed);
    }
    for (k, v) in &invocation.env_set {
        cmd.env(k, v);
    }

    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(err) => {
            emit(HarnessEvent::Error {
                message: format!(
                    "failed to spawn harness binary `{}`: {err}",
                    invocation.program
                ),
            });
            return HarnessTurnOutcome {
                native_session_id: req.native_session_id.clone(),
                guard_blocked: false,
                interrupted: false,
            };
        }
    };

    let mut native_session_id = req.native_session_id.clone();
    let mut guard_blocked = false;
    let mut interrupted = false;

    if let Some(stdout) = child.stdout.take() {
        let mut lines = BufReader::new(stdout).lines();
        loop {
            tokio::select! {
                changed = cancel_rx.changed() => {
                    if changed.is_ok() && *cancel_rx.borrow() {
                        let _ = child.kill().await;
                        interrupted = true;
                        break;
                    }
                }
                next = lines.next_line() => {
                    match next {
                        Ok(Some(line)) => {
                            if handle_cli_stdout_line(
                                req,
                                &line,
                                &mut native_session_id,
                                emit,
                            ) {
                                guard_blocked = true;
                                let _ = child.kill().await;
                                break;
                            }
                        }
                        Ok(None) => break,
                        Err(err) => {
                            emit(HarnessEvent::Error {
                                message: format!("error reading harness stdout: {err}"),
                            });
                            break;
                        }
                    }
                }
            }
        }
    }

    finalize_cli_exit(
        req,
        child.wait().await,
        native_session_id.as_deref(),
        interrupted,
        guard_blocked,
        emit,
    );

    HarnessTurnOutcome {
        native_session_id,
        guard_blocked,
        interrupted,
    }
}

fn handle_cli_stdout_line<F: FnMut(HarnessEvent)>(
    req: &HarnessTurnRequest,
    line: &str,
    native_session_id: &mut Option<String>,
    emit: &mut F,
) -> bool {
    for ev in parse_stream_line(req.harness, line) {
        if let HarnessEvent::SessionInitialized {
            native_session_id: ref sid,
            ..
        } = ev
        {
            *native_session_id = Some(sid.clone());
        }
        if let HarnessEvent::TurnCompleted {
            native_session_id: Some(ref sid),
            ..
        } = ev
        {
            *native_session_id = Some(sid.clone());
        }
        if let HarnessEvent::ToolCall {
            command: Some(ref shell_cmd),
            ..
        } = ev
        {
            let decision = CommandGuard::evaluate(shell_cmd, req.computer_access);
            let blocked = decision.verdict == GuardVerdict::Block;
            emit(HarnessEvent::GuardEvaluated {
                command: shell_cmd.clone(),
                decision,
            });
            if blocked {
                return true;
            }
        }
        emit(ev);
    }
    false
}

fn finalize_cli_exit<F: FnMut(HarnessEvent)>(
    req: &HarnessTurnRequest,
    status: std::io::Result<std::process::ExitStatus>,
    native_session_id: Option<&str>,
    interrupted: bool,
    guard_blocked: bool,
    emit: &mut F,
) {
    if interrupted || guard_blocked {
        return;
    }
    match status {
        Ok(proc_status) if proc_status.success() => {
            emit(HarnessEvent::TurnCompleted {
                summary: format!("{} exited cleanly", req.harness.display_name()),
                native_session_id: native_session_id.map(ToOwned::to_owned),
            });
        }
        Ok(proc_status) => {
            emit(HarnessEvent::Error {
                message: format!(
                    "{} exited with status {proc_status}",
                    req.harness.display_name()
                ),
            });
        }
        Err(err) => {
            emit(HarnessEvent::Error {
                message: format!("failed waiting for harness process: {err}"),
            });
        }
    }
}

pub(crate) fn extract_directive(prompt: &str, prefix: &str) -> Option<String> {
    for line in prompt.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            return Some(rest.trim().to_owned());
        }
    }
    prompt
        .find(prefix)
        .map(|idx| prompt[idx + prefix.len()..].trim().to_owned())
}

fn binary_on_path(binary: &str) -> bool {
    let Some(path_var) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path_var).any(|dir| {
        let candidate = dir.join(binary);
        is_executable_file(&candidate)
    })
}

#[cfg(unix)]
fn is_executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::metadata(path)
        .is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111) != 0)
}

#[cfg(not(unix))]
fn is_executable_file(path: &Path) -> bool {
    path.is_file()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_req(kind: HarnessKind, access: ComputerAccess, simulate: bool) -> HarnessTurnRequest {
        let mut extra_env = BTreeMap::new();
        extra_env.insert(
            "SMORTBOX_BLOOD_BROWSER_URL".to_owned(),
            "http://127.0.0.1:9223".to_owned(),
        );
        extra_env.insert(
            "SMORTBOX_BLOOD_BROWSER_TOKEN".to_owned(),
            "secret-browser-tok".to_owned(),
        );
        HarnessTurnRequest {
            thread_id: "thr_test".to_owned(),
            harness: kind,
            model: kind.default_model().to_owned(),
            effort: "medium".to_owned(),
            mode: "local".to_owned(),
            prompt: "check docs".to_owned(),
            workspace_path: PathBuf::from("."),
            native_session_id: None,
            computer_access: access,
            extra_env,
            simulate_external: simulate,
        }
    }

    #[test]
    fn injects_browser_url_but_gates_browser_token_to_trusted_harnesses() {
        // Trusted native harness receives both URL and explicitly configured token.
        let trusted = build_invocation(&sample_req(
            HarnessKind::ClaudeCode,
            ComputerAccess::Ask,
            false,
        ));
        assert_eq!(
            trusted.env_set.get("SMORTBOX_BLOOD_BROWSER_URL").map(String::as_str),
            Some("http://127.0.0.1:9223")
        );
        assert_eq!(
            trusted.env_set.get("SMORTBOX_BLOOD_BROWSER_TOKEN").map(String::as_str),
            Some("secret-browser-tok")
        );

        // Mock harness, simulated external harness, and computer_access=off never receive token.
        for req in [
            sample_req(HarnessKind::Mock, ComputerAccess::Full, false),
            sample_req(HarnessKind::ClaudeCode, ComputerAccess::Off, false),
            sample_req(HarnessKind::Codex, ComputerAccess::Full, true),
        ] {
            let inv = build_invocation(&req);
            assert_eq!(
                inv.env_set.get("SMORTBOX_BLOOD_BROWSER_URL").map(String::as_str),
                Some("http://127.0.0.1:9223")
            );
            assert!(!inv.env_set.contains_key("SMORTBOX_BLOOD_BROWSER_TOKEN"));
            assert!(
                inv.env_remove
                    .iter()
                    .any(|v| v == "SMORTBOX_BLOOD_BROWSER_TOKEN")
            );
        }

        // Untrusted shell isolation env always strips SMORTBOX_BLOOD_BROWSER_TOKEN.
        let req = sample_req(HarnessKind::ClaudeCode, ComputerAccess::Full, false);
        let shell_env = build_safe_isolation_env(&req.extra_env);
        assert!(!shell_env.contains_key("SMORTBOX_BLOOD_BROWSER_TOKEN"));
    }
}
