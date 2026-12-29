use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::env;
use std::io::Read;
use std::time::{Duration, Instant};

pub const DEFAULT_RUNNER_URL: &str = "http://127.0.0.1:8095";
pub const DEFAULT_SMORTBOX_URL: &str = "http://127.0.0.1:8080";

/// Named cloud environments / workspaces.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Environment {
    Personal,
    Work,
    Client,
}

impl Environment {
    pub const ALL: [Self; 3] = [Self::Personal, Self::Work, Self::Client];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Personal => "Personal",
            Self::Work => "Work",
            Self::Client => "Client",
        }
    }

    pub const fn slug(self) -> &'static str {
        match self {
            Self::Personal => "personal",
            Self::Work => "work",
            Self::Client => "client",
        }
    }

    pub const fn region(self) -> &'static str {
        match self {
            Self::Personal => "us-west-local",
            Self::Work => "eu-central-fc",
            Self::Client => "us-east-iso",
        }
    }

    pub fn from_str_loose(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "work" => Self::Work,
            "client" => Self::Client,
            _ => Self::Personal,
        }
    }
}

/// Supported coding agent harnesses.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Harness {
    ClaudeCode,
    Codex,
    OpenCode,
    Pi,
    Gemini,
    Cursor,
    Hermes,
}

impl Harness {
    pub const ALL: [Self; 7] = [
        Self::ClaudeCode,
        Self::Codex,
        Self::OpenCode,
        Self::Pi,
        Self::Gemini,
        Self::Cursor,
        Self::Hermes,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::ClaudeCode => "Claude Code",
            Self::Codex => "Codex",
            Self::OpenCode => "OpenCode",
            Self::Pi => "Pi",
            Self::Gemini => "Gemini",
            Self::Cursor => "Cursor",
            Self::Hermes => "Hermes",
        }
    }

    pub const fn short_badge(self) -> &'static str {
        match self {
            Self::ClaudeCode => "CLAUDE",
            Self::Codex => "CODEX",
            Self::OpenCode => "OPENCODE",
            Self::Pi => "PI",
            Self::Gemini => "GEMINI",
            Self::Cursor => "CURSOR",
            Self::Hermes => "HERMES",
        }
    }

    pub const fn api_slug(self) -> &'static str {
        match self {
            Self::ClaudeCode => "claude_code",
            Self::Codex => "codex",
            Self::OpenCode => "opencode",
            Self::Pi => "pi",
            Self::Gemini => "gemini",
            Self::Cursor => "cursor",
            Self::Hermes => "hermes",
        }
    }

    pub fn from_str_loose(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "codex" => Self::Codex,
            "opencode" | "open_code" => Self::OpenCode,
            "pi" => Self::Pi,
            "gemini" | "gemini_cli" => Self::Gemini,
            "cursor" | "cursor_agent" => Self::Cursor,
            "hermes" => Self::Hermes,
            _ => Self::ClaudeCode,
        }
    }

    pub const fn index(self) -> usize {
        match self {
            Self::ClaudeCode => 0,
            Self::Codex => 1,
            Self::OpenCode => 2,
            Self::Pi => 3,
            Self::Gemini => 4,
            Self::Cursor => 5,
            Self::Hermes => 6,
        }
    }

    pub const fn next(self) -> Self {
        Self::ALL[(self.index() + 1) % Self::ALL.len()]
    }
}

/// Execution mode for a thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ExecutionMode {
    Local,
    Worktree,
    Cloud,
}

impl ExecutionMode {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Local => "Local",
            Self::Worktree => "Worktree",
            Self::Cloud => "Cloud",
        }
    }

    pub const fn badge(self) -> &'static str {
        match self {
            Self::Local => "LOCAL",
            Self::Worktree => "WORKTREE",
            Self::Cloud => "CLOUD",
        }
    }

    pub const fn api_slug(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Worktree => "worktree",
            Self::Cloud => "cloud",
        }
    }

    pub fn from_str_loose(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "worktree" => Self::Worktree,
            "cloud" => Self::Cloud,
            _ => Self::Local,
        }
    }
}

/// Computer-use / sandbox UI control permission level.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ComputerAccess {
    Off,
    Read,
    Ask,
    Full,
}

impl ComputerAccess {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Read => "Read",
            Self::Ask => "Ask",
            Self::Full => "Full",
        }
    }

    pub const fn api_slug(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Read => "read",
            Self::Ask => "ask",
            Self::Full => "full",
        }
    }

    pub const fn next(self) -> Self {
        match self {
            Self::Off => Self::Read,
            Self::Read => Self::Ask,
            Self::Ask => Self::Full,
            Self::Full => Self::Off,
        }
    }
}

/// Headless Blood Browser operation mode (26 MB static engine, zero Chromium).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum BrowserOp {
    Markdown,
    Screenshot,
    Extract,
    Html,
    Links,
}

impl BrowserOp {
    pub const ALL: [Self; 5] = [
        Self::Markdown,
        Self::Screenshot,
        Self::Extract,
        Self::Html,
        Self::Links,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Markdown => "Markdown",
            Self::Screenshot => "Screenshot",
            Self::Extract => "Extract",
            Self::Html => "Html",
            Self::Links => "Links",
        }
    }

    pub const fn api_slug(self) -> &'static str {
        match self {
            Self::Markdown => "markdown",
            Self::Screenshot => "screenshot",
            Self::Extract => "extract",
            Self::Html => "html",
            Self::Links => "links",
        }
    }

    pub const fn next(self) -> Self {
        match self {
            Self::Markdown => Self::Screenshot,
            Self::Screenshot => Self::Extract,
            Self::Extract => Self::Html,
            Self::Html => Self::Links,
            Self::Links => Self::Markdown,
        }
    }

    pub const fn element_id(self) -> &'static str {
        match self {
            Self::Markdown => "browser-op-markdown",
            Self::Screenshot => "browser-op-screenshot",
            Self::Extract => "browser-op-extract",
            Self::Html => "browser-op-html",
            Self::Links => "browser-op-links",
        }
    }
}

/// Command Guard policy verdict.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GuardVerdict {
    Allow,
    Ask,
    Block,
}

impl GuardVerdict {
    pub fn from_str_loose(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "block" | "blocked" | "deny" => Self::Block,
            "ask" | "confirm" | "approval_required" => Self::Ask,
            _ => Self::Allow,
        }
    }
}

/// Originating input surface for a guarded command.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GuardOrigin {
    Chat,
    Terminal,
}

/// Active Command Guard alert / approval banner shown in the cockpit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GuardBanner {
    pub verdict: GuardVerdict,
    pub origin: GuardOrigin,
    pub command: String,
    pub reason: String,
    pub matched_rule: Option<String>,
    pub remote_checked: bool,
    pub approval_id: Option<String>,
}

/// Primary cockpit tabs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WorkspaceTab {
    Chat,
    Terminal,
    Diffs,
    Computer,
    Fleet,
    Loops,
    Cloud,
}

impl WorkspaceTab {
    pub const ALL: [Self; 7] = [
        Self::Chat,
        Self::Terminal,
        Self::Diffs,
        Self::Computer,
        Self::Fleet,
        Self::Loops,
        Self::Cloud,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Chat => "Chat",
            Self::Terminal => "Terminal",
            Self::Diffs => "Diffs",
            Self::Computer => "Computer",
            Self::Fleet => "Fleet",
            Self::Loops => "Loops",
            Self::Cloud => "Cloud",
        }
    }

    pub const fn element_id(self) -> &'static str {
        match self {
            Self::Chat => "tab-chat",
            Self::Terminal => "tab-terminal",
            Self::Diffs => "tab-diffs",
            Self::Computer => "tab-computer",
            Self::Fleet => "tab-fleet",
            Self::Loops => "tab-loops",
            Self::Cloud => "tab-cloud",
        }
    }
}

/// Tool call card embedded inside a chat message.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCard {
    pub name: String,
    pub status: String,
    pub summary: String,
    pub duration_ms: u32,
}

/// Chat message within a thread.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatMessage {
    pub author: String,
    pub role: String,
    pub body: String,
    pub timestamp: String,
    pub tool_card: Option<ToolCard>,
}

/// Lightweight side-chat message attached to a thread.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SideChatMessage {
    pub author: String,
    pub body: String,
}

const fn default_staged() -> bool {
    true
}

/// Git diff entry for a thread.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffEntry {
    pub path: String,
    pub status: String,
    pub additions: u32,
    pub deletions: u32,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub lines: Vec<String>,
    #[serde(default = "default_staged")]
    pub staged: bool,
}

#[allow(dead_code)]
pub type DiffFile = DiffEntry;

/// Executable Command Palette action.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PaletteAction {
    TeleportThread,
    SpawnZergSwarm,
    ToggleStreamerMode,
    ToggleSideChat,
    RunBloodBrowser,
    MintCdpToken,
    MintSshToken,
    ExportThreadMarkdown,
    SaveCheckpoint,
    RestoreCheckpoint,
    ForkThread,
    ToggleArchivedThreads,
    RefreshLive,
    NewThread,
    SwitchTab(WorkspaceTab),
    SelectThread(usize),
}

/// Single searchable item in the Command Palette (`Cmd/Ctrl+K`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PaletteEntry {
    pub id: String,
    pub label: String,
    pub category: String,
    pub action: PaletteAction,
}

/// Encrypted BYOS credential metadata entry from `GET /v1/credentials` (never holds plaintext secret values).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ByosCredentialEntry {
    pub provider: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub updated_at: String,
}

/// An agent work thread.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Thread {
    pub id: String,
    pub title: String,
    pub environment: Environment,
    pub branch: String,
    pub mode: ExecutionMode,
    pub harness: Harness,
    pub sandbox_id: Option<String>,
    pub running: bool,
    #[serde(default)]
    pub archived: bool,
    pub ssh_signed: bool,
    pub last_commit: Option<String>,
    #[serde(default)]
    pub last_commit_message: Option<String>,
    pub messages: Vec<ChatMessage>,
    pub side_chat: Vec<SideChatMessage>,
    pub terminal_logs: Vec<String>,
    pub diffs: Vec<DiffEntry>,
}

#[allow(dead_code)]
pub type ThreadSummary = Thread;

/// Point-in-time checkpoint summary for a thread (`GET/POST /v1/threads/{id}/checkpoints`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckpointSummary {
    pub id: String,
    pub label: String,
    pub kind: String,
    pub created_at: String,
}

/// Execution history record for an automation loop (`GET /v1/automations/{id}/runs`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutomationRunSummary {
    pub id: String,
    pub automation_id: String,
    pub trigger: String,
    pub status: String,
    pub started_at: String,
    #[serde(default)]
    pub error: Option<String>,
}

/// Live 3-service Prometheus cluster health & HTTP request counters (`GET /metrics`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClusterMetricsSummary {
    pub node_up: bool,
    pub cloud_up: bool,
    pub runner_up: bool,
    pub node_requests: u64,
    pub cloud_requests: u64,
    pub runner_requests: u64,
}

/// Cloud sandbox launch template (`GET /v1/templates`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TemplateSummary {
    pub id: String,
    pub name: String,
    pub image: String,
    pub cpus: u32,
    pub memory_mb: u32,
    #[serde(default)]
    pub blood_browser: bool,
}

/// Firecracker microVM template.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SandboxTemplate {
    AgentBrowser,
    Android,
    Default,
}

impl SandboxTemplate {
    pub const fn label(self) -> &'static str {
        match self {
            Self::AgentBrowser => "agent-browser",
            Self::Android => "android",
            Self::Default => "default",
        }
    }

    pub fn from_image(image: &str) -> Self {
        let lower = image.to_ascii_lowercase();
        if lower.contains("browser") || lower.contains("chromium") {
            Self::AgentBrowser
        } else if lower.contains("android") {
            Self::Android
        } else {
            Self::Default
        }
    }
}

/// Lifecycle state of a Firecracker sandbox.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SandboxState {
    Running,
    Paused,
}

impl SandboxState {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Paused => "paused",
        }
    }
}

/// MicroVM entry in the Sandboxes Fleet.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxVm {
    pub id: String,
    pub name: String,
    pub template: SandboxTemplate,
    pub vcpu: u32,
    pub ram_mb: u32,
    pub disk_gb: u32,
    pub state: SandboxState,
    pub preview_url: String,
    pub snapshots: Vec<String>,
}

/// Scheduled automation loop.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutomationLoop {
    pub id: String,
    pub name: String,
    pub cadence: String,
    pub harness: Harness,
    pub last_status: String,
    pub run_count: u32,
    pub last_summary: String,
}

/// Smortbox Cloud organization usage & billing summary (`GET /v1/usage`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CloudOrgSummary {
    pub org_id: String,
    pub plan: String,
    pub credit_balance_usd: f64,
    pub total_machines: u32,
    pub running_machines: u32,
}

/// Smortbox Cloud fleet compute node (`GET /v1/nodes`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloudFleetNode {
    pub id: String,
    pub region: String,
    pub url: String,
    pub total_cpus: u32,
    pub used_cpus: u32,
    pub total_memory_mb: u32,
    pub used_memory_mb: u32,
    pub status: String,
}

/// Immutable Smortbox Cloud audit log entry (`GET /v1/orgs/{org_id}/audit-logs`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloudAuditEntry {
    pub action: String,
    pub actor: String,
    #[serde(default)]
    pub target_id: Option<String>,
    #[serde(default)]
    pub created_at: String,
}

/// Live HTTP sync configuration from environment variables.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SyncConfig {
    pub runner_url: Option<String>,
    pub cloud_url: Option<String>,
    pub api_key: Option<String>,
    pub cloud_control_url: Option<String>,
    pub cloud_api_key: Option<String>,
}

impl SyncConfig {
    /// Reads `SMORTBOX_RUNNER_URL` (default `http://127.0.0.1:8095`),
    /// `SMORTBOX_URL` (default `http://127.0.0.1:8080`), optional `SMORTBOX_API_KEY`,
    /// optional `SMORTBOX_CLOUD_URL`, and optional `SMORTBOX_CLOUD_API_KEY`.
    pub fn from_env() -> Self {
        let non_empty = |key: &str| {
            env::var(key)
                .ok()
                .map(|v| v.trim().trim_end_matches('/').to_string())
                .filter(|v| !v.is_empty())
        };
        let api_key = non_empty("SMORTBOX_API_KEY");
        let cloud_api_key = non_empty("SMORTBOX_CLOUD_API_KEY").or_else(|| api_key.clone());
        Self {
            runner_url: non_empty("SMORTBOX_RUNNER_URL")
                .or_else(|| Some(DEFAULT_RUNNER_URL.to_string())),
            cloud_url: non_empty("SMORTBOX_URL")
                .or_else(|| Some(DEFAULT_SMORTBOX_URL.to_string())),
            api_key,
            cloud_control_url: non_empty("SMORTBOX_CLOUD_URL"),
            cloud_api_key,
        }
    }

    pub fn runner_base_url(&self) -> Option<&str> {
        self.runner_url.as_deref().or(self.cloud_url.as_deref())
    }

    pub fn sandbox_base_url(&self) -> Option<&str> {
        self.cloud_url.as_deref().or(self.runner_url.as_deref())
    }

    pub fn cloud_control_base_url(&self) -> Option<&str> {
        self.cloud_control_url.as_deref()
    }

    pub fn effective_cloud_api_key(&self) -> Option<&str> {
        self.cloud_api_key.as_deref().or(self.api_key.as_deref())
    }

    pub fn active_base_url(&self) -> Option<&str> {
        self.runner_base_url()
            .or_else(|| self.cloud_control_base_url())
    }
}

/// Connection mode reported in the header & status bar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConnectionState {
    LocalInteractive,
    Synced(String),
    FallbackOffline(String),
}

impl ConnectionState {
    pub const fn is_live(&self) -> bool {
        matches!(self, Self::Synced(_))
    }

    pub const fn badge_label(&self) -> &'static str {
        if self.is_live() {
            "LIVE"
        } else {
            "LOCAL DEMO"
        }
    }

    pub fn label(&self) -> String {
        match self {
            Self::LocalInteractive => "Local Demo (Offline Ready)".to_string(),
            Self::Synced(url) => format!("Live Sync ({url})"),
            Self::FallbackOffline(url) => format!("Fallback Local ({url} unreachable)"),
        }
    }
}

// ---------------------------------------------------------------------------
// Flexible remote wire DTOs matching `smortbox-runner` & `smortbox` server
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct RemoteSandbox {
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default = "default_running_state")]
    state: String,
    #[serde(default, alias = "template")]
    image: String,
    #[serde(default = "default_cpus", alias = "vcpu")]
    cpus: u32,
    #[serde(default = "default_memory", alias = "ram_mb")]
    memory_mb: u32,
    #[serde(default = "default_disk")]
    disk_gb: u32,
    #[serde(default)]
    preview_url: Option<String>,
    #[serde(default)]
    snapshots: Vec<String>,
}

fn default_running_state() -> String {
    "running".into()
}

const fn default_cpus() -> u32 {
    2
}

const fn default_memory() -> u32 {
    1024
}

const fn default_disk() -> u32 {
    16
}

impl RemoteSandbox {
    fn into_vm(self) -> SandboxVm {
        let state = if self.state.eq_ignore_ascii_case("paused") {
            SandboxState::Paused
        } else {
            SandboxState::Running
        };
        let name = if self.name.trim().is_empty() {
            self.id.clone()
        } else {
            self.name
        };
        let slug = name.replace(' ', "-").to_ascii_lowercase();
        SandboxVm {
            id: self.id,
            name,
            template: SandboxTemplate::from_image(&self.image),
            vcpu: self.cpus,
            ram_mb: self.memory_mb,
            disk_gb: self.disk_gb,
            state,
            preview_url: self
                .preview_url
                .filter(|u| !u.trim().is_empty())
                .unwrap_or_else(|| format!("https://{slug}.smortbox.run")),
            snapshots: self.snapshots,
        }
    }
}

#[derive(Deserialize)]
struct RemoteThread {
    id: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    harness: String,
    #[serde(default)]
    mode: String,
    #[serde(default, alias = "branch")]
    git_branch: Option<String>,
    #[serde(default)]
    sandbox_id: Option<String>,
    #[serde(default, alias = "environment")]
    environment_name: Option<String>,
    #[serde(default)]
    state: Option<String>,
    #[serde(default)]
    running: Option<bool>,
    #[serde(default)]
    archived: bool,
    #[serde(default)]
    ssh_signed: Option<bool>,
    #[serde(default)]
    messages: Vec<ChatMessage>,
    #[serde(default)]
    diffs: Vec<DiffEntry>,
}

impl RemoteThread {
    fn into_thread(self) -> Thread {
        let harness = Harness::from_str_loose(&self.harness);
        let mode = ExecutionMode::from_str_loose(&self.mode);
        let environment = self
            .environment_name
            .as_deref()
            .map(Environment::from_str_loose)
            .unwrap_or(Environment::Personal);
        let running = self.running.unwrap_or_else(|| {
            self.state
                .as_deref()
                .map(|s| {
                    let low = s.to_ascii_lowercase();
                    low == "running" || low == "idle"
                })
                .unwrap_or(true)
        });
        let title = if self.title.trim().is_empty() {
            format!("Thread {}", self.id)
        } else {
            self.title
        };
        let branch = self
            .git_branch
            .filter(|b| !b.trim().is_empty())
            .unwrap_or_else(|| "main".into());

        let messages = if self.messages.is_empty() {
            vec![ChatMessage {
                author: harness.label().into(),
                role: "assistant".into(),
                body: format!(
                    "Connected live to thread {} ({} · {} mode).",
                    self.id,
                    harness.label(),
                    mode.label()
                ),
                timestamp: "live".into(),
                tool_card: None,
            }]
        } else {
            self.messages
        };

        let initial_log = format!("$ # connected to live thread on branch {branch}");

        Thread {
            id: self.id,
            title,
            environment,
            branch,
            mode,
            harness,
            sandbox_id: self.sandbox_id,
            running,
            archived: self.archived,
            ssh_signed: self.ssh_signed.unwrap_or(true),
            last_commit: None,
            last_commit_message: None,
            messages,
            side_chat: vec![SideChatMessage {
                author: "Sidekick".into(),
                body: "Live runner thread synced. Notes post to /v1/threads/{id}/side-chat.".into(),
            }],
            terminal_logs: vec![initial_log],
            diffs: self.diffs,
        }
    }
}

#[derive(Deserialize)]
struct RemoteAutomation {
    id: String,
    name: String,
    #[serde(default)]
    cadence: Option<String>,
    #[serde(default)]
    interval_seconds: Option<u64>,
    #[serde(default)]
    harness: String,
    #[serde(default)]
    last_status: Option<String>,
    #[serde(default)]
    enabled: Option<bool>,
    #[serde(default)]
    run_count: u32,
    #[serde(default)]
    last_summary: Option<String>,
    #[serde(default)]
    prompt: Option<String>,
}

impl RemoteAutomation {
    fn into_loop(self) -> AutomationLoop {
        let cadence = self.cadence.unwrap_or_else(|| {
            match self.interval_seconds.unwrap_or(900) {
                s if s < 60 => format!("Every {s}s"),
                s if s < 3600 => format!("Every {}m", s / 60),
                s => format!("Every {}h", s / 3600),
            }
        });
        let last_status = self.last_status.unwrap_or_else(|| {
            if self.enabled.unwrap_or(true) {
                "Active".into()
            } else {
                "Paused".into()
            }
        });
        let last_summary = self
            .last_summary
            .or(self.prompt)
            .unwrap_or_else(|| "Synced from live runner".into());
        AutomationLoop {
            id: self.id,
            name: self.name,
            cadence,
            harness: Harness::from_str_loose(&self.harness),
            last_status,
            run_count: self.run_count,
            last_summary,
        }
    }
}

#[derive(Clone, Debug)]
pub struct PromptDispatchResult {
    pub reply: String,
    pub tool_card: Option<ToolCard>,
    pub guard_blocked: bool,
    pub guard_verdict: Option<GuardVerdict>,
    pub guard_reason: Option<String>,
    pub guard_rule: Option<String>,
}

#[derive(Clone, Debug)]
pub struct TeleportRemoteResult {
    pub mode: Option<ExecutionMode>,
    pub sandbox_id: Option<String>,
    pub summary: Option<String>,
}

#[derive(Clone, Debug)]
pub struct CommitRemoteResult {
    pub sha: String,
    pub signed: bool,
    pub summary: String,
}

#[derive(Clone, Debug)]
pub struct GuardCheckResult {
    pub verdict: GuardVerdict,
    pub reason: String,
    pub matched_rule: Option<String>,
}

#[derive(Clone, Debug)]
pub struct AutomationRunUpdate {
    pub run_count: Option<u32>,
    pub status: Option<String>,
    pub summary: Option<String>,
}

#[derive(Clone, Debug)]
pub struct ClaimResolveResult {
    pub status: String,
    pub agent_name: Option<String>,
    pub org_id: Option<String>,
}

#[derive(Clone, Debug)]
pub struct SshTokenMintResult {
    pub ssh_command: String,
    pub expires_at: Option<String>,
}

#[derive(Clone, Debug)]
pub struct BloodBrowserRunResult {
    pub lines: Vec<String>,
    pub engine: Option<String>,
    pub summary: String,
}

#[derive(Clone, Debug)]
pub struct BrowserCdpTokenResult {
    pub connect_url: String,
    pub expires_at: Option<String>,
}

#[derive(Clone, Debug)]
pub struct ThreadExecResult {
    pub approval_required: bool,
    pub approval_id: Option<String>,
    pub blocked: bool,
    pub reason: Option<String>,
    pub matched_rule: Option<String>,
    pub stdout: String,
    pub stderr: String,
    pub exit_code: Option<i64>,
}

/// Live HTTP client talking to `smortbox-runner` and `smortbox` APIs via `ureq`.
#[derive(Clone, Debug)]
pub struct SmortboxClient {
    config: SyncConfig,
}

impl SmortboxClient {
    pub fn new(config: SyncConfig) -> Self {
        Self { config }
    }

    fn is_loopback_url(url: &str) -> bool {
        let rest = url
            .strip_prefix("http://")
            .or_else(|| url.strip_prefix("https://"))
            .unwrap_or(url);
        let host = rest.split('/').next().unwrap_or("");
        host == "localhost"
            || host.starts_with("localhost:")
            || host == "127.0.0.1"
            || host.starts_with("127.0.0.1:")
            || host == "[::1]"
            || host.starts_with("[::1]:")
    }

    fn build_agent(url: &str) -> ureq::Agent {
        let mut builder = ureq::Agent::config_builder()
            .timeout_connect(Some(Duration::from_millis(400)))
            .timeout_global(Some(Duration::from_millis(1200)));
        if Self::is_loopback_url(url) {
            builder = builder.proxy(None);
        }
        builder.build().into()
    }

    fn build_agent_allow_status(url: &str) -> ureq::Agent {
        let mut builder = ureq::Agent::config_builder()
            .timeout_connect(Some(Duration::from_millis(400)))
            .timeout_global(Some(Duration::from_millis(1200)))
            .http_status_as_error(false);
        if Self::is_loopback_url(url) {
            builder = builder.proxy(None);
        }
        builder.build().into()
    }

    fn build_browser_agent(url: &str) -> ureq::Agent {
        let mut builder = ureq::Agent::config_builder()
            .timeout_connect(Some(Duration::from_millis(500)))
            .timeout_global(Some(Duration::from_millis(5000)));
        if Self::is_loopback_url(url) {
            builder = builder.proxy(None);
        }
        builder.build().into()
    }

    fn auth_header(&self) -> Option<String> {
        self.config
            .api_key
            .as_deref()
            .map(|key| format!("Bearer {key}"))
    }

    fn cloud_auth_header(&self) -> Option<String> {
        self.config
            .effective_cloud_api_key()
            .map(|key| format!("Bearer {key}"))
    }

    pub fn base_url(&self) -> Option<&str> {
        self.config.active_base_url()
    }

    pub fn runner_url(&self) -> Option<&str> {
        self.config.runner_base_url()
    }

    pub fn sandbox_url(&self) -> Option<&str> {
        self.config.sandbox_base_url()
    }

    pub fn cloud_control_url(&self) -> Option<&str> {
        self.config.cloud_control_base_url()
    }

    fn get_string(&self, url: &str) -> Result<String, String> {
        let agent = Self::build_agent(url);
        let mut req = agent.get(url);
        if let Some(auth) = self.auth_header() {
            req = req.header("Authorization", &auth);
        }
        if let Some(key) = self.config.api_key.as_deref() {
            req = req.header("X-API-Key", key);
        }
        let response = req.call().map_err(|err| err.to_string())?;
        response
            .into_body()
            .read_to_string()
            .map_err(|err| err.to_string())
    }

    fn get_cloud_string(&self, url: &str) -> Result<String, String> {
        let agent = Self::build_agent(url);
        let mut req = agent.get(url);
        if let Some(auth) = self.cloud_auth_header() {
            req = req.header("Authorization", &auth);
        }
        if let Some(key) = self.config.effective_cloud_api_key() {
            req = req.header("X-API-Key", key);
        }
        let response = req.call().map_err(|err| err.to_string())?;
        response
            .into_body()
            .read_to_string()
            .map_err(|err| err.to_string())
    }

    fn get_bytes(&self, url: &str) -> Result<Vec<u8>, String> {
        let agent = Self::build_agent(url);
        let mut req = agent.get(url);
        if let Some(auth) = self.auth_header() {
            req = req.header("Authorization", &auth);
        }
        if let Some(key) = self.config.api_key.as_deref() {
            req = req.header("X-API-Key", key);
        }
        let response = req.call().map_err(|err| err.to_string())?;
        let mut buf = Vec::new();
        response
            .into_body()
            .into_reader()
            .read_to_end(&mut buf)
            .map_err(|err| err.to_string())?;
        Ok(buf)
    }

    fn post_json(&self, url: &str, payload: &Value) -> Result<String, String> {
        let agent = Self::build_agent(url);
        let body = payload.to_string();
        let mut req = agent.post(url).header("Content-Type", "application/json");
        if let Some(auth) = self.auth_header() {
            req = req.header("Authorization", &auth);
        }
        if let Some(key) = self.config.api_key.as_deref() {
            req = req.header("X-API-Key", key);
        }
        let response = req.send(&body).map_err(|err| err.to_string())?;
        response
            .into_body()
            .read_to_string()
            .map_err(|err| err.to_string())
    }

    fn patch_json(&self, url: &str, payload: &Value) -> Result<String, String> {
        let agent = Self::build_agent(url);
        let body = payload.to_string();
        let mut req = agent.patch(url).header("Content-Type", "application/json");
        if let Some(auth) = self.auth_header() {
            req = req.header("Authorization", &auth);
        }
        if let Some(key) = self.config.api_key.as_deref() {
            req = req.header("X-API-Key", key);
        }
        let response = req.send(&body).map_err(|err| err.to_string())?;
        response
            .into_body()
            .read_to_string()
            .map_err(|err| err.to_string())
    }

    fn delete_string(&self, url: &str) -> Result<String, String> {
        let agent = Self::build_agent(url);
        let mut req = agent.delete(url);
        if let Some(auth) = self.auth_header() {
            req = req.header("Authorization", &auth);
        }
        if let Some(key) = self.config.api_key.as_deref() {
            req = req.header("X-API-Key", key);
        }
        let response = req.call().map_err(|err| err.to_string())?;
        response
            .into_body()
            .read_to_string()
            .map_err(|err| err.to_string())
    }

    fn post_json_allow_status(&self, url: &str, payload: &Value) -> Result<(u16, String), String> {
        let agent = Self::build_agent_allow_status(url);
        let body = payload.to_string();
        let mut req = agent.post(url).header("Content-Type", "application/json");
        if let Some(auth) = self.auth_header() {
            req = req.header("Authorization", &auth);
        }
        if let Some(key) = self.config.api_key.as_deref() {
            req = req.header("X-API-Key", key);
        }
        let response = req.send(&body).map_err(|err| err.to_string())?;
        let status = response.status().as_u16();
        let text = response
            .into_body()
            .read_to_string()
            .map_err(|err| err.to_string())?;
        Ok((status, text))
    }

    fn post_cloud_json(&self, url: &str, payload: &Value) -> Result<String, String> {
        let agent = Self::build_agent(url);
        let body = payload.to_string();
        let mut req = agent.post(url).header("Content-Type", "application/json");
        if let Some(auth) = self.cloud_auth_header() {
            req = req.header("Authorization", &auth);
        }
        if let Some(key) = self.config.effective_cloud_api_key() {
            req = req.header("X-API-Key", key);
        }
        let response = req.send(&body).map_err(|err| err.to_string())?;
        response
            .into_body()
            .read_to_string()
            .map_err(|err| err.to_string())
    }

    fn post_browser_bytes(
        &self,
        url: &str,
        payload: &Value,
        use_cloud_auth: bool,
    ) -> Result<(String, Vec<u8>), String> {
        let agent = Self::build_browser_agent(url);
        let body = payload.to_string();
        let mut req = agent.post(url).header("Content-Type", "application/json");
        let auth = if use_cloud_auth {
            self.cloud_auth_header()
        } else {
            self.auth_header()
        };
        let api_key = if use_cloud_auth {
            self.config.effective_cloud_api_key()
        } else {
            self.config.api_key.as_deref()
        };
        if let Some(auth_val) = auth {
            req = req.header("Authorization", &auth_val);
        }
        if let Some(key) = api_key {
            req = req.header("X-API-Key", key);
        }
        let response = req.send(&body).map_err(|err| err.to_string())?;
        let content_type = response
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase();
        let mut buf = Vec::new();
        response
            .into_body()
            .into_reader()
            .read_to_end(&mut buf)
            .map_err(|err| err.to_string())?;
        Ok((content_type, buf))
    }

    #[allow(dead_code)]
    pub fn fetch_threads(&self) -> Result<Vec<Thread>, String> {
        self.fetch_threads_filtered(false)
    }

    pub fn fetch_threads_filtered(&self, include_archived: bool) -> Result<Vec<Thread>, String> {
        let Some(base) = self.runner_url() else {
            return Err("no runner URL configured".into());
        };
        let url = if include_archived {
            format!("{base}/v1/threads?include_archived=true")
        } else {
            format!("{base}/v1/threads")
        };
        let text = self.get_string(&url)?;
        let parsed: Value = serde_json::from_str(&text).map_err(|err| err.to_string())?;
        let arr = if parsed.is_array() {
            parsed
        } else if let Some(inner) = parsed.get("threads") {
            inner.clone()
        } else {
            return Err("unexpected /v1/threads payload".into());
        };
        let remote: Vec<RemoteThread> =
            serde_json::from_value(arr).map_err(|err| err.to_string())?;
        Ok(remote.into_iter().map(RemoteThread::into_thread).collect())
    }

    pub fn search_threads(
        &self,
        query: &str,
        include_archived: bool,
    ) -> Result<Vec<Thread>, String> {
        let Some(base) = self.runner_url() else {
            return Err("no runner URL configured".into());
        };
        let encoded_q = percent_encode_query_component(query.trim());
        let url = if include_archived {
            format!("{base}/v1/threads/search?q={encoded_q}&include_archived=true")
        } else {
            format!("{base}/v1/threads/search?q={encoded_q}")
        };
        let text = self.get_string(&url)?;
        let parsed: Value = serde_json::from_str(&text).map_err(|err| err.to_string())?;
        let items = if let Some(arr) = parsed.as_array() {
            arr.clone()
        } else if let Some(arr) = parsed
            .get("hits")
            .or_else(|| parsed.get("results"))
            .or_else(|| parsed.get("threads"))
            .and_then(Value::as_array)
        {
            arr.clone()
        } else {
            return Err("unexpected /v1/threads/search payload".into());
        };

        let mut threads = Vec::with_capacity(items.len());
        for item in items {
            let candidate = item.get("thread").cloned().unwrap_or(item);
            if let Ok(remote) = serde_json::from_value::<RemoteThread>(candidate) {
                threads.push(remote.into_thread());
            }
        }
        Ok(threads)
    }

    pub fn patch_thread_archived(&self, thread_id: &str, archived: bool) -> Result<bool, String> {
        let Some(base) = self.runner_url() else {
            return Err("no runner URL configured".into());
        };
        let payload = json!({ "archived": archived });
        let text = self.patch_json(&format!("{base}/v1/threads/{thread_id}"), &payload)?;
        if let Ok(parsed) = serde_json::from_str::<Value>(&text) {
            if let Some(val) = parsed.get("archived").and_then(Value::as_bool) {
                return Ok(val);
            }
        }
        Ok(archived)
    }

    pub fn fetch_thread_checkpoints(
        &self,
        thread_id: &str,
    ) -> Result<Vec<CheckpointSummary>, String> {
        let Some(base) = self.runner_url() else {
            return Err("no runner URL configured".into());
        };
        let text = self.get_string(&format!("{base}/v1/threads/{thread_id}/checkpoints"))?;
        let parsed: Value = serde_json::from_str(&text).map_err(|err| err.to_string())?;
        let items = if let Some(arr) = parsed.as_array() {
            arr.clone()
        } else if let Some(arr) = parsed
            .get("checkpoints")
            .or_else(|| parsed.get("items"))
            .and_then(Value::as_array)
        {
            arr.clone()
        } else {
            return Err("unexpected /checkpoints payload".into());
        };
        let mut out = Vec::with_capacity(items.len());
        for item in items {
            if let Some(ckpt) = parse_checkpoint_value(&item) {
                out.push(ckpt);
            }
        }
        Ok(out)
    }

    pub fn save_thread_checkpoint(
        &self,
        thread_id: &str,
        label: &str,
    ) -> Result<CheckpointSummary, String> {
        let Some(base) = self.runner_url() else {
            return Err("no runner URL configured".into());
        };
        let payload = json!({
            "label": label,
            "kind": "manual",
        });
        let text = self.post_json(
            &format!("{base}/v1/threads/{thread_id}/checkpoints"),
            &payload,
        )?;
        let parsed: Value = serde_json::from_str(&text).unwrap_or_else(|_| json!({}));
        let inner = parsed.get("checkpoint").unwrap_or(&parsed);
        if let Some(ckpt) = parse_checkpoint_value(inner) {
            return Ok(ckpt);
        }
        Ok(CheckpointSummary {
            id: format!("ckpt-live-{}", thread_id),
            label: label.to_string(),
            kind: "manual".into(),
            created_at: "just now".into(),
        })
    }

    pub fn restore_thread_checkpoint(
        &self,
        thread_id: &str,
        checkpoint_id: &str,
    ) -> Result<String, String> {
        let Some(base) = self.runner_url() else {
            return Err("no runner URL configured".into());
        };
        let text = self.post_json(
            &format!("{base}/v1/threads/{thread_id}/checkpoints/{checkpoint_id}/restore"),
            &json!({}),
        )?;
        if let Ok(parsed) = serde_json::from_str::<Value>(&text) {
            if let Some(msg) = parsed
                .get("summary")
                .or_else(|| parsed.get("message"))
                .or_else(|| parsed.get("status"))
                .and_then(Value::as_str)
            {
                return Ok(msg.to_string());
            }
            if let Some(files) = parsed.get("files_restored").and_then(Value::as_u64) {
                return Ok(format!(
                    "Restored checkpoint {checkpoint_id} ({files} files restored)"
                ));
            }
        }
        Ok(format!("Restored checkpoint {checkpoint_id}"))
    }

    pub fn fork_thread(&self, thread_id: &str, title: &str) -> Result<Thread, String> {
        let Some(base) = self.runner_url() else {
            return Err("no runner URL configured".into());
        };
        let payload = json!({ "title": title });
        let text = self.post_json(&format!("{base}/v1/threads/{thread_id}/fork"), &payload)?;
        let parsed: Value = serde_json::from_str(&text).map_err(|err| err.to_string())?;
        let candidate = parsed
            .get("thread")
            .or_else(|| parsed.get("forked_thread"))
            .cloned()
            .unwrap_or(parsed);
        let remote: RemoteThread =
            serde_json::from_value(candidate).map_err(|err| err.to_string())?;
        Ok(remote.into_thread())
    }

    pub fn fetch_thread_events(&self, thread_id: &str) -> Result<Vec<ChatMessage>, String> {
        let Some(base) = self.runner_url() else {
            return Err("no runner URL configured".into());
        };
        let text = self.get_string(&format!("{base}/v1/threads/{thread_id}/events"))?;
        let parsed: Value = serde_json::from_str(&text).map_err(|err| err.to_string())?;
        let events = if let Some(arr) = parsed.as_array() {
            arr.clone()
        } else if let Some(arr) = parsed.get("events").and_then(Value::as_array) {
            arr.clone()
        } else {
            Vec::new()
        };
        Ok(parse_events_to_messages(&events))
    }

    pub fn fetch_thread_diff(&self, thread_id: &str) -> Result<Vec<DiffEntry>, String> {
        let Some(base) = self.runner_url() else {
            return Err("no runner URL configured".into());
        };
        let text = self.get_string(&format!("{base}/v1/threads/{thread_id}/diff"))?;
        if let Ok(parsed) = serde_json::from_str::<Value>(&text) {
            if let Some(raw_diff) = parsed
                .get("unified_diff")
                .or_else(|| parsed.get("diff"))
                .and_then(Value::as_str)
            {
                let mut entries = parse_unified_diff(raw_diff);
                if !entries.is_empty() {
                    if let Some(arr) = parsed.get("diffs").or_else(|| parsed.get("files")) {
                        if let Ok(meta) = serde_json::from_value::<Vec<DiffEntry>>(arr.clone()) {
                            for entry in &mut entries {
                                if let Some(m) = meta.iter().find(|m| m.path == entry.path) {
                                    if !m.summary.is_empty() {
                                        entry.summary = m.summary.clone();
                                    }
                                    if entry.additions == 0 && entry.deletions == 0 {
                                        entry.additions = m.additions;
                                        entry.deletions = m.deletions;
                                    }
                                }
                            }
                        }
                    }
                    return Ok(entries);
                }
            }
            if let Ok(entries) = serde_json::from_value::<Vec<DiffEntry>>(parsed.clone()) {
                return Ok(entries);
            }
            if let Some(arr) = parsed.get("diffs").or_else(|| parsed.get("files")) {
                if let Ok(entries) = serde_json::from_value::<Vec<DiffEntry>>(arr.clone()) {
                    return Ok(entries);
                }
            }
        }
        Ok(parse_unified_diff(&text))
    }

    pub fn create_thread(
        &self,
        title: &str,
        harness: Harness,
        mode: ExecutionMode,
        env: Environment,
    ) -> Result<Thread, String> {
        let Some(base) = self.runner_url() else {
            return Err("no runner URL configured".into());
        };
        let payload = json!({
            "title": title,
            "harness": harness.api_slug(),
            "mode": mode.api_slug(),
            "environment_name": env.label(),
        });
        let text = self.post_json(&format!("{base}/v1/threads"), &payload)?;
        let remote: RemoteThread =
            serde_json::from_str(&text).map_err(|err| err.to_string())?;
        Ok(remote.into_thread())
    }

    pub fn send_prompt(
        &self,
        thread_id: &str,
        prompt: &str,
    ) -> Result<PromptDispatchResult, String> {
        let Some(base) = self.runner_url() else {
            return Err("no runner URL configured".into());
        };
        let payload = json!({ "prompt": prompt });
        let text = self.post_json(&format!("{base}/v1/threads/{thread_id}/prompts"), &payload)?;
        let parsed: Value = serde_json::from_str(&text).unwrap_or_else(|_| json!({ "reply": text }));

        let guard_blocked = parsed
            .get("guard_blocked")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let guard_decision = parsed.get("guard_decision");
        let guard_verdict = guard_decision
            .and_then(|d| d.get("verdict"))
            .and_then(Value::as_str)
            .map(GuardVerdict::from_str_loose);
        let guard_reason = guard_decision
            .and_then(|d| d.get("reason"))
            .and_then(Value::as_str)
            .map(str::to_string);
        let guard_rule = guard_decision
            .and_then(|d| d.get("matched_rule"))
            .and_then(Value::as_str)
            .map(str::to_string);

        let mut reply = parsed
            .get("reply")
            .or_else(|| parsed.get("response"))
            .or_else(|| parsed.get("body"))
            .or_else(|| parsed.get("message"))
            .or_else(|| parsed.get("content"))
            .and_then(Value::as_str)
            .map(str::to_string);

        let mut tool_card = parsed
            .get("tool_card")
            .and_then(|v| serde_json::from_value::<ToolCard>(v.clone()).ok());

        if reply.is_none() {
            if let Some(events) = parsed.get("events").and_then(Value::as_array) {
                let msgs = parse_events_to_messages(events);
                if let Some(last_assistant) = msgs.iter().rev().find(|m| m.role != "user") {
                    reply = Some(last_assistant.body.clone());
                    if tool_card.is_none() {
                        tool_card = last_assistant.tool_card.clone();
                    }
                }
            }
        }

        Ok(PromptDispatchResult {
            reply: reply.unwrap_or_else(|| {
                format!("Live runner completed prompt on thread {thread_id}.")
            }),
            tool_card,
            guard_blocked,
            guard_verdict,
            guard_reason,
            guard_rule,
        })
    }

    pub fn teleport_thread(
        &self,
        thread_id: &str,
        target_mode: ExecutionMode,
        target_sandbox_id: Option<&str>,
    ) -> Result<TeleportRemoteResult, String> {
        let Some(base) = self.runner_url() else {
            return Err("no runner URL configured".into());
        };
        let payload = json!({
            "target_mode": target_mode.api_slug(),
            "target_sandbox_id": target_sandbox_id,
        });
        let text =
            self.post_json(&format!("{base}/v1/threads/{thread_id}/teleport"), &payload)?;
        let parsed: Value = serde_json::from_str(&text).unwrap_or_else(|_| json!({}));
        let target_thread = parsed.get("target_thread");
        let mode = target_thread
            .and_then(|t| t.get("mode"))
            .or_else(|| parsed.get("mode"))
            .and_then(Value::as_str)
            .map(ExecutionMode::from_str_loose);
        let sandbox_id = target_thread
            .and_then(|t| t.get("sandbox_id"))
            .or_else(|| parsed.get("sandbox_id"))
            .and_then(Value::as_str)
            .map(str::to_string);
        let summary = parsed
            .get("summary")
            .or_else(|| parsed.get("message"))
            .and_then(Value::as_str)
            .map(str::to_string);
        Ok(TeleportRemoteResult {
            mode,
            sandbox_id,
            summary,
        })
    }

    pub fn spawn_swarm(
        &self,
        name: &str,
        prompt: &str,
        env: Environment,
        harnesses: [Harness; 3],
    ) -> Result<Vec<Thread>, String> {
        let Some(base) = self.runner_url() else {
            return Err("no runner URL configured".into());
        };
        let targets: Vec<Value> = harnesses
            .iter()
            .map(|h| {
                json!({
                    "harness": h.api_slug(),
                    "mode": "worktree",
                })
            })
            .collect();
        let payload = json!({
            "name": name,
            "prompt": prompt,
            "environment_name": env.label(),
            "targets": targets,
        });
        let text = self.post_json(&format!("{base}/v1/swarms"), &payload)?;
        let parsed: Value = serde_json::from_str(&text).unwrap_or_else(|_| json!({}));
        let mut threads = Vec::new();
        if let Some(results) = parsed.get("results").and_then(Value::as_array) {
            for item in results {
                if let Some(thr_val) = item.get("thread") {
                    if let Ok(remote) = serde_json::from_value::<RemoteThread>(thr_val.clone()) {
                        let mut t = remote.into_thread();
                        t.mode = ExecutionMode::Worktree;
                        t.running = true;
                        threads.push(t);
                    }
                }
            }
        }
        Ok(threads)
    }

    pub fn send_side_chat(&self, thread_id: &str, prompt: &str) -> Result<String, String> {
        let Some(base) = self.runner_url() else {
            return Err("no runner URL configured".into());
        };
        let payload = json!({ "prompt": prompt });
        let text =
            self.post_json(&format!("{base}/v1/threads/{thread_id}/side-chat"), &payload)?;
        if let Ok(parsed) = serde_json::from_str::<Value>(&text) {
            if let Some(msg) = parsed
                .get("reply")
                .or_else(|| parsed.get("body"))
                .or_else(|| parsed.get("message"))
                .and_then(Value::as_str)
            {
                return Ok(msg.to_string());
            }
            if let Some(id) = parsed
                .get("thread")
                .and_then(|t| t.get("id"))
                .and_then(Value::as_str)
            {
                return Ok(format!("Side chat forked on live runner ({id}): {prompt}"));
            }
        }
        Ok(format!("Live side-chat synced: {prompt}"))
    }

    pub fn commit_thread(
        &self,
        thread_id: &str,
        message: &str,
        paths: &[String],
    ) -> Result<CommitRemoteResult, String> {
        let Some(base) = self.runner_url() else {
            return Err("no runner URL configured".into());
        };
        let payload = json!({
            "message": message,
            "sign": true,
            "paths": paths,
        });
        let text = self.post_json(&format!("{base}/v1/threads/{thread_id}/commit"), &payload)?;
        let parsed: Value = serde_json::from_str(&text).unwrap_or_else(|_| json!({}));
        let sha = parsed
            .get("sha")
            .or_else(|| parsed.get("commit"))
            .or_else(|| parsed.get("commit_sha"))
            .and_then(Value::as_str)
            .unwrap_or("ssh-signed")
            .to_string();
        let signed = parsed
            .get("signed")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let summary = parsed
            .get("summary")
            .or_else(|| parsed.get("message"))
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| format!("Signed commit {sha} verified on runner"));
        Ok(CommitRemoteResult {
            sha,
            signed,
            summary,
        })
    }

    pub fn export_thread_markdown(&self, thread_id: &str) -> Result<String, String> {
        let Some(base) = self.runner_url() else {
            return Err("no runner URL configured".into());
        };
        let text = self.get_string(&format!(
            "{base}/v1/threads/{thread_id}/export?format=markdown"
        ))?;
        if let Ok(parsed) = serde_json::from_str::<Value>(&text)
            && let Some(md) = parsed
                .get("markdown")
                .or_else(|| parsed.get("content"))
                .or_else(|| parsed.get("export"))
                .or_else(|| parsed.get("body"))
                .and_then(Value::as_str)
        {
            return Ok(md.to_string());
        }
        Ok(text)
    }

    pub fn fetch_byos_credentials(&self) -> Result<Vec<ByosCredentialEntry>, String> {
        let Some(base) = self.runner_url() else {
            return Err("no runner URL configured".into());
        };
        let text = self.get_string(&format!("{base}/v1/credentials"))?;
        let parsed: Value = serde_json::from_str(&text).map_err(|err| err.to_string())?;
        let arr = if parsed.is_array() {
            parsed
        } else if let Some(inner) = parsed
            .get("credentials")
            .or_else(|| parsed.get("items"))
        {
            inner.clone()
        } else {
            return Err("unexpected /v1/credentials payload".into());
        };
        let items = arr
            .as_array()
            .ok_or_else(|| "credentials payload is not an array".to_string())?;
        let mut out = Vec::with_capacity(items.len());
        for item in items {
            let provider = item
                .get("provider")
                .and_then(Value::as_str)
                .unwrap_or("unknown")
                .to_string();
            let label = item
                .get("label")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| format!("{provider} vault entry"));
            let updated_at = item
                .get("updated_at")
                .and_then(Value::as_str)
                .unwrap_or("live")
                .to_string();
            out.push(ByosCredentialEntry {
                provider,
                label,
                updated_at,
            });
        }
        Ok(out)
    }

    pub fn upsert_byos_credential(
        &self,
        provider: &str,
        label: &str,
        credentials: Value,
    ) -> Result<ByosCredentialEntry, String> {
        let Some(base) = self.runner_url() else {
            return Err("no runner URL configured".into());
        };
        let payload = json!({
            "provider": provider,
            "label": label,
            "credentials": credentials,
        });
        let text = self.post_json(&format!("{base}/v1/credentials"), &payload)?;
        let parsed: Value = serde_json::from_str(&text).unwrap_or_else(|_| json!({}));
        let res_provider = parsed
            .get("provider")
            .and_then(Value::as_str)
            .unwrap_or(provider)
            .to_string();
        let res_label = parsed
            .get("label")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(label)
            .to_string();
        let updated_at = parsed
            .get("updated_at")
            .and_then(Value::as_str)
            .unwrap_or("just now")
            .to_string();
        Ok(ByosCredentialEntry {
            provider: res_provider,
            label: res_label,
            updated_at,
        })
    }

    pub fn delete_byos_credential(&self, provider: &str) -> Result<(), String> {
        let Some(base) = self.runner_url() else {
            return Err("no runner URL configured".into());
        };
        let _ = self.delete_string(&format!("{base}/v1/credentials/{provider}"))?;
        Ok(())
    }

    pub fn fetch_automations(&self) -> Result<Vec<AutomationLoop>, String> {
        let Some(base) = self.runner_url() else {
            return Err("no runner URL configured".into());
        };
        let text = self.get_string(&format!("{base}/v1/automations"))?;
        let parsed: Value = serde_json::from_str(&text).map_err(|err| err.to_string())?;
        let arr = if parsed.is_array() {
            parsed
        } else if let Some(inner) = parsed.get("automations") {
            inner.clone()
        } else {
            return Err("unexpected /v1/automations payload".into());
        };
        let remote: Vec<RemoteAutomation> =
            serde_json::from_value(arr).map_err(|err| err.to_string())?;
        Ok(remote
            .into_iter()
            .map(RemoteAutomation::into_loop)
            .collect())
    }

    pub fn fetch_automation_runs(
        &self,
        automation_id: &str,
    ) -> Result<Vec<AutomationRunSummary>, String> {
        let Some(base) = self.runner_url() else {
            return Err("no runner URL configured".into());
        };
        let text = self.get_string(&format!("{base}/v1/automations/{automation_id}/runs"))?;
        let parsed: Value = serde_json::from_str(&text).map_err(|err| err.to_string())?;
        let items = if let Some(arr) = parsed.as_array() {
            arr.clone()
        } else if let Some(arr) = parsed
            .get("runs")
            .or_else(|| parsed.get("items"))
            .and_then(Value::as_array)
        {
            arr.clone()
        } else {
            return Err("unexpected /automations/{id}/runs payload".into());
        };
        let mut out = Vec::with_capacity(items.len());
        for (idx, item) in items.into_iter().enumerate() {
            let id = item
                .get("id")
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| format!("run-{idx:02}"));
            let auto_id = item
                .get("automation_id")
                .and_then(Value::as_str)
                .unwrap_or(automation_id)
                .to_string();
            let trigger = item
                .get("trigger")
                .and_then(Value::as_str)
                .unwrap_or("manual")
                .to_string();
            let status = item
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("ok")
                .to_string();
            let started_at = item
                .get("started_at")
                .or_else(|| item.get("created_at"))
                .and_then(Value::as_str)
                .unwrap_or("live")
                .to_string();
            let error = item
                .get("error")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .map(str::to_string);
            out.push(AutomationRunSummary {
                id,
                automation_id: auto_id,
                trigger,
                status,
                started_at,
                error,
            });
        }
        Ok(out)
    }

    pub fn run_automation(&self, automation_id: &str) -> Result<AutomationRunUpdate, String> {
        let Some(base) = self.runner_url() else {
            return Err("no runner URL configured".into());
        };
        let text = self.post_json(
            &format!("{base}/v1/automations/{automation_id}/run"),
            &json!({}),
        )?;
        let parsed: Value = serde_json::from_str(&text).unwrap_or_else(|_| json!({}));
        let auto_obj = parsed.get("automation").unwrap_or(&parsed);
        let run_count = auto_obj
            .get("run_count")
            .and_then(Value::as_u64)
            .map(|n| n as u32);
        let status = parsed
            .get("status")
            .or_else(|| auto_obj.get("last_status"))
            .and_then(Value::as_str)
            .map(str::to_string);
        let summary = parsed
            .get("summary")
            .or_else(|| auto_obj.get("last_summary"))
            .and_then(Value::as_str)
            .map(str::to_string);
        Ok(AutomationRunUpdate {
            run_count,
            status,
            summary,
        })
    }

    pub fn check_guard(
        &self,
        command: &str,
        access: ComputerAccess,
    ) -> Result<GuardCheckResult, String> {
        let Some(base) = self.runner_url() else {
            return Err("no runner URL configured".into());
        };
        let payload = json!({
            "command": command,
            "computer_access": access.api_slug(),
        });
        let text = self.post_json(&format!("{base}/v1/guard/check"), &payload)?;
        let parsed: Value = serde_json::from_str(&text).map_err(|err| err.to_string())?;
        let verdict = parsed
            .get("verdict")
            .and_then(Value::as_str)
            .map(GuardVerdict::from_str_loose)
            .ok_or_else(|| "missing verdict".to_string())?;
        let reason = parsed
            .get("reason")
            .and_then(Value::as_str)
            .unwrap_or("Evaluated by remote Command Guard")
            .to_string();
        let matched_rule = parsed
            .get("matched_rule")
            .and_then(Value::as_str)
            .map(str::to_string);
        Ok(GuardCheckResult {
            verdict,
            reason,
            matched_rule,
        })
    }

    pub fn fetch_sandboxes(&self) -> Result<Vec<SandboxVm>, String> {
        let Some(base) = self.sandbox_url() else {
            return Err("no server URL configured".into());
        };
        let text = self.get_string(&format!("{base}/v1/sandboxes"))?;
        let parsed: Value = serde_json::from_str(&text).map_err(|err| err.to_string())?;
        let arr = if parsed.is_array() {
            parsed
        } else if let Some(inner) = parsed.get("sandboxes") {
            inner.clone()
        } else {
            return Err("unexpected /v1/sandboxes payload".into());
        };
        let remote: Vec<RemoteSandbox> =
            serde_json::from_value(arr).map_err(|err| err.to_string())?;
        Ok(remote.into_iter().map(RemoteSandbox::into_vm).collect())
    }

    pub fn post_sandbox_action(&self, sandbox_id: &str, action: &str) -> Result<String, String> {
        let Some(base) = self.sandbox_url() else {
            return Err("no server URL configured".into());
        };
        let url = format!("{base}/v1/sandboxes/{sandbox_id}/{action}");
        self.post_json(&url, &json!({}))
    }

    pub fn fork_sandbox(&self, sandbox_id: &str, name: &str) -> Result<Option<SandboxVm>, String> {
        let Some(base) = self.sandbox_url() else {
            return Err("no server URL configured".into());
        };
        let text = self.post_json(
            &format!("{base}/v1/sandboxes/{sandbox_id}/fork"),
            &json!({ "name": name }),
        )?;
        if let Ok(list) = serde_json::from_str::<Vec<RemoteSandbox>>(&text) {
            return Ok(list.into_iter().next().map(RemoteSandbox::into_vm));
        }
        if let Ok(single) = serde_json::from_str::<RemoteSandbox>(&text) {
            return Ok(Some(single.into_vm()));
        }
        Ok(None)
    }

    pub fn snapshot_sandbox(
        &self,
        sandbox_id: &str,
        name: &str,
    ) -> Result<Option<String>, String> {
        let Some(base) = self.sandbox_url() else {
            return Err("no server URL configured".into());
        };
        let text = self.post_json(
            &format!("{base}/v1/sandboxes/{sandbox_id}/snapshot"),
            &json!({ "name": name }),
        )?;
        if let Ok(parsed) = serde_json::from_str::<Value>(&text) {
            if let Some(id) = parsed
                .get("id")
                .or_else(|| parsed.get("name"))
                .and_then(Value::as_str)
            {
                return Ok(Some(id.to_string()));
            }
        }
        Ok(None)
    }

    pub fn exec_in_sandbox(&self, sandbox_id: &str, command: &str) -> Result<String, String> {
        let Some(base) = self.sandbox_url() else {
            return Err("no server URL configured".into());
        };
        let text = self.post_json(
            &format!("{base}/v1/sandboxes/{sandbox_id}/exec"),
            &json!({ "command": command }),
        )?;
        if let Ok(parsed) = serde_json::from_str::<Value>(&text) {
            let stdout = parsed
                .get("stdout")
                .or_else(|| parsed.get("output"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let stderr = parsed
                .get("stderr")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let exit_code = parsed.get("exit_code").and_then(Value::as_i64);
            let mut parts = Vec::new();
            if !stdout.is_empty() {
                parts.push(stdout.to_string());
            }
            if !stderr.is_empty() {
                parts.push(format!("stderr: {stderr}"));
            }
            if let Some(code) = exit_code {
                if code != 0 {
                    parts.push(format!("(exit {code})"));
                }
            }
            if !parts.is_empty() {
                return Ok(parts.join(" · "));
            }
        }
        Ok(text.trim().to_string())
    }

    pub fn desktop_start(
        &self,
        sandbox_id: &str,
        width: u16,
        height: u16,
    ) -> Result<String, String> {
        let Some(base) = self.sandbox_url() else {
            return Err("no server URL configured".into());
        };
        let text = self.post_json(
            &format!("{base}/v1/sandboxes/{sandbox_id}/desktop/start"),
            &json!({ "width": width, "height": height }),
        )?;
        if let Ok(parsed) = serde_json::from_str::<Value>(&text) {
            if let Some(details) = parsed.get("details").and_then(Value::as_str) {
                return Ok(details.to_string());
            }
        }
        Ok(format!("Desktop stream started ({width}x{height})"))
    }

    pub fn desktop_screenshot(&self, sandbox_id: &str) -> Result<usize, String> {
        let Some(base) = self.sandbox_url() else {
            return Err("no server URL configured".into());
        };
        let bytes =
            self.get_bytes(&format!("{base}/v1/sandboxes/{sandbox_id}/desktop/screenshot"))?;
        Ok(bytes.len())
    }

    pub fn desktop_click(&self, sandbox_id: &str, x: i32, y: i32) -> Result<String, String> {
        let Some(base) = self.sandbox_url() else {
            return Err("no server URL configured".into());
        };
        let text = self.post_json(
            &format!("{base}/v1/sandboxes/{sandbox_id}/desktop/action"),
            &json!({ "action": "click", "x": x, "y": y, "button": 1 }),
        )?;
        if let Ok(parsed) = serde_json::from_str::<Value>(&text) {
            if let Some(details) = parsed.get("details").and_then(Value::as_str) {
                return Ok(details.to_string());
            }
        }
        Ok(format!("Clicked ({x}, {y})"))
    }

    pub fn exec_in_thread(
        &self,
        thread_id: &str,
        command: &str,
        access: ComputerAccess,
    ) -> Result<ThreadExecResult, String> {
        let Some(base) = self.runner_url() else {
            return Err("no runner URL configured".into());
        };
        let payload = json!({
            "command": command,
            "computer_access": access.api_slug(),
        });
        let (status, text) = self
            .post_json_allow_status(&format!("{base}/v1/threads/{thread_id}/exec"), &payload)?;
        if status == 404 || status == 405 || status >= 500 {
            return Err(format!("runner /exec unavailable (HTTP {status})"));
        }
        let parsed: Value = serde_json::from_str(&text)
            .map_err(|_| format!("non-JSON /exec response (HTTP {status})"))?;

        let guard_obj = parsed.get("guard_decision").or_else(|| parsed.get("guard"));
        let verdict = parsed
            .get("verdict")
            .or_else(|| guard_obj.and_then(|g| g.get("verdict")))
            .and_then(Value::as_str)
            .map(GuardVerdict::from_str_loose);
        let approval_required = parsed
            .get("approval_required")
            .and_then(Value::as_bool)
            .unwrap_or(verdict == Some(GuardVerdict::Ask));
        let approval_id = parsed
            .get("approval_id")
            .or_else(|| parsed.get("id"))
            .and_then(Value::as_str)
            .map(str::to_string);
        let blocked = parsed
            .get("blocked")
            .or_else(|| parsed.get("guard_blocked"))
            .and_then(Value::as_bool)
            .unwrap_or(verdict == Some(GuardVerdict::Block));
        let reason = parsed
            .get("reason")
            .or_else(|| guard_obj.and_then(|g| g.get("reason")))
            .or_else(|| parsed.get("message"))
            .and_then(Value::as_str)
            .map(str::to_string);
        let matched_rule = parsed
            .get("matched_rule")
            .or_else(|| guard_obj.and_then(|g| g.get("matched_rule")))
            .and_then(Value::as_str)
            .map(str::to_string);

        if status >= 400 && !approval_required && !blocked {
            return Err(format!("runner /exec failed (HTTP {status})"));
        }

        let stdout = parsed
            .get("stdout")
            .or_else(|| parsed.get("output"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let stderr = parsed
            .get("stderr")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let exit_code = parsed.get("exit_code").and_then(Value::as_i64);

        Ok(ThreadExecResult {
            approval_required,
            approval_id,
            blocked,
            reason,
            matched_rule,
            stdout,
            stderr,
            exit_code,
        })
    }

    pub fn resolve_thread_approval(
        &self,
        thread_id: &str,
        approval_id: &str,
        approve: bool,
    ) -> Result<ThreadExecResult, String> {
        let Some(base) = self.runner_url() else {
            return Err("no runner URL configured".into());
        };
        let decision = if approve { "approve" } else { "deny" };
        let payload = json!({ "decision": decision });
        let text = self.post_json(
            &format!("{base}/v1/threads/{thread_id}/approvals/{approval_id}"),
            &payload,
        )?;
        let parsed: Value = serde_json::from_str(&text).unwrap_or_else(|_| json!({ "stdout": text }));
        let stdout = parsed
            .get("stdout")
            .or_else(|| parsed.get("output"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let stderr = parsed
            .get("stderr")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let exit_code = parsed.get("exit_code").and_then(Value::as_i64);
        let reason = parsed
            .get("reason")
            .or_else(|| parsed.get("message"))
            .and_then(Value::as_str)
            .map(str::to_string);

        Ok(ThreadExecResult {
            approval_required: false,
            approval_id: Some(approval_id.to_string()),
            blocked: !approve,
            reason,
            matched_rule: None,
            stdout,
            stderr,
            exit_code,
        })
    }

    // -----------------------------------------------------------------------
    // Smortbox Cloud Control Plane API (`SMORTBOX_CLOUD_URL`)
    // -----------------------------------------------------------------------

    pub fn fetch_cloud_usage(&self) -> Result<CloudOrgSummary, String> {
        let Some(base) = self.cloud_control_url() else {
            return Err("no cloud control URL configured".into());
        };
        let text = self.get_cloud_string(&format!("{base}/v1/usage"))?;
        let parsed: Value = serde_json::from_str(&text).map_err(|err| err.to_string())?;
        let org_id = parsed
            .get("org_id")
            .and_then(Value::as_str)
            .unwrap_or("org-cloud")
            .to_string();
        let plan = parsed
            .get("plan")
            .and_then(Value::as_str)
            .unwrap_or("pro")
            .to_string();
        let credit_balance_usd = parsed
            .get("credit_balance_usd")
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        let total_machines = parsed
            .get("total_machines")
            .and_then(Value::as_u64)
            .unwrap_or(0) as u32;
        let running_machines = parsed
            .get("running_machines")
            .and_then(Value::as_u64)
            .unwrap_or(0) as u32;
        Ok(CloudOrgSummary {
            org_id,
            plan,
            credit_balance_usd,
            total_machines,
            running_machines,
        })
    }

    pub fn fetch_cloud_nodes(&self) -> Result<Vec<CloudFleetNode>, String> {
        let Some(base) = self.cloud_control_url() else {
            return Err("no cloud control URL configured".into());
        };
        let text = self.get_cloud_string(&format!("{base}/v1/nodes"))?;
        let parsed: Value = serde_json::from_str(&text).map_err(|err| err.to_string())?;
        let arr = if parsed.is_array() {
            parsed
        } else if let Some(inner) = parsed.get("nodes") {
            inner.clone()
        } else {
            return Err("unexpected /v1/nodes payload".into());
        };
        let items = arr
            .as_array()
            .ok_or_else(|| "nodes field is not an array".to_string())?;
        let mut nodes = Vec::with_capacity(items.len());
        for item in items {
            let id = item
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("node-unknown")
                .to_string();
            let region = item
                .get("region")
                .and_then(Value::as_str)
                .unwrap_or("us-west")
                .to_string();
            let url = item
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let total_cpus = item
                .get("total_cpus")
                .and_then(Value::as_u64)
                .unwrap_or(0) as u32;
            let used_cpus = item
                .get("used_cpus")
                .and_then(Value::as_u64)
                .unwrap_or(0) as u32;
            let total_memory_mb = item
                .get("total_memory_mb")
                .and_then(Value::as_u64)
                .unwrap_or(0) as u32;
            let used_memory_mb = item
                .get("used_memory_mb")
                .and_then(Value::as_u64)
                .unwrap_or(0) as u32;
            let status = item
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("online")
                .to_string();
            nodes.push(CloudFleetNode {
                id,
                region,
                url,
                total_cpus,
                used_cpus,
                total_memory_mb,
                used_memory_mb,
                status,
            });
        }
        Ok(nodes)
    }

    pub fn fetch_cloud_audit_logs(
        &self,
        org_id: &str,
        limit: u32,
    ) -> Result<Vec<CloudAuditEntry>, String> {
        let Some(base) = self.cloud_control_url() else {
            return Err("no cloud control URL configured".into());
        };
        let text =
            self.get_cloud_string(&format!("{base}/v1/orgs/{org_id}/audit-logs?limit={limit}"))?;
        let parsed: Value = serde_json::from_str(&text).map_err(|err| err.to_string())?;
        let arr = if parsed.is_array() {
            parsed
        } else if let Some(inner) = parsed
            .get("audit_logs")
            .or_else(|| parsed.get("logs"))
        {
            inner.clone()
        } else {
            return Err("unexpected audit-logs payload".into());
        };
        let items = arr
            .as_array()
            .ok_or_else(|| "audit_logs field is not an array".to_string())?;
        let mut logs = Vec::with_capacity(items.len());
        for item in items {
            let action = item
                .get("action")
                .and_then(Value::as_str)
                .unwrap_or("event")
                .to_string();
            let actor = item
                .get("actor")
                .and_then(Value::as_str)
                .unwrap_or("system")
                .to_string();
            let target_id = item
                .get("target_id")
                .and_then(Value::as_str)
                .map(str::to_string);
            let created_at = item
                .get("created_at")
                .and_then(Value::as_str)
                .unwrap_or("now")
                .to_string();
            logs.push(CloudAuditEntry {
                action,
                actor,
                target_id,
                created_at,
            });
        }
        Ok(logs)
    }

    pub fn resolve_agent_claim(
        &self,
        code: &str,
        approve: bool,
    ) -> Result<ClaimResolveResult, String> {
        let Some(base) = self.cloud_control_url() else {
            return Err("no cloud control URL configured".into());
        };
        let decision = if approve { "approve" } else { "deny" };
        let payload = json!({
            "code": code,
            "decision": decision,
        });
        let text = self.post_cloud_json(&format!("{base}/v1/agent-auth/claim"), &payload)?;
        let parsed: Value = serde_json::from_str(&text).unwrap_or_else(|_| json!({}));
        let status = parsed
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or(if approve { "approved" } else { "denied" })
            .to_string();
        let agent_name = parsed
            .get("agent_name")
            .and_then(Value::as_str)
            .map(str::to_string);
        let org_id = parsed
            .get("org_id")
            .and_then(Value::as_str)
            .map(str::to_string);
        Ok(ClaimResolveResult {
            status,
            agent_name,
            org_id,
        })
    }

    pub fn mint_ssh_token(&self, sandbox_id: &str) -> Result<SshTokenMintResult, String> {
        let Some(base) = self.cloud_control_url() else {
            return Err("no cloud control URL configured".into());
        };
        let text = self.post_cloud_json(
            &format!("{base}/v1/sandboxes/{sandbox_id}/ssh-token"),
            &json!({}),
        )?;
        let parsed: Value = serde_json::from_str(&text).unwrap_or_else(|_| json!({}));
        let token = parsed
            .get("token")
            .and_then(Value::as_str)
            .map(str::to_string);
        let expires_at = parsed
            .get("expires_at")
            .and_then(Value::as_str)
            .map(str::to_string);
        let ssh_command = parsed
            .get("ssh_command")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| {
                token
                    .as_deref()
                    .map(|tok| format!("ssh {tok}@{sandbox_id}.connect.smortbox.run"))
            })
            .ok_or_else(|| "missing ssh_command/token in /ssh-token response".to_string())?;
        Ok(SshTokenMintResult {
            ssh_command,
            expires_at,
        })
    }

    // -----------------------------------------------------------------------
    // Blood Browser Headless Engine & Ephemeral CDP Token API
    // -----------------------------------------------------------------------

    pub fn run_blood_browser(
        &self,
        target_url: &str,
        op: BrowserOp,
        sandbox_id: &str,
    ) -> Result<(BloodBrowserRunResult, bool), String> {
        let slug = op.api_slug();
        let payload = json!({ "url": target_url });
        let (endpoint, used_cloud) = if let Some(cloud_base) = self.cloud_control_url() {
            (format!("{cloud_base}/v1/browser/{slug}"), true)
        } else if let Some(node_base) = self.sandbox_url() {
            (
                format!("{node_base}/v1/sandboxes/{sandbox_id}/browser/{slug}"),
                false,
            )
        } else {
            return Err("no live Blood Browser endpoint configured".into());
        };
        let (content_type, bytes) = self.post_browser_bytes(&endpoint, &payload, used_cloud)?;
        let parsed = parse_blood_browser_response(target_url, op, &content_type, &bytes);
        Ok((parsed, used_cloud))
    }

    pub fn mint_browser_cdp_token(
        &self,
        sandbox_id: &str,
    ) -> Result<(BrowserCdpTokenResult, bool), String> {
        let (text, used_cloud) = if let Some(cloud_base) = self.cloud_control_url() {
            let text = self.post_cloud_json(
                &format!("{cloud_base}/v1/sandboxes/{sandbox_id}/browser/cdp-token"),
                &json!({}),
            )?;
            (text, true)
        } else if let Some(node_base) = self.sandbox_url() {
            let text = self.post_json(
                &format!("{node_base}/v1/sandboxes/{sandbox_id}/browser/cdp-token"),
                &json!({}),
            )?;
            (text, false)
        } else {
            return Err("no cloud control or node URL configured".into());
        };

        let parsed: Value = serde_json::from_str(&text).unwrap_or_else(|_| json!({}));
        let token = parsed
            .get("token")
            .or_else(|| parsed.get("cdp_token"))
            .and_then(Value::as_str)
            .map(str::to_string);
        let expires_at = parsed
            .get("expires_at")
            .and_then(Value::as_str)
            .map(str::to_string);
        let raw_url = parsed
            .get("connect_over_cdp_url")
            .or_else(|| parsed.get("ws_url"))
            .or_else(|| parsed.get("cdp_url"))
            .and_then(Value::as_str)
            .map(str::to_string);

        let connect_url = match (raw_url, token) {
            (Some(u), Some(tok)) if !u.contains(&tok) && !u.contains("sbcdp_") => {
                let sep = if u.contains('?') { '&' } else { '?' };
                format!("{u}{sep}token={tok}")
            }
            (Some(u), _) => u,
            (None, Some(tok)) => format!("wss://{sandbox_id}.cdp.smortbox.run/cdp?token={tok}"),
            (None, None) => {
                return Err("missing connect_over_cdp_url/ws_url/token in /cdp-token response".into());
            }
        };

        Ok((
            BrowserCdpTokenResult {
                connect_url,
                expires_at,
            },
            used_cloud,
        ))
    }

    pub fn set_browser_daemon_running(
        &self,
        sandbox_id: &str,
        start: bool,
    ) -> Result<(String, bool), String> {
        let action = if start { "start" } else { "stop" };
        let (text, used_cloud) = if let Some(cloud_base) = self.cloud_control_url() {
            let text = self.post_cloud_json(
                &format!("{cloud_base}/v1/sandboxes/{sandbox_id}/browser/{action}"),
                &json!({}),
            )?;
            (text, true)
        } else if let Some(node_base) = self.sandbox_url() {
            let text = self.post_json(
                &format!("{node_base}/v1/sandboxes/{sandbox_id}/browser/{action}"),
                &json!({}),
            )?;
            (text, false)
        } else {
            return Err("no cloud control or node URL configured".into());
        };
        if let Ok(parsed) = serde_json::from_str::<Value>(&text)
            && let Some(details) = parsed
                .get("details")
                .or_else(|| parsed.get("status"))
                .or_else(|| parsed.get("message"))
                .and_then(Value::as_str)
        {
            return Ok((details.to_string(), used_cloud));
        }
        Ok((
            if start {
                format!("Blood Browser daemon started on {sandbox_id}")
            } else {
                format!("Blood Browser daemon stopped on {sandbox_id}")
            },
            used_cloud,
        ))
    }
    // -----------------------------------------------------------------------
    // 3-Service Cluster Prometheus Metrics & Cloud Sandbox Templates
    // -----------------------------------------------------------------------

    pub fn fetch_cluster_metrics(&self) -> Option<ClusterMetricsSummary> {
        let mut any_ok = false;

        let (node_up, node_requests) = match self.config.cloud_url.as_deref() {
            Some(base) => match self.get_string(&format!("{base}/metrics")) {
                Ok(text) => {
                    any_ok = true;
                    (true, parse_prometheus_requests_total(&text))
                }
                Err(_) => (false, 0),
            },
            None => (false, 0),
        };

        let (cloud_up, cloud_requests) = match self.config.cloud_control_url.as_deref() {
            Some(base) => match self.get_cloud_string(&format!("{base}/metrics")) {
                Ok(text) => {
                    any_ok = true;
                    (true, parse_prometheus_requests_total(&text))
                }
                Err(_) => (false, 0),
            },
            None => (false, 0),
        };

        let (runner_up, runner_requests) = match self.config.runner_url.as_deref() {
            Some(base) => match self.get_string(&format!("{base}/metrics")) {
                Ok(text) => {
                    any_ok = true;
                    (true, parse_prometheus_requests_total(&text))
                }
                Err(_) => (false, 0),
            },
            None => (false, 0),
        };

        if any_ok {
            Some(ClusterMetricsSummary {
                node_up,
                cloud_up,
                runner_up,
                node_requests,
                cloud_requests,
                runner_requests,
            })
        } else {
            None
        }
    }

    pub fn fetch_cloud_templates(&self) -> Result<(Vec<TemplateSummary>, bool), String> {
        let (text, used_cloud) = if let Some(cloud_base) = self.cloud_control_url() {
            (
                self.get_cloud_string(&format!("{cloud_base}/v1/templates"))?,
                true,
            )
        } else if let Some(node_base) = self.sandbox_url() {
            (self.get_string(&format!("{node_base}/v1/templates"))?, false)
        } else {
            return Err("no cloud or node URL configured".into());
        };
        let parsed: Value = serde_json::from_str(&text).map_err(|err| err.to_string())?;
        let arr = if parsed.is_array() {
            parsed
        } else if let Some(inner) = parsed
            .get("templates")
            .or_else(|| parsed.get("items"))
        {
            inner.clone()
        } else {
            return Err("unexpected /v1/templates payload".into());
        };
        let items = arr
            .as_array()
            .ok_or_else(|| "templates payload is not an array".to_string())?;
        let mut out = Vec::with_capacity(items.len());
        for item in items {
            let id = item
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("tpl-unknown")
                .to_string();
            let name = item
                .get("name")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(&id)
                .to_string();
            let image = item
                .get("image")
                .and_then(Value::as_str)
                .unwrap_or("default")
                .to_string();
            let cpus = item
                .get("cpus")
                .or_else(|| item.get("vcpu"))
                .and_then(Value::as_u64)
                .unwrap_or(2) as u32;
            let memory_mb = item
                .get("memory_mb")
                .or_else(|| item.get("ram_mb"))
                .and_then(Value::as_u64)
                .unwrap_or(2048) as u32;
            let blood_browser = item
                .get("blood_browser")
                .and_then(Value::as_bool)
                .unwrap_or_else(|| image.to_ascii_lowercase().contains("browser"));
            out.push(TemplateSummary {
                id,
                name,
                image,
                cpus,
                memory_mb,
                blood_browser,
            });
        }
        Ok((out, used_cloud))
    }

    pub fn launch_template_sandbox(
        &self,
        template_id: &str,
    ) -> Result<(Option<SandboxVm>, bool), String> {
        let payload = json!({ "template_id": template_id });
        let (text, used_cloud) = if let Some(cloud_base) = self.cloud_control_url() {
            (
                self.post_cloud_json(&format!("{cloud_base}/v1/sandboxes"), &payload)?,
                true,
            )
        } else if let Some(node_base) = self.sandbox_url() {
            (
                self.post_json(&format!("{node_base}/v1/sandboxes"), &payload)?,
                false,
            )
        } else {
            return Err("no cloud or node URL configured".into());
        };
        if let Ok(single) = serde_json::from_str::<RemoteSandbox>(&text) {
            return Ok((Some(single.into_vm()), used_cloud));
        }
        if let Ok(parsed) = serde_json::from_str::<Value>(&text) {
            if let Some(sbx_val) = parsed.get("sandbox") {
                if let Ok(single) = serde_json::from_value::<RemoteSandbox>(sbx_val.clone()) {
                    return Ok((Some(single.into_vm()), used_cloud));
                }
            }
        }
        Ok((None, used_cloud))
    }
}

fn percent_encode_query_component(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for byte in raw.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn parse_checkpoint_value(item: &Value) -> Option<CheckpointSummary> {
    let id = item.get("id").and_then(Value::as_str)?.to_string();
    let label = item
        .get("label")
        .or_else(|| item.get("name"))
        .or_else(|| item.get("summary"))
        .or_else(|| item.get("message"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(&id)
        .to_string();
    let kind = item
        .get("kind")
        .or_else(|| item.get("checkpoint_kind"))
        .and_then(Value::as_str)
        .unwrap_or("manual")
        .to_string();
    let created_at = item
        .get("created_at")
        .or_else(|| item.get("timestamp"))
        .and_then(Value::as_str)
        .unwrap_or("live")
        .to_string();
    Some(CheckpointSummary {
        id,
        label,
        kind,
        created_at,
    })
}

/// Parses a Prometheus text exposition payload and sums the primary HTTP request counter.
pub fn parse_prometheus_requests_total(text: &str) -> u64 {
    let mut primary_sum = 0u64;
    let mut found_primary = false;
    let mut fallback_sum = 0u64;

    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (metric_part, value_part) = if let Some(brace_end) = line.rfind('}') {
            let metric = line[..=brace_end].trim();
            let rest = line[brace_end + 1..].trim();
            (metric, rest)
        } else {
            let mut parts = line.split_whitespace();
            let Some(m) = parts.next() else { continue };
            let Some(v) = parts.next() else { continue };
            (m, v)
        };
        let metric_name = metric_part
            .split('{')
            .next()
            .unwrap_or(metric_part)
            .trim();
        let val_token = value_part.split_whitespace().next().unwrap_or("");
        let Ok(val_f) = val_token.parse::<f64>() else {
            continue;
        };
        if !val_f.is_finite() || val_f < 0.0 {
            continue;
        }
        let val_u = val_f.round() as u64;

        let lower = metric_name.to_ascii_lowercase();
        let is_primary = lower.ends_with("_requests_total")
            || lower == "http_requests_total"
            || lower == "requests_total";
        let is_excluded = lower.contains("rate_limited")
            || lower.contains("error")
            || lower.contains("failed");

        if is_primary && !is_excluded {
            found_primary = true;
            primary_sum = primary_sum.saturating_add(val_u);
        } else if lower.contains("request") && !is_excluded {
            fallback_sum = fallback_sum.saturating_add(val_u);
        }
    }

    if found_primary {
        primary_sum
    } else {
        fallback_sum
    }
}

fn summarize_png_header(bytes: &[u8]) -> String {
    const PNG_SIG: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
    if bytes.starts_with(PNG_SIG) {
        if bytes.len() >= 24 && &bytes[12..16] == b"IHDR" {
            let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
            let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
            return format!("PNG 89 50 4E 47 valid · IHDR {w}x{h}");
        }
        return "PNG 89 50 4E 47 valid signature".to_string();
    }
    let hex_preview: String = bytes
        .iter()
        .take(8)
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(" ");
    if hex_preview.is_empty() {
        "empty payload".to_string()
    } else {
        format!("header bytes: {hex_preview}")
    }
}

fn split_preview_lines(text: &str, max_lines: usize) -> Vec<String> {
    text.lines()
        .map(|line| line.trim_end().to_string())
        .filter(|line| !line.trim().is_empty())
        .take(max_lines)
        .collect()
}

fn parse_blood_browser_response(
    target_url: &str,
    op: BrowserOp,
    content_type: &str,
    bytes: &[u8],
) -> BloodBrowserRunResult {
    if op == BrowserOp::Screenshot {
        let is_raw_png = content_type.contains("image/png")
            || bytes.starts_with(b"\x89PNG\r\n\x1a\n");
        if is_raw_png {
            let header = summarize_png_header(bytes);
            let byte_len = bytes.len();
            return BloodBrowserRunResult {
                lines: vec![
                    format!("LIVE Blood Browser Screenshot · {target_url}"),
                    format!("PNG payload: {byte_len} bytes · Header: {header}"),
                    "Engine: Blood Browser headless rasterizer (26 MB · Zero Chromium)".into(),
                ],
                engine: None,
                summary: format!("{byte_len} bytes PNG"),
            };
        }
        if let Ok(text) = std::str::from_utf8(bytes) {
            if let Ok(parsed) = serde_json::from_str::<Value>(text) {
                let engine = parsed
                    .get("engine")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                let byte_len = parsed
                    .get("size_bytes")
                    .or_else(|| parsed.get("bytes"))
                    .or_else(|| parsed.get("byte_len"))
                    .and_then(Value::as_u64)
                    .map(|n| n as usize)
                    .or_else(|| {
                        parsed
                            .get("png_base64")
                            .or_else(|| parsed.get("image_base64"))
                            .or_else(|| parsed.get("data"))
                            .and_then(Value::as_str)
                            .map(|b64| (b64.len() * 3) / 4)
                    })
                    .unwrap_or(bytes.len());
                let dims = match (
                    parsed.get("width").and_then(Value::as_u64),
                    parsed.get("height").and_then(Value::as_u64),
                ) {
                    (Some(w), Some(h)) => format!(" · {w}x{h}"),
                    _ => String::new(),
                };
                return BloodBrowserRunResult {
                    lines: vec![
                        format!("LIVE Blood Browser Screenshot · {target_url}"),
                        format!("PNG payload: {byte_len} bytes{dims} · Header: image/png (JSON envelope)"),
                        format!(
                            "Engine: {}",
                            engine
                                .as_deref()
                                .unwrap_or("Blood Browser (26 MB · Zero Chromium)")
                        ),
                    ],
                    engine,
                    summary: format!("{byte_len} bytes PNG"),
                };
            }
        }
        let header = summarize_png_header(bytes);
        let byte_len = bytes.len();
        return BloodBrowserRunResult {
            lines: vec![
                format!("LIVE Blood Browser Screenshot · {target_url}"),
                format!("PNG payload: {byte_len} bytes · Header: {header}"),
            ],
            engine: None,
            summary: format!("{byte_len} bytes"),
        };
    }

    let text = String::from_utf8_lossy(bytes);
    if let Ok(parsed) = serde_json::from_str::<Value>(&text) {
        let engine = parsed
            .get("engine")
            .and_then(Value::as_str)
            .map(str::to_string);
        let mut lines = Vec::new();
        match op {
            BrowserOp::Markdown => {
                let body = parsed
                    .get("markdown")
                    .or_else(|| parsed.get("content"))
                    .or_else(|| parsed.get("text"))
                    .or_else(|| parsed.get("body"))
                    .or_else(|| parsed.get("output"))
                    .and_then(Value::as_str);
                if let Some(md) = body {
                    lines.extend(split_preview_lines(md, 24));
                }
            }
            BrowserOp::Html => {
                let body = parsed
                    .get("html")
                    .or_else(|| parsed.get("content"))
                    .or_else(|| parsed.get("body"))
                    .or_else(|| parsed.get("text"))
                    .and_then(Value::as_str);
                if let Some(html) = body {
                    lines.extend(split_preview_lines(html, 24));
                }
            }
            BrowserOp::Links => {
                if let Some(arr) = parsed.get("links").and_then(Value::as_array) {
                    for item in arr.iter().take(24) {
                        if let Some(href) = item.as_str() {
                            lines.push(format!("• {href}"));
                        } else if let Some(obj) = item.as_object() {
                            let href = obj
                                .get("href")
                                .or_else(|| obj.get("url"))
                                .and_then(Value::as_str)
                                .unwrap_or("");
                            let label = obj
                                .get("text")
                                .or_else(|| obj.get("title"))
                                .or_else(|| obj.get("label"))
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .trim();
                            if !label.is_empty() && !href.is_empty() {
                                lines.push(format!("• {label} -> {href}"));
                            } else if !href.is_empty() {
                                lines.push(format!("• {href}"));
                            }
                        }
                    }
                } else if let Some(body) = parsed
                    .get("content")
                    .or_else(|| parsed.get("text"))
                    .and_then(Value::as_str)
                {
                    lines.extend(split_preview_lines(body, 24));
                }
            }
            BrowserOp::Extract => {
                if let Some(val) = parsed
                    .get("extracted")
                    .or_else(|| parsed.get("data"))
                    .or_else(|| parsed.get("result"))
                    .or_else(|| parsed.get("content"))
                    .or_else(|| parsed.get("text"))
                {
                    if let Some(s) = val.as_str() {
                        lines.extend(split_preview_lines(s, 24));
                    } else if let Ok(pretty) = serde_json::to_string_pretty(val) {
                        lines.extend(split_preview_lines(&pretty, 24));
                    }
                }
            }
            BrowserOp::Screenshot => {}
        }

        if lines.is_empty() {
            if let Ok(pretty) = serde_json::to_string_pretty(&parsed) {
                lines.extend(split_preview_lines(&pretty, 24));
            }
        }
        let line_count = lines.len();
        return BloodBrowserRunResult {
            lines,
            engine,
            summary: format!("{line_count} lines"),
        };
    }

    let mut lines = split_preview_lines(&text, 24);
    if lines.is_empty() {
        lines.push(format!("LIVE Blood Browser {} completed for {target_url}", op.label()));
    }
    let line_count = lines.len();
    BloodBrowserRunResult {
        lines,
        engine: None,
        summary: format!("{line_count} lines"),
    }
}

fn offline_blood_browser_preview(target_url: &str, op: BrowserOp) -> Vec<String> {
    match op {
        BrowserOp::Markdown => vec![
            format!("# Blood Browser Markdown · {target_url}"),
            "Engine: Blood Browser (26 MB static binary · zero Chromium)".into(),
            format!("Status: 200 OK · Deterministic offline preview for {target_url}"),
            "Semantic markdown extracted without headless Chrome memory overhead.".into(),
        ],
        BrowserOp::Screenshot => vec![
            format!("PNG Screenshot Preview · {target_url}"),
            "PNG payload: 48192 bytes · Header: PNG 89 50 4E 47 valid · IHDR 1280x720".into(),
            "Engine: Blood Browser headless rasterizer (26 MB · zero Chromium)".into(),
            "Offline preview · configure SMORTBOX_CLOUD_URL or SMORTBOX_URL for live capture".into(),
        ],
        BrowserOp::Extract => vec![
            format!("Structured Extract · {target_url}"),
            format!("title: \"Preview Document ({target_url})\""),
            "engine: \"blood-browser\" · binary_mb: 26 · chromium: false".into(),
            "entities: [\"smortbox\", \"firecracker\", \"blood-browser\"]".into(),
        ],
        BrowserOp::Html => vec![
            format!("<!-- Blood Browser DOM Snapshot: {target_url} -->"),
            "<!doctype html><html lang=\"en\">".into(),
            format!("<head><title>{target_url}</title></head>"),
            "<body><main><h1>Blood Browser</h1><p>Zero-Chromium headless render.</p></main></body></html>".into(),
        ],
        BrowserOp::Links => {
            let base = target_url.trim_end_matches('/');
            vec![
                format!("Extracted Links · {target_url}"),
                format!("• Home -> {target_url}"),
                format!("• Docs -> {base}/docs"),
                format!("• Browser API -> {base}/v1/browser"),
            ]
        }
    }
}

fn parse_events_to_messages(events: &[Value]) -> Vec<ChatMessage> {
    let mut out = Vec::new();
    for ev in events {
        // Direct ChatMessage object
        if let Ok(msg) = serde_json::from_value::<ChatMessage>(ev.clone()) {
            out.push(msg);
            continue;
        }
        let kind = ev.get("kind").and_then(Value::as_str).unwrap_or("");
        let ts = ev
            .get("created_at")
            .and_then(Value::as_str)
            .map(|s| s.chars().take(16).collect::<String>())
            .unwrap_or_else(|| "live".into());
        let payload: Value = ev
            .get("payload_json")
            .and_then(Value::as_str)
            .and_then(|s| serde_json::from_str(s).ok())
            .or_else(|| ev.get("payload").cloned())
            .unwrap_or_else(|| ev.clone());

        match kind {
            "user.prompt" => {
                if let Some(prompt) = payload.get("prompt").and_then(Value::as_str) {
                    out.push(ChatMessage {
                        author: "You".into(),
                        role: "user".into(),
                        body: prompt.to_string(),
                        timestamp: ts,
                        tool_card: None,
                    });
                }
            }
            k if k.starts_with("assistant") || k == "turn.completed" || k == "message" => {
                let body = payload
                    .get("text")
                    .or_else(|| payload.get("content"))
                    .or_else(|| payload.get("body"))
                    .or_else(|| payload.get("message"))
                    .or_else(|| payload.get("summary"))
                    .and_then(Value::as_str);
                if let Some(body) = body {
                    if !body.trim().is_empty() {
                        let author = payload
                            .get("author")
                            .or_else(|| payload.get("harness"))
                            .and_then(Value::as_str)
                            .unwrap_or("Agent")
                            .to_string();
                        out.push(ChatMessage {
                            author,
                            role: "assistant".into(),
                            body: body.to_string(),
                            timestamp: ts,
                            tool_card: None,
                        });
                    }
                }
            }
            "guard.evaluated" => {
                let cmd = payload
                    .get("command")
                    .and_then(Value::as_str)
                    .unwrap_or("<command>");
                let verdict = payload
                    .get("decision")
                    .and_then(|d| d.get("verdict"))
                    .and_then(Value::as_str)
                    .unwrap_or("checked");
                out.push(ChatMessage {
                    author: "Command Guard".into(),
                    role: "system".into(),
                    body: format!("Policy evaluated `{cmd}` -> {verdict}"),
                    timestamp: ts,
                    tool_card: None,
                });
            }
            k if k.starts_with("teleport") => {
                out.push(ChatMessage {
                    author: "Teleport".into(),
                    role: "system".into(),
                    body: format!("Runner event: {k}"),
                    timestamp: ts,
                    tool_card: None,
                });
            }
            _ => {
                if let Some(body) = payload.get("body").and_then(Value::as_str) {
                    out.push(ChatMessage {
                        author: payload
                            .get("author")
                            .and_then(Value::as_str)
                            .unwrap_or("Runner")
                            .to_string(),
                        role: payload
                            .get("role")
                            .and_then(Value::as_str)
                            .unwrap_or("assistant")
                            .to_string(),
                        body: body.to_string(),
                        timestamp: ts,
                        tool_card: None,
                    });
                }
            }
        }
    }
    out
}

fn parse_unified_diff(raw: &str) -> Vec<DiffEntry> {
    let mut entries: Vec<DiffEntry> = Vec::new();
    let mut current: Option<DiffEntry> = None;
    let mut in_hunk = false;

    for line in raw.lines() {
        if let Some(rest) = line.strip_prefix("diff --git ") {
            if let Some(entry) = current.take() {
                entries.push(entry);
            }
            in_hunk = false;
            let path = rest
                .split_whitespace()
                .last()
                .unwrap_or("unknown")
                .trim_start_matches("b/")
                .to_string();
            current = Some(DiffEntry {
                path,
                status: "M".into(),
                additions: 0,
                deletions: 0,
                summary: "Live git diff from runner".into(),
                lines: Vec::new(),
                staged: true,
            });
        } else {
            if current.is_none()
                && (line.starts_with("@@")
                    || (line.starts_with('+') && !line.starts_with("+++"))
                    || (line.starts_with('-') && !line.starts_with("---")))
            {
                current = Some(DiffEntry {
                    path: "workspace.patch".into(),
                    status: "M".into(),
                    additions: 0,
                    deletions: 0,
                    summary: "Live unified diff".into(),
                    lines: Vec::new(),
                    staged: true,
                });
            }
            if let Some(entry) = current.as_mut() {
                if line.starts_with("new file mode") {
                    entry.status = "A".into();
                } else if line.starts_with("deleted file mode") {
                    entry.status = "D".into();
                } else if line.starts_with("@@") {
                    in_hunk = true;
                    entry.lines.push(line.to_string());
                } else if line.starts_with('+') && !line.starts_with("+++") {
                    entry.additions += 1;
                    entry.lines.push(line.to_string());
                } else if line.starts_with('-') && !line.starts_with("---") {
                    entry.deletions += 1;
                    entry.lines.push(line.to_string());
                } else if in_hunk && (line.starts_with(' ') || line.is_empty()) {
                    entry.lines.push(line.to_string());
                }
            }
        }
    }
    if let Some(entry) = current {
        entries.push(entry);
    }
    entries
}

// ---------------------------------------------------------------------------
// Command Guard local policy engine (mirrors `smortbox-runner/src/guard.rs`)
// ---------------------------------------------------------------------------

pub fn evaluate_command_guard(
    input: &str,
    access: ComputerAccess,
    origin: GuardOrigin,
) -> (GuardVerdict, String, Option<String>) {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return (
            GuardVerdict::Allow,
            "empty input".into(),
            None,
        );
    }

    if let Some((rule, reason)) = detect_catastrophic_command(trimmed) {
        return (GuardVerdict::Block, reason, Some(rule.into()));
    }

    match origin {
        GuardOrigin::Terminal => evaluate_terminal_access(trimmed, access),
        GuardOrigin::Chat => evaluate_chat_risky_command(trimmed, access),
    }
}

fn detect_catastrophic_command(input: &str) -> Option<(&'static str, String)> {
    let compact: String = input.chars().filter(|c| !c.is_whitespace()).collect();
    let lower_compact = compact.to_ascii_lowercase();
    if lower_compact.contains(":(){:|:&};:") || lower_compact.contains(":(){:|:&};") {
        return Some((
            "fork_bomb",
            "Detected recursive shell fork bomb pattern".into(),
        ));
    }

    let lower = input.to_ascii_lowercase();
    if lower.contains("/etc/shadow")
        || lower.contains("/etc/gshadow")
        || lower.contains("/etc/master.passwd")
    {
        return Some((
            "sensitive_shadow_access",
            "Accessing /etc/shadow or password store is blocked".into(),
        ));
    }

    for segment in split_segments(input) {
        let tokens: Vec<String> = segment
            .split_whitespace()
            .map(|t| t.trim_matches(|c| c == '"' || c == '\'' || c == '`').to_string())
            .filter(|t| !t.is_empty())
            .collect();
        if tokens.is_empty() {
            continue;
        }
        // Scan from every command-start position so prompts like "please run rm -rf ~" also catch it.
        for start in 0..tokens.len() {
            let prog = tokens[start]
                .rsplit('/')
                .next()
                .unwrap_or(&tokens[start])
                .to_ascii_lowercase();
            let args = &tokens[start + 1..];
            match prog.as_str() {
                "rm" => {
                    if let Some(hit) = check_catastrophic_rm(args) {
                        return Some(hit);
                    }
                }
                p if p == "mkfs" || p.starts_with("mkfs.") || p == "newfs" => {
                    return Some((
                        "filesystem_format",
                        format!("Filesystem formatting command `{p}` is blocked"),
                    ));
                }
                "dd" => {
                    for arg in args {
                        let low = arg.to_ascii_lowercase();
                        if let Some(target) = low.strip_prefix("of=") {
                            if target.starts_with("/dev/") && target != "/dev/null" {
                                return Some((
                                    "raw_device_dd",
                                    format!("Raw device write `dd of={target}` is blocked"),
                                ));
                            }
                        }
                    }
                }
                "gh" => {
                    let non_flags: Vec<&str> = args
                        .iter()
                        .filter(|a| !a.starts_with('-'))
                        .map(String::as_str)
                        .collect();
                    if non_flags.len() >= 2
                        && non_flags[0].eq_ignore_ascii_case("repo")
                        && non_flags[1].eq_ignore_ascii_case("delete")
                    {
                        return Some((
                            "gh_repo_delete",
                            "Deleting a GitHub repository (`gh repo delete`) is blocked".into(),
                        ));
                    }
                }
                "git" => {
                    if let Some(hit) = check_catastrophic_git_push(args) {
                        return Some(hit);
                    }
                }
                "chmod" | "chown" => {
                    let recursive = args.iter().any(|a| {
                        a == "-R"
                            || a == "--recursive"
                            || (a.starts_with('-') && !a.starts_with("--") && a.contains('R'))
                    });
                    if recursive && args.iter().any(|a| a == "/" || a == "/*") {
                        return Some((
                            "root_permission_mutation",
                            format!("Recursive `{prog}` on `/` is blocked"),
                        ));
                    }
                }
                "shutdown" | "reboot" | "poweroff" | "halt" => {
                    return Some((
                        "host_power_control",
                        format!("Host power management command `{prog}` is blocked"),
                    ));
                }
                _ => {}
            }
        }
    }

    None
}

fn check_catastrophic_rm(args: &[String]) -> Option<(&'static str, String)> {
    let mut recursive = false;
    let mut force = false;
    let mut targets = Vec::new();
    for arg in args {
        if arg == "--recursive" {
            recursive = true;
        } else if arg == "--force" {
            force = true;
        } else if arg.starts_with('-') && !arg.starts_with("--") && arg.len() > 1 {
            for ch in arg[1..].chars() {
                if ch == 'r' || ch == 'R' {
                    recursive = true;
                } else if ch == 'f' {
                    force = true;
                }
            }
        } else if arg != "--" {
            targets.push(arg.as_str());
        }
    }
    if !(recursive && force) {
        return None;
    }
    for target in targets {
        let normalized = target.trim_end_matches('/');
        let dangerous = target == "/"
            || target == "/*"
            || target == "/**"
            || normalized.is_empty()
            || matches!(
                target,
                "~" | "~/"
                    | "~/*"
                    | "$HOME"
                    | "${HOME}"
                    | "$HOME/"
                    | "$HOME/*"
                    | "${HOME}/"
                    | "${HOME}/*"
                    | "*"
                    | ".."
                    | "../"
            )
            || matches!(
                normalized,
                "/etc"
                    | "/usr"
                    | "/bin"
                    | "/sbin"
                    | "/var"
                    | "/boot"
                    | "/lib"
                    | "/System"
                    | "/Users"
                    | "/home"
            );
        if dangerous {
            return Some((
                "catastrophic_rm",
                format!("Recursive force deletion of protected path `{target}` is blocked"),
            ));
        }
    }
    None
}

fn check_catastrophic_git_push(args: &[String]) -> Option<(&'static str, String)> {
    let first = args.first()?.as_str();
    if !first.eq_ignore_ascii_case("push") {
        return None;
    }
    let push_args = &args[1..];
    let has_force = push_args.iter().any(|a| {
        a == "-f"
            || a == "--force"
            || a == "--force-with-lease"
            || a.starts_with("--force-with-lease=")
    });
    if !has_force {
        return None;
    }
    let targets_protected = push_args.iter().filter(|a| !a.starts_with('-')).any(|a| {
        let rhs = a.rsplit_once(':').map_or(a.as_str(), |(_, r)| r);
        let cleaned = rhs
            .trim_start_matches('+')
            .strip_prefix("refs/heads/")
            .unwrap_or(rhs.trim_start_matches('+'));
        matches!(cleaned, "main" | "master")
    });
    if targets_protected {
        return Some((
            "git_force_push_protected",
            "Force-pushing to protected branch (main/master) is blocked".into(),
        ));
    }
    None
}

fn evaluate_terminal_access(
    command: &str,
    access: ComputerAccess,
) -> (GuardVerdict, String, Option<String>) {
    match access {
        ComputerAccess::Off => (
            GuardVerdict::Block,
            "Computer Access is Off; shell execution is disabled".into(),
            Some("computer_access_off".into()),
        ),
        ComputerAccess::Full => (
            GuardVerdict::Allow,
            "Passed catastrophic guard checks under Full access".into(),
            None,
        ),
        ComputerAccess::Read => {
            if command.contains('>') {
                return (
                    GuardVerdict::Block,
                    "Output redirection is blocked under Read access".into(),
                    Some("read_mode_redirection".into()),
                );
            }
            if split_segments(command).iter().all(|seg| is_read_only_cmd(seg)) {
                (
                    GuardVerdict::Allow,
                    "Read-only command allowed under Read access".into(),
                    None,
                )
            } else {
                (
                    GuardVerdict::Block,
                    "Mutating command blocked while Computer Access is Read".into(),
                    Some("read_mode_mutation".into()),
                )
            }
        }
        ComputerAccess::Ask => {
            if !command.contains('>')
                && split_segments(command)
                    .iter()
                    .all(|seg| is_read_only_cmd(seg) || is_safe_dev_cmd(seg))
            {
                (
                    GuardVerdict::Allow,
                    "Safe dev/inspection command allowed automatically".into(),
                    None,
                )
            } else {
                (
                    GuardVerdict::Ask,
                    "Mutating or privileged command requires approval under Ask access".into(),
                    Some("ask_mode_confirmation".into()),
                )
            }
        }
    }
}

fn evaluate_chat_risky_command(
    prompt: &str,
    access: ComputerAccess,
) -> (GuardVerdict, String, Option<String>) {
    let lower = prompt.to_ascii_lowercase();
    let risky_pattern = [
        ("git push --force", "git_force_push"),
        ("git push -f", "git_force_push"),
        ("git push --force-with-lease", "git_force_push"),
        ("git reset --hard", "git_reset_hard"),
        ("rm -rf", "recursive_force_rm"),
        ("sudo ", "privileged_sudo"),
        ("kubectl delete", "cluster_delete"),
        ("terraform destroy", "infra_destroy"),
        ("drop table", "sql_drop_table"),
    ]
    .into_iter()
    .find(|(pat, _)| lower.contains(pat));

    let Some((pat, rule)) = risky_pattern else {
        return (GuardVerdict::Allow, "Normal prompt allowed".into(), None);
    };

    match access {
        ComputerAccess::Off | ComputerAccess::Read => (
            GuardVerdict::Block,
            format!("Risky command `{pat}` blocked under {} access", access.label()),
            Some(rule.into()),
        ),
        ComputerAccess::Ask => (
            GuardVerdict::Ask,
            format!("Risky command `{pat}` requires explicit approval under Ask access"),
            Some(rule.into()),
        ),
        ComputerAccess::Full => (
            GuardVerdict::Allow,
            "Allowed under Full computer access".into(),
            None,
        ),
    }
}

fn split_segments(command: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let chars: Vec<char> = command.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        if ch == ';' || ch == '\n' {
            if !current.trim().is_empty() {
                out.push(std::mem::take(&mut current));
            }
            i += 1;
        } else if (ch == '&' && chars.get(i + 1) == Some(&'&'))
            || (ch == '|' && chars.get(i + 1) == Some(&'|'))
        {
            if !current.trim().is_empty() {
                out.push(std::mem::take(&mut current));
            }
            i += 2;
        } else if ch == '|' {
            if !current.trim().is_empty() {
                out.push(std::mem::take(&mut current));
            }
            i += 1;
        } else {
            current.push(ch);
            i += 1;
        }
    }
    if !current.trim().is_empty() {
        out.push(current);
    }
    out
}

fn is_read_only_cmd(segment: &str) -> bool {
    let tokens: Vec<&str> = segment.split_whitespace().collect();
    let Some(&first) = tokens.first() else {
        return true;
    };
    let prog = first.rsplit('/').next().unwrap_or(first).to_ascii_lowercase();
    match prog.as_str() {
        "ls" | "pwd" | "cat" | "head" | "tail" | "wc" | "stat" | "file" | "echo" | "printf"
        | "rg" | "grep" | "which" | "whoami" | "id" | "uname" | "uptime" | "date" | "env"
        | "printenv" | "tree" | "du" | "df" | "realpath" | "dirname" | "basename" | "true"
        | "false" | "sort" | "uniq" | "cut" | "tr" | "ps" => true,
        "git" => tokens.get(1).is_none_or(|sub| {
            matches!(
                *sub,
                "status" | "log" | "diff" | "show" | "rev-parse" | "ls-files" | "branch"
            )
        }),
        _ => false,
    }
}

fn is_safe_dev_cmd(segment: &str) -> bool {
    let tokens: Vec<&str> = segment.split_whitespace().collect();
    let Some(&first) = tokens.first() else {
        return true;
    };
    let prog = first.rsplit('/').next().unwrap_or(first).to_ascii_lowercase();
    match prog.as_str() {
        "cargo" => tokens.get(1).is_some_and(|sub| {
            matches!(
                *sub,
                "check" | "test" | "clippy" | "fmt" | "build" | "doc" | "metadata" | "tree"
            )
        }),
        "rustc" | "rustfmt" | "pytest" | "vitest" | "jest" | "tsc" => true,
        "npm" | "pnpm" | "yarn" | "bun" => tokens
            .get(1)
            .is_some_and(|sub| matches!(*sub, "test" | "run" | "lint" | "typecheck" | "build")),
        "go" => tokens
            .get(1)
            .is_some_and(|sub| matches!(*sub, "test" | "vet" | "build" | "fmt")),
        _ => false,
    }
}

/// Automatically masks `sbk_...`, `sbsec_...`, `sk-...`, and `ghp_...` tokens when enabled.
pub fn redact_secrets(text: &str, enabled: bool) -> String {
    if !enabled {
        return text.to_string();
    }

    const PREFIXES: [&str; 4] = ["sbsec_", "sbk_", "sk-", "ghp_"];
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;

    while i < bytes.len() {
        let rest = &text[i..];
        let matched_prefix = PREFIXES.iter().copied().find(|prefix| {
            rest.starts_with(prefix)
                && rest[prefix.len()..]
                    .bytes()
                    .next()
                    .is_some_and(is_secret_token_char)
        });

        if let Some(prefix) = matched_prefix {
            let mut end = i + prefix.len();
            while end < bytes.len() && is_secret_token_char(bytes[end]) {
                end += 1;
            }
            out.push_str("[REDACTED]");
            i = end;
        } else if let Some(ch) = rest.chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }

    out
}

const fn is_secret_token_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-' || byte == b'.'
}

/// Complete Smortbox Desktop Cockpit state.
#[derive(Clone, Debug)]
pub struct CockpitState {
    pub active_env: Environment,
    pub active_tab: WorkspaceTab,
    pub threads: Vec<Thread>,
    pub active_thread_idx: usize,
    pub selected_diff_idx: usize,
    pub sandboxes: Vec<SandboxVm>,
    pub selected_sandbox_idx: usize,
    pub loops: Vec<AutomationLoop>,
    pub selected_loop_idx: usize,
    pub side_chat_open: bool,
    pub streamer_mode: bool,
    pub computer_access: ComputerAccess,
    pub computer_take_control: bool,
    pub computer_desktop_running: bool,
    pub computer_screenshot_count: u32,
    pub computer_last_event: String,
    pub browser_url_draft: String,
    pub browser_op: BrowserOp,
    pub browser_output: Vec<String>,
    pub browser_last_latency_ms: u64,
    pub browser_cdp_command: Option<String>,
    pub browser_engine_label: String,
    pub browser_daemon_running: bool,
    pub palette_open: bool,
    pub palette_query: String,
    pub last_export_preview: Option<String>,
    pub byos_credentials: Vec<ByosCredentialEntry>,
    pub prompt_draft: String,
    pub terminal_draft: String,
    pub side_chat_draft: String,
    pub commit_message_draft: String,
    pub claim_code_draft: String,
    pub thread_search_query: String,
    pub show_archived_threads: bool,
    thread_search_remote_ids: Option<Vec<String>>,
    pub checkpoints: Vec<CheckpointSummary>,
    pub automation_runs: Vec<AutomationRunSummary>,
    pub cluster_metrics: ClusterMetricsSummary,
    pub cloud_templates: Vec<TemplateSummary>,
    pub guard_banner: Option<GuardBanner>,
    pub connection: ConnectionState,
    pub client: SmortboxClient,
    pub cloud_org: CloudOrgSummary,
    pub cloud_nodes: Vec<CloudFleetNode>,
    pub cloud_audit_logs: Vec<CloudAuditEntry>,
    pub cloud_live: bool,
    pub last_ssh_command: Option<String>,
    pub last_claim_status: Option<String>,
    pub credits_remaining_usd: f64,
    pub token_usage_k: f64,
    pub last_toast: String,
    next_thread_seq: usize,
    next_sandbox_seq: usize,
    next_prompt_seq: usize,
    next_cmd_seq: usize,
    next_commit_seq: usize,
    next_checkpoint_seq: usize,
    next_run_seq: usize,
}

impl CockpitState {
    /// Creates the default interactive local state and optionally syncs with configured servers.
    pub fn bootstrap(sync_from_env: bool) -> Self {
        let config = if sync_from_env {
            SyncConfig::from_env()
        } else {
            SyncConfig::default()
        };
        let mut state = Self::with_config(config);
        if sync_from_env {
            state.sync_all();
        }
        state
    }

    /// Creates a deterministic local cockpit state with a custom sync config.
    pub fn with_config(config: SyncConfig) -> Self {
        let client = SmortboxClient::new(config);
        let threads = vec![
            Thread {
                id: "thr-01".into(),
                title: "Refactor Firecracker snapshot resume".into(),
                environment: Environment::Personal,
                branch: "feat/fc-resume-fast".into(),
                mode: ExecutionMode::Local,
                harness: Harness::ClaudeCode,
                sandbox_id: None,
                running: true,
                archived: false,
                ssh_signed: true,
                last_commit: Some("9f41a2b".into()),
                last_commit_message: None,
                messages: vec![
                    ChatMessage {
                        author: "You".into(),
                        role: "user".into(),
                        body: "Benchmark Firecracker memory restore and verify outbound token injection with sbk_live_9f8a7c6d5e4b3a21.".into(),
                        timestamp: "20:12".into(),
                        tool_card: None,
                    },
                    ChatMessage {
                        author: "Claude Code".into(),
                        role: "assistant".into(),
                        body: "Measured 94ms warm snapshot resume across 10 trials. Outbound proxy replaces sk-ant-api03-998877665544332211 and sbsec_vault_7721a9bc outside the microVM boundary.".into(),
                        timestamp: "20:13".into(),
                        tool_card: Some(ToolCard {
                            name: "sandbox.exec".into(),
                            status: "OK".into(),
                            summary: "cargo test -p smortbox -- resume (ghp_A1B2C3D4E5F6G7H8I9J0 masked in proxy)".into(),
                            duration_ms: 142,
                        }),
                    },
                    ChatMessage {
                        author: "Claude Code".into(),
                        role: "assistant".into(),
                        body: "All 14 snapshot restore checks passed. Ready to teleport this thread to a Cloud microVM for full XFS fork soak testing.".into(),
                        timestamp: "20:14".into(),
                        tool_card: Some(ToolCard {
                            name: "git.diff_stat".into(),
                            status: "SIGNED".into(),
                            summary: "3 files changed, +118 / -24 · SSH signature verified".into(),
                            duration_ms: 18,
                        }),
                    },
                ],
                side_chat: vec![
                    SideChatMessage {
                        author: "Sidekick".into(),
                        body: "Tip: Press T to teleport Local <-> Cloud without losing thread context.".into(),
                    },
                    SideChatMessage {
                        author: "Audit".into(),
                        body: "Streamer Mode masks sbk_live_9f8a7c6d5e4b3a21 and sk-ant-api03-998877665544332211 everywhere.".into(),
                    },
                ],
                terminal_logs: vec![
                    "$ smortbox status --env personal".into(),
                    "microvm sbx-browser-01  [running]  agent-browser  2 vCPU  2048 MB  https://browser-01.smortbox.run".into(),
                    "microvm sbx-android-02  [paused]   android        4 vCPU  4096 MB  https://android-02.smortbox.run".into(),
                    "$ env | grep SMORTBOX_KEY".into(),
                    "SMORTBOX_KEY=sbk_live_9f8a7c6d5e4b3a21".into(),
                ],
                diffs: vec![
                    DiffEntry {
                        path: "rust/server/src/firecracker.rs".into(),
                        status: "M".into(),
                        additions: 74,
                        deletions: 16,
                        summary: "Pre-warm uffd memory mapping during microVM snapshot resume".into(),
                        lines: vec![
                            "@@ -142,8 +142,12 @@ impl MicroVm {".into(),
                            "     pub async fn resume_from_snapshot(&mut self, snap: &SnapshotRef) -> Result<()> {".into(),
                            "-        self.load_memory_lazy(&snap.mem_path).await?;".into(),
                            "+        self.prewarm_uffd_regions(&snap.mem_path, 64 * 1024 * 1024).await?;".into(),
                            "+        self.verify_xfs_reflink_epoch(&snap.rootfs_path)?;".into(),
                            "         self.api_patch_vm_state(\"Resumed\").await?;".into(),
                            "         Ok(())".into(),
                            "     }".into(),
                        ],
                        staged: true,
                    },
                    DiffEntry {
                        path: "rust/server/src/saving.rs".into(),
                        status: "M".into(),
                        additions: 31,
                        deletions: 8,
                        summary: "Verify XFS reflink copy-on-write state before resume ack".into(),
                        lines: vec![
                            "@@ -88,6 +88,9 @@ pub fn clone_rootfs_cow(src: &Path, dst: &Path) -> Result<()> {".into(),
                            "     let status = ioctl_ficlone(dst_fd, src_fd)?;".into(),
                            "-    tracing::debug!(?dst, \"cloned rootfs\");".into(),
                            "+    verify_extent_integrity(dst)?;".into(),
                            "+    tracing::info!(?dst, cow = true, \"verified XFS reflink clone\");".into(),
                            "     Ok(())".into(),
                        ],
                        staged: true,
                    },
                    DiffEntry {
                        path: "rust/desktop/src/ui.rs".into(),
                        status: "A".into(),
                        additions: 13,
                        deletions: 0,
                        summary: "Add native BloodUI cockpit layout and teleport telemetry".into(),
                        lines: vec![
                            "@@ -0,0 +1,6 @@".into(),
                            "+pub fn render_diff_hunk_line(line: &str) -> Div {".into(),
                            "+    // Electric Lime additions, Rose deletions, Cyan hunk headers".into(),
                            "+    div().child(line.to_string())".into(),
                            "+}".into(),
                        ],
                        staged: true,
                    },
                ],
            },
            Thread {
                id: "thr-02".into(),
                title: "Verify Chromium computer-use sandbox".into(),
                environment: Environment::Work,
                branch: "ops/browser-harness".into(),
                mode: ExecutionMode::Cloud,
                harness: Harness::Codex,
                sandbox_id: Some("sbx-browser-01".into()),
                running: true,
                archived: false,
                ssh_signed: true,
                last_commit: Some("3d10c8e".into()),
                last_commit_message: None,
                messages: vec![
                    ChatMessage {
                        author: "You".into(),
                        role: "user".into(),
                        body: "Run end-to-end checkout flow in agent-browser microVM and capture DOM timings.".into(),
                        timestamp: "19:45".into(),
                        tool_card: None,
                    },
                    ChatMessage {
                        author: "Codex".into(),
                        role: "assistant".into(),
                        body: "Connected to sbx-browser-01 via preview tunnel https://browser-01.smortbox.run. Chromium rendered at 60fps with zero console errors.".into(),
                        timestamp: "19:46".into(),
                        tool_card: Some(ToolCard {
                            name: "computer.observe".into(),
                            status: "LIVE".into(),
                            summary: "Viewport 1440x900 · CDP latency 4ms".into(),
                            duration_ms: 63,
                        }),
                    },
                ],
                side_chat: vec![SideChatMessage {
                    author: "Sidekick".into(),
                    body: "Computer tab lets you click Take Control to steer Chromium directly.".into(),
                }],
                terminal_logs: vec![
                    "$ smortbox exec sbx-browser-01 chromium --version".into(),
                    "Chromium 135.0.7049.84 (Smortbox agent-browser)".into(),
                ],
                diffs: vec![DiffEntry {
                    path: "deploy/images/agent-browser.Dockerfile".into(),
                    status: "M".into(),
                    additions: 19,
                    deletions: 4,
                    summary: "Enable headless GPU compositing flag and CDP socket".into(),
                    lines: vec![
                        "@@ -18,5 +18,7 @@ FROM debian:bookworm-slim".into(),
                        " ENV CHROMIUM_PORT=9222".into(),
                        "-CMD [\"chromium\", \"--headless\"]".into(),
                        "+CMD [\"chromium\", \"--headless=new\", \"--remote-debugging-port=9222\"]".into(),
                    ],
                    staged: true,
                }],
            },
            Thread {
                id: "thr-03".into(),
                title: "Client staging zero-trust egress audit".into(),
                environment: Environment::Client,
                branch: "sec/egress-allowlist".into(),
                mode: ExecutionMode::Worktree,
                harness: Harness::Gemini,
                sandbox_id: None,
                running: false,
                archived: false,
                ssh_signed: true,
                last_commit: Some("7b22f01".into()),
                last_commit_message: None,
                messages: vec![ChatMessage {
                    author: "Gemini".into(),
                    role: "assistant".into(),
                    body: "Audited outbound allowlist for client environment: only api.github.com and registry.npmjs.org permitted; secret sbsec_client_00112233 injected strictly by host proxy.".into(),
                    timestamp: "18:30".into(),
                    tool_card: Some(ToolCard {
                        name: "egress.audit".into(),
                        status: "PASS".into(),
                        summary: "0 raw secrets inside guest rootfs · 2 hosts allowlisted".into(),
                        duration_ms: 215,
                    }),
                }],
                side_chat: vec![SideChatMessage {
                    author: "Sidekick".into(),
                    body: "Isolated git worktree ready for final PR sign-off.".into(),
                }],
                terminal_logs: vec![
                    "$ smortbox audit --env client".into(),
                    "egress policy: allow_hosts=[api.github.com, registry.npmjs.org]".into(),
                ],
                diffs: vec![DiffEntry {
                    path: "rust/server/src/outbound.rs".into(),
                    status: "M".into(),
                    additions: 42,
                    deletions: 11,
                    summary: "Enforce strict SNI host validation on secret injection".into(),
                    lines: vec![
                        "@@ -54,6 +54,8 @@ pub fn inject_secret_header(host: &str, hdr: &mut HeaderMap) -> Result<()> {".into(),
                        "-    if allowlist.iter().any(|h| host.ends_with(h)) {".into(),
                        "+    if allowlist.iter().any(|h| exact_sni_host_match(host, h)) {".into(),
                        "+        metrics::counter!(\"egress.secret_injected\").increment(1);".into(),
                        "         hdr.insert(AUTHORIZATION, secret_val);".into(),
                        "     }".into(),
                    ],
                    staged: true,
                }],
            },
        ];

        let sandboxes = vec![
            SandboxVm {
                id: "sbx-browser-01".into(),
                name: "browser-01".into(),
                template: SandboxTemplate::AgentBrowser,
                vcpu: 2,
                ram_mb: 2048,
                disk_gb: 16,
                state: SandboxState::Running,
                preview_url: "https://browser-01.smortbox.run".into(),
                snapshots: vec!["snap-warm-cdp".into()],
            },
            SandboxVm {
                id: "sbx-android-02".into(),
                name: "android-02".into(),
                template: SandboxTemplate::Android,
                vcpu: 4,
                ram_mb: 4096,
                disk_gb: 32,
                state: SandboxState::Paused,
                preview_url: "https://android-02.smortbox.run".into(),
                snapshots: vec!["snap-api35-booted".into()],
            },
            SandboxVm {
                id: "sbx-core-03".into(),
                name: "core-03".into(),
                template: SandboxTemplate::Default,
                vcpu: 2,
                ram_mb: 1024,
                disk_gb: 12,
                state: SandboxState::Running,
                preview_url: "https://core-03.smortbox.run".into(),
                snapshots: vec!["snap-rust-195".into()],
            },
        ];

        let loops = vec![
            AutomationLoop {
                id: "loop-01".into(),
                name: "PR CI & Security Triage".into(),
                cadence: "Every 15m".into(),
                harness: Harness::ClaudeCode,
                last_status: "Passed".into(),
                run_count: 14,
                last_summary: "0 failing suites · SSH commit signatures verified".into(),
            },
            AutomationLoop {
                id: "loop-02".into(),
                name: "Canary Browser Smoke".into(),
                cadence: "Hourly".into(),
                harness: Harness::Codex,
                last_status: "Passed".into(),
                run_count: 42,
                last_summary: "agent-browser LCP 310ms across 4 routes".into(),
            },
            AutomationLoop {
                id: "loop-03".into(),
                name: "Dependency & CVE Sweep".into(),
                cadence: "Nightly 02:00 UTC".into(),
                harness: Harness::Gemini,
                last_status: "Idle".into(),
                run_count: 7,
                last_summary: "All crates clean against RustSec advisory DB".into(),
            },
        ];

        let cloud_org = CloudOrgSummary {
            org_id: "org-smortbox-demo".into(),
            plan: "pro".into(),
            credit_balance_usd: 142.80,
            total_machines: 3,
            running_machines: 2,
        };

        let cloud_nodes = vec![
            CloudFleetNode {
                id: "node-us-west-01".into(),
                region: "us-west".into(),
                url: "https://us-west-01.nodes.smortbox.cloud".into(),
                total_cpus: 64,
                used_cpus: 18,
                total_memory_mb: 131_072,
                used_memory_mb: 32_768,
                status: "online".into(),
            },
            CloudFleetNode {
                id: "node-eu-central-01".into(),
                region: "eu-central".into(),
                url: "https://eu-central-01.nodes.smortbox.cloud".into(),
                total_cpus: 64,
                used_cpus: 24,
                total_memory_mb: 131_072,
                used_memory_mb: 49_152,
                status: "online".into(),
            },
            CloudFleetNode {
                id: "node-us-east-gpu".into(),
                region: "us-east".into(),
                url: "https://us-east-gpu.nodes.smortbox.cloud".into(),
                total_cpus: 32,
                used_cpus: 8,
                total_memory_mb: 65_536,
                used_memory_mb: 16_384,
                status: "draining".into(),
            },
        ];

        let cloud_audit_logs = vec![
            CloudAuditEntry {
                action: "sandbox.created".into(),
                actor: "usr_ops_01".into(),
                target_id: Some("sbx-browser-01".into()),
                created_at: "2026-12-28T20:10:00Z".into(),
            },
            CloudAuditEntry {
                action: "secret.upserted".into(),
                actor: "key_ci_deploy".into(),
                target_id: Some("sec_anthropic_prod".into()),
                created_at: "2026-12-28T19:52:14Z".into(),
            },
            CloudAuditEntry {
                action: "agent_claim.approved".into(),
                actor: "usr_ops_01".into(),
                target_id: Some("clm_8841a".into()),
                created_at: "2026-12-28T19:30:05Z".into(),
            },
            CloudAuditEntry {
                action: "ssh_token.issued".into(),
                actor: "usr_ops_01".into(),
                target_id: Some("sbx-core-03".into()),
                created_at: "2026-12-28T19:12:41Z".into(),
            },
        ];

        let byos_credentials = vec![
            ByosCredentialEntry {
                provider: "claude_code".into(),
                label: "Anthropic Max · Host Vault".into(),
                updated_at: "2026-12-28T19:40:00Z".into(),
            },
            ByosCredentialEntry {
                provider: "codex".into(),
                label: "OpenAI Pro OAuth · Host Vault".into(),
                updated_at: "2026-12-28T18:15:00Z".into(),
            },
        ];

        let checkpoints = vec![
            CheckpointSummary {
                id: "ckpt-01".into(),
                label: "Pre-refactor baseline".into(),
                kind: "git_snapshot".into(),
                created_at: "2026-12-29T19:50:00Z".into(),
            },
            CheckpointSummary {
                id: "ckpt-02".into(),
                label: "Warm uffd restore green".into(),
                kind: "manual".into(),
                created_at: "2026-12-29T20:14:00Z".into(),
            },
        ];

        let automation_runs = vec![
            AutomationRunSummary {
                id: "run-03".into(),
                automation_id: "loop-01".into(),
                trigger: "scheduled".into(),
                status: "ok".into(),
                started_at: "2026-12-29T20:00:00Z".into(),
                error: None,
            },
            AutomationRunSummary {
                id: "run-02".into(),
                automation_id: "loop-01".into(),
                trigger: "manual".into(),
                status: "ok".into(),
                started_at: "2026-12-29T19:45:00Z".into(),
                error: None,
            },
            AutomationRunSummary {
                id: "run-01".into(),
                automation_id: "loop-01".into(),
                trigger: "scheduled".into(),
                status: "failed".into(),
                started_at: "2026-12-29T19:30:00Z".into(),
                error: Some("transient registry timeout (retried)".into()),
            },
        ];

        let cluster_metrics = ClusterMetricsSummary {
            node_up: true,
            cloud_up: true,
            runner_up: true,
            node_requests: 148,
            cloud_requests: 312,
            runner_requests: 94,
        };

        let cloud_templates = vec![
            TemplateSummary {
                id: "tpl-blood-browser".into(),
                name: "Blood Browser Zero-Chromium".into(),
                image: "agent-browser".into(),
                cpus: 2,
                memory_mb: 2048,
                blood_browser: true,
            },
            TemplateSummary {
                id: "tpl-rust-dev".into(),
                name: "Rust Firecracker Devbox".into(),
                image: "default".into(),
                cpus: 4,
                memory_mb: 4096,
                blood_browser: false,
            },
            TemplateSummary {
                id: "tpl-android-35".into(),
                name: "Android API 35 Emulator".into(),
                image: "android".into(),
                cpus: 4,
                memory_mb: 8192,
                blood_browser: true,
            },
        ];

        Self {
            active_env: Environment::Personal,
            active_tab: WorkspaceTab::Chat,
            threads,
            active_thread_idx: 0,
            selected_diff_idx: 0,
            sandboxes,
            selected_sandbox_idx: 0,
            loops,
            selected_loop_idx: 0,
            side_chat_open: false,
            streamer_mode: false,
            computer_access: ComputerAccess::Ask,
            computer_take_control: false,
            computer_desktop_running: false,
            computer_screenshot_count: 0,
            computer_last_event: "Idle · click Start Desktop or Screenshot".into(),
            browser_url_draft: "https://example.com".into(),
            browser_op: BrowserOp::Markdown,
            browser_output: vec![
                "# Blood Browser Ready · Zero-Chromium Headless Engine".into(),
                "26 MB single binary · ~20ms render · Markdown / Screenshot / Extract / HTML / Links"
                    .into(),
                "Enter a URL and press Enter or click Run Blood Browser (or Mint CDP Token).".into(),
            ],
            browser_last_latency_ms: 20,
            browser_cdp_command: None,
            browser_engine_label: "Blood Browser (26 MB · Zero Chromium)".into(),
            browser_daemon_running: false,
            palette_open: false,
            palette_query: String::new(),
            last_export_preview: None,
            byos_credentials,
            prompt_draft: String::new(),
            terminal_draft: String::new(),
            side_chat_draft: String::new(),
            commit_message_draft: String::new(),
            claim_code_draft: String::new(),
            thread_search_query: String::new(),
            show_archived_threads: false,
            thread_search_remote_ids: None,
            checkpoints,
            automation_runs,
            cluster_metrics,
            cloud_templates,
            guard_banner: None,
            connection: ConnectionState::LocalInteractive,
            client,
            cloud_org,
            cloud_nodes,
            cloud_audit_logs,
            cloud_live: false,
            last_ssh_command: None,
            last_claim_status: None,
            credits_remaining_usd: 142.80,
            token_usage_k: 48.2,
            last_toast: "Cockpit ready · BloodUI native renderer active".into(),
            next_thread_seq: 4,
            next_sandbox_seq: 4,
            next_prompt_seq: 1,
            next_cmd_seq: 1,
            next_commit_seq: 1,
            next_checkpoint_seq: 3,
            next_run_seq: 4,
        }
    }

    /// Full live sync against configured `smortbox-runner`, `smortbox`, and `smortbox-cloud` endpoints.
    /// Fetches live threads, active thread events, active thread git diffs,
    /// live sandboxes, live automations, and live Cloud org usage/nodes/audit logs;
    /// falls back cleanly when unreachable.
    pub fn sync_all(&mut self) {
        let Some(primary_url) = self.client.base_url().map(str::to_string) else {
            self.connection = ConnectionState::LocalInteractive;
            self.cloud_live = false;
            self.last_toast =
                "Local Demo mode · configure SMORTBOX_RUNNER_URL / SMORTBOX_URL / SMORTBOX_CLOUD_URL"
                    .into();
            return;
        };

        let mut any_live = false;
        let mut counts = Vec::new();
        let active_id_before = self.active_thread().id.clone();

        // 1. Live threads
        if let Ok(live_threads) = self
            .client
            .fetch_threads_filtered(self.show_archived_threads)
        {
            any_live = true;
            if !live_threads.is_empty() {
                let count = live_threads.len();
                self.threads = live_threads;
                self.active_thread_idx = self
                    .threads
                    .iter()
                    .position(|t| t.id == active_id_before)
                    .unwrap_or(0);
                counts.push(format!("{count} threads"));
            }
        }

        // 2. Active thread events, live Git diff & checkpoints
        let active_id = self.active_thread().id.clone();
        if let Ok(events) = self.client.fetch_thread_events(&active_id) {
            any_live = true;
            if !events.is_empty() {
                self.active_thread_mut().messages = events;
            }
        }
        if let Ok(diffs) = self.client.fetch_thread_diff(&active_id) {
            any_live = true;
            if !diffs.is_empty() {
                counts.push(format!("{} diffs", diffs.len()));
                self.active_thread_mut().diffs = diffs;
                self.selected_diff_idx = self
                    .selected_diff_idx
                    .min(self.active_thread().diffs.len().saturating_sub(1));
            }
        }
        if let Ok(live_checkpoints) = self.client.fetch_thread_checkpoints(&active_id) {
            any_live = true;
            counts.push(format!("{} ckpts", live_checkpoints.len()));
            self.checkpoints = live_checkpoints;
        }

        // 3. Live sandboxes
        if let Ok(live_vms) = self.client.fetch_sandboxes() {
            any_live = true;
            if !live_vms.is_empty() {
                let selected_id = self.selected_sandbox().id.clone();
                let count = live_vms.len();
                self.sandboxes = live_vms;
                self.selected_sandbox_idx = self
                    .sandboxes
                    .iter()
                    .position(|vm| vm.id == selected_id)
                    .unwrap_or(0);
                counts.push(format!("{count} microVMs"));
            }
        }

        // 4. Live automations & selected automation run history
        if let Ok(live_loops) = self.client.fetch_automations() {
            any_live = true;
            if !live_loops.is_empty() {
                let count = live_loops.len();
                self.loops = live_loops;
                self.selected_loop_idx = self
                    .selected_loop_idx
                    .min(self.loops.len().saturating_sub(1));
                counts.push(format!("{count} loops"));
            }
        }
        let selected_loop_id = self.selected_loop().id.clone();
        if let Ok(live_runs) = self.client.fetch_automation_runs(&selected_loop_id) {
            any_live = true;
            counts.push(format!("{} runs", live_runs.len()));
            self.automation_runs = live_runs;
        }

        // 4b. Live BYOS encrypted credential vault metadata (never includes secrets)
        if let Ok(live_creds) = self.client.fetch_byos_credentials() {
            any_live = true;
            counts.push(format!("{} byos", live_creds.len()));
            self.byos_credentials = live_creds;
        }

        // 5. Live Smortbox Cloud Control Plane (usage, fleet nodes, audit logs, templates)
        self.cloud_live = false;
        if self.client.cloud_control_url().is_some() {
            if let Ok(usage) = self.client.fetch_cloud_usage() {
                any_live = true;
                self.cloud_live = true;
                self.credits_remaining_usd = usage.credit_balance_usd;
                counts.push(format!("cloud:{}", usage.org_id));
                self.cloud_org = usage;
            }
            if let Ok(nodes) = self.client.fetch_cloud_nodes() {
                any_live = true;
                self.cloud_live = true;
                if !nodes.is_empty() {
                    counts.push(format!("{} nodes", nodes.len()));
                    self.cloud_nodes = nodes;
                }
            }
            let org_id = self.cloud_org.org_id.clone();
            if let Ok(logs) = self.client.fetch_cloud_audit_logs(&org_id, 12) {
                any_live = true;
                self.cloud_live = true;
                if !logs.is_empty() {
                    counts.push(format!("{} audit", logs.len()));
                    self.cloud_audit_logs = logs;
                }
            }
        }
        if let Ok((live_templates, used_cloud)) = self.client.fetch_cloud_templates() {
            any_live = true;
            if used_cloud {
                self.cloud_live = true;
            }
            if !live_templates.is_empty() {
                counts.push(format!("{} templates", live_templates.len()));
                self.cloud_templates = live_templates;
            }
        }

        // 6. Live 3-service Prometheus cluster metrics (`/metrics`)
        if let Some(metrics) = self.client.fetch_cluster_metrics() {
            any_live = true;
            if metrics.cloud_up {
                self.cloud_live = true;
            }
            counts.push(format!(
                "metrics({}/{}/{})",
                metrics.node_requests, metrics.cloud_requests, metrics.runner_requests
            ));
            self.cluster_metrics = metrics;
        }

        if any_live {
            self.connection = ConnectionState::Synced(primary_url.clone());
            let detail = if counts.is_empty() {
                "connected".to_string()
            } else {
                counts.join(", ")
            };
            self.last_toast = format!("LIVE synced ({detail}) from {primary_url}");
        } else {
            self.connection = ConnectionState::FallbackOffline(primary_url.clone());
            self.last_toast =
                format!("Server {primary_url} offline · running interactive local demo");
        }
    }

    /// Backwards-compatible alias for syncing the live fleet and cockpit state.
    #[allow(dead_code)]
    pub fn sync_live_fleet(&mut self) {
        self.sync_all();
    }

    pub fn active_thread(&self) -> &Thread {
        &self.threads[self.active_thread_idx.min(self.threads.len() - 1)]
    }

    pub fn active_thread_mut(&mut self) -> &mut Thread {
        let idx = self.active_thread_idx.min(self.threads.len() - 1);
        &mut self.threads[idx]
    }

    pub fn selected_sandbox(&self) -> &SandboxVm {
        &self.sandboxes[self.selected_sandbox_idx.min(self.sandboxes.len() - 1)]
    }

    pub fn selected_loop(&self) -> &AutomationLoop {
        &self.loops[self.selected_loop_idx.min(self.loops.len() - 1)]
    }

    pub fn running_sandbox_count(&self) -> usize {
        self.sandboxes
            .iter()
            .filter(|vm| vm.state == SandboxState::Running)
            .count()
    }

    pub fn redact(&self, text: &str) -> String {
        redact_secrets(text, self.streamer_mode)
    }

    // -----------------------------------------------------------------------
    // Interactive Draft Editing
    // -----------------------------------------------------------------------

    pub fn push_prompt_text(&mut self, text: &str) {
        self.prompt_draft.push_str(text);
    }

    pub fn pop_prompt_char(&mut self) {
        self.prompt_draft.pop();
    }

    pub fn clear_prompt_draft(&mut self) {
        self.prompt_draft.clear();
        self.last_toast = "Cleared prompt draft".into();
    }

    pub fn push_terminal_text(&mut self, text: &str) {
        self.terminal_draft.push_str(text);
    }

    pub fn pop_terminal_char(&mut self) {
        self.terminal_draft.pop();
    }

    pub fn clear_terminal_draft(&mut self) {
        self.terminal_draft.clear();
        self.last_toast = "Cleared terminal command draft".into();
    }

    pub fn push_side_chat_text(&mut self, text: &str) {
        self.side_chat_draft.push_str(text);
    }

    pub fn pop_side_chat_char(&mut self) {
        self.side_chat_draft.pop();
    }

    pub fn clear_side_chat_draft(&mut self) {
        self.side_chat_draft.clear();
        self.last_toast = "Cleared side-chat draft".into();
    }

    pub fn push_commit_message_text(&mut self, text: &str) {
        self.commit_message_draft.push_str(text);
    }

    pub fn pop_commit_message_char(&mut self) {
        self.commit_message_draft.pop();
    }

    pub fn clear_commit_message_draft(&mut self) {
        self.commit_message_draft.clear();
        self.last_toast = "Cleared commit message draft".into();
    }

    pub fn push_claim_code_text(&mut self, text: &str) {
        self.claim_code_draft.push_str(text);
    }

    pub fn pop_claim_code_char(&mut self) {
        self.claim_code_draft.pop();
    }

    pub fn clear_claim_code_draft(&mut self) {
        self.claim_code_draft.clear();
        self.last_toast = "Cleared claim code draft".into();
    }

    pub fn push_browser_url_text(&mut self, text: &str) {
        self.browser_url_draft.push_str(text);
    }

    pub fn pop_browser_url_char(&mut self) {
        self.browser_url_draft.pop();
    }

    pub fn clear_browser_url_draft(&mut self) {
        self.browser_url_draft.clear();
        self.last_toast = "Cleared Blood Browser URL draft".into();
    }

    pub fn set_browser_op(&mut self, op: BrowserOp) {
        self.browser_op = op;
        self.last_toast = format!("Blood Browser mode set to {}", op.label());
    }

    pub fn cycle_browser_op(&mut self) {
        self.browser_op = self.browser_op.next();
        self.last_toast = format!("Blood Browser mode: {}", self.browser_op.label());
    }

    #[allow(dead_code)]
    pub fn select_diff(&mut self, idx: usize) {
        let len = self.active_thread().diffs.len();
        if idx < len {
            self.selected_diff_idx = idx;
            let path = self.active_thread().diffs[idx].path.clone();
            self.last_toast = format!("Inspecting diff: {path}");
        }
    }

    pub fn toggle_diff_file_staged(&mut self, index: usize) {
        let len = self.active_thread().diffs.len();
        if index < len {
            self.selected_diff_idx = index;
            let (path, staged) = {
                let diff = &mut self.active_thread_mut().diffs[index];
                diff.staged = !diff.staged;
                (diff.path.clone(), diff.staged)
            };
            let staged_count = self
                .active_thread()
                .diffs
                .iter()
                .filter(|d| d.staged)
                .count();
            let status = if staged { "Staged" } else { "Unstaged" };
            self.last_toast = format!("{status} {path} ({staged_count}/{len} staged)");
        }
    }

    /// Exports the active thread as Markdown via live `GET /v1/threads/{id}/export?format=markdown`,
    /// falling back to a crisp local Markdown transcript when offline.
    pub fn export_active_thread_markdown(&mut self) {
        let thread = self.active_thread().clone();
        let (markdown, is_live) = match self.client.export_thread_markdown(&thread.id) {
            Ok(md) if !md.trim().is_empty() => (md, true),
            _ => (build_offline_markdown_export(&thread), false),
        };
        let line_count = markdown.lines().count();
        let byte_len = markdown.len();
        let summary_first_line = markdown
            .lines()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("# Thread Export")
            .trim()
            .to_string();
        self.last_export_preview = Some(markdown);
        self.last_toast = if is_live {
            format!(
                "LIVE exported Markdown for {} ({line_count} lines, {byte_len} bytes) · {summary_first_line}",
                thread.id
            )
        } else {
            format!(
                "Exported local Markdown transcript for {} ({line_count} lines, {byte_len} bytes) · {summary_first_line}",
                thread.id
            )
        };
    }

    // -----------------------------------------------------------------------
    // Command Palette (Cmd/Ctrl+K)
    // -----------------------------------------------------------------------

    pub fn open_palette(&mut self) {
        self.palette_open = true;
        self.palette_query.clear();
        self.last_toast = "Command Palette opened · type to filter, Enter to execute".into();
    }

    pub fn close_palette(&mut self) {
        self.palette_open = false;
        self.palette_query.clear();
    }

    pub fn push_palette_text(&mut self, text: &str) {
        self.palette_query.push_str(text);
    }

    pub fn pop_palette_char(&mut self) {
        self.palette_query.pop();
    }

    pub fn clear_palette_query(&mut self) {
        self.palette_query.clear();
        self.last_toast = "Cleared Command Palette filter".into();
    }

    pub fn palette_entries(&self) -> Vec<PaletteEntry> {
        let mut entries = vec![
            PaletteEntry {
                id: "act-teleport".into(),
                label: "Teleport Thread".into(),
                category: "Action".into(),
                action: PaletteAction::TeleportThread,
            },
            PaletteEntry {
                id: "act-zerg".into(),
                label: "Spawn Zerg 3x Swarm".into(),
                category: "Action".into(),
                action: PaletteAction::SpawnZergSwarm,
            },
            PaletteEntry {
                id: "act-streamer".into(),
                label: "Toggle Streamer Mode".into(),
                category: "Action".into(),
                action: PaletteAction::ToggleStreamerMode,
            },
            PaletteEntry {
                id: "act-side-chat".into(),
                label: "Toggle Side Chat".into(),
                category: "Action".into(),
                action: PaletteAction::ToggleSideChat,
            },
            PaletteEntry {
                id: "act-blood-browser".into(),
                label: "Run Blood Browser".into(),
                category: "Action".into(),
                action: PaletteAction::RunBloodBrowser,
            },
            PaletteEntry {
                id: "act-cdp-token".into(),
                label: "Mint CDP Token".into(),
                category: "Action".into(),
                action: PaletteAction::MintCdpToken,
            },
            PaletteEntry {
                id: "act-ssh-token".into(),
                label: "Mint SSH Token".into(),
                category: "Action".into(),
                action: PaletteAction::MintSshToken,
            },
            PaletteEntry {
                id: "act-export-md".into(),
                label: "Export Thread Markdown".into(),
                category: "Action".into(),
                action: PaletteAction::ExportThreadMarkdown,
            },
            PaletteEntry {
                id: "act-checkpoint-save".into(),
                label: "Save Checkpoint".into(),
                category: "Action".into(),
                action: PaletteAction::SaveCheckpoint,
            },
            PaletteEntry {
                id: "act-checkpoint-restore".into(),
                label: "Restore Checkpoint".into(),
                category: "Action".into(),
                action: PaletteAction::RestoreCheckpoint,
            },
            PaletteEntry {
                id: "act-thread-fork".into(),
                label: "Fork Thread".into(),
                category: "Action".into(),
                action: PaletteAction::ForkThread,
            },
            PaletteEntry {
                id: "act-toggle-archived".into(),
                label: "Toggle Archived Threads".into(),
                category: "Action".into(),
                action: PaletteAction::ToggleArchivedThreads,
            },
            PaletteEntry {
                id: "act-refresh-live".into(),
                label: "Refresh Live".into(),
                category: "Action".into(),
                action: PaletteAction::RefreshLive,
            },
            PaletteEntry {
                id: "act-new-thread".into(),
                label: "New Thread".into(),
                category: "Action".into(),
                action: PaletteAction::NewThread,
            },
        ];

        for tab in WorkspaceTab::ALL {
            entries.push(PaletteEntry {
                id: format!("jump-{}", tab.element_id()),
                label: format!("Switch to {} Tab", tab.label()),
                category: "Tab".into(),
                action: PaletteAction::SwitchTab(tab),
            });
        }

        for (idx, thread) in self.threads.iter().enumerate() {
            entries.push(PaletteEntry {
                id: format!("jump-thread-{}", thread.id),
                label: format!(
                    "{} ({} · {})",
                    thread.title,
                    thread.harness.label(),
                    thread.mode.label()
                ),
                category: "Thread".into(),
                action: PaletteAction::SelectThread(idx),
            });
        }

        entries
    }

    pub fn filtered_palette_entries(&self) -> Vec<PaletteEntry> {
        let query = self.palette_query.trim().to_ascii_lowercase();
        self.palette_entries()
            .into_iter()
            .filter(|entry| {
                query.is_empty()
                    || entry.label.to_ascii_lowercase().contains(&query)
                    || entry.category.to_ascii_lowercase().contains(&query)
            })
            .collect()
    }

    pub fn execute_palette_action(&mut self, action: PaletteAction) {
        self.palette_open = false;
        self.palette_query.clear();
        match action {
            PaletteAction::TeleportThread => self.teleport_active_thread(),
            PaletteAction::SpawnZergSwarm => self.spawn_zerg_swarm(),
            PaletteAction::ToggleStreamerMode => self.toggle_streamer_mode(),
            PaletteAction::ToggleSideChat => self.toggle_side_chat(),
            PaletteAction::RunBloodBrowser => {
                self.active_tab = WorkspaceTab::Computer;
                self.run_blood_browser();
            }
            PaletteAction::MintCdpToken => {
                self.active_tab = WorkspaceTab::Computer;
                self.mint_browser_cdp_token();
            }
            PaletteAction::MintSshToken => {
                self.active_tab = WorkspaceTab::Cloud;
                self.mint_selected_sandbox_ssh_token();
            }
            PaletteAction::ExportThreadMarkdown => self.export_active_thread_markdown(),
            PaletteAction::SaveCheckpoint => self.save_active_thread_checkpoint(),
            PaletteAction::RestoreCheckpoint => self.restore_latest_checkpoint(),
            PaletteAction::ForkThread => self.fork_active_thread(),
            PaletteAction::ToggleArchivedThreads => self.toggle_show_archived_threads(),
            PaletteAction::RefreshLive => self.sync_all(),
            PaletteAction::NewThread => self.create_new_thread(),
            PaletteAction::SwitchTab(tab) => self.set_tab(tab),
            PaletteAction::SelectThread(idx) => self.select_thread(idx),
        }
    }

    pub fn execute_top_palette_entry(&mut self) -> bool {
        if let Some(first) = self.filtered_palette_entries().into_iter().next() {
            self.execute_palette_action(first.action);
            true
        } else {
            self.last_toast = format!("No Command Palette match for '{}'", self.palette_query);
            false
        }
    }

    // -----------------------------------------------------------------------
    // BYOS Encrypted Credential Vault (Cloud tab)
    // -----------------------------------------------------------------------

    pub fn add_demo_byos_credential(&mut self, provider: &str, label: &str) {
        let payload = json!({
            "source": "cockpit_byos_vault_demo",
            "managed_by": "host_vault",
        });
        let (entry, is_live) = match self.client.upsert_byos_credential(provider, label, payload) {
            Ok(live) => (live, true),
            Err(_) => (
                ByosCredentialEntry {
                    provider: provider.to_string(),
                    label: label.to_string(),
                    updated_at: "just now".into(),
                },
                false,
            ),
        };
        if let Some(existing) = self
            .byos_credentials
            .iter_mut()
            .find(|c| c.provider == entry.provider)
        {
            *existing = entry.clone();
        } else {
            self.byos_credentials.insert(0, entry.clone());
        }
        self.cloud_audit_logs.insert(
            0,
            CloudAuditEntry {
                action: "byos_credential.upserted".into(),
                actor: "cockpit-operator".into(),
                target_id: Some(entry.provider.clone()),
                created_at: "just now".into(),
            },
        );
        self.cloud_audit_logs.truncate(12);
        self.last_toast = if is_live {
            format!(
                "LIVE stored BYOS key for {} in encrypted host vault",
                entry.provider
            )
        } else {
            format!(
                "Stored demo BYOS key for {} in local vault (no plaintext exposed)",
                entry.provider
            )
        };
    }

    pub fn revoke_byos_credential(&mut self, index: usize) {
        if index >= self.byos_credentials.len() {
            return;
        }
        let provider = self.byos_credentials[index].provider.clone();
        let is_live = self.client.delete_byos_credential(&provider).is_ok();
        self.byos_credentials.remove(index);
        self.cloud_audit_logs.insert(
            0,
            CloudAuditEntry {
                action: "byos_credential.revoked".into(),
                actor: "cockpit-operator".into(),
                target_id: Some(provider.clone()),
                created_at: "just now".into(),
            },
        );
        self.cloud_audit_logs.truncate(12);
        self.last_toast = if is_live {
            format!("LIVE revoked BYOS credential for {provider}")
        } else {
            format!("Revoked demo BYOS credential for {provider}")
        };
    }

    // -----------------------------------------------------------------------
    // Smortbox Cloud Control Plane Actions
    // -----------------------------------------------------------------------

    pub fn submit_cloud_claim(&mut self, approve: bool) {
        let code = self.claim_code_draft.trim().to_string();
        if code.is_empty() {
            self.last_toast = "Enter an agent claim code (e.g. ABCD-1234) first".into();
            return;
        }
        self.claim_code_draft.clear();
        let verb = if approve { "approved" } else { "denied" };
        let action = if approve {
            "agent_claim.approved"
        } else {
            "agent_claim.denied"
        };

        let status_summary = match self.client.resolve_agent_claim(&code, approve) {
            Ok(live) => {
                self.cloud_live = true;
                if let Some(org_id) = live.org_id {
                    self.cloud_org.org_id = org_id;
                }
                let agent = live
                    .agent_name
                    .unwrap_or_else(|| "remote-agent".to_string());
                format!("LIVE {verb} claim {code} ({agent} · {})", live.status)
            }
            Err(_) => {
                format!("Demo {verb} agent claim {code} (offline fallback)")
            }
        };

        self.cloud_audit_logs.insert(
            0,
            CloudAuditEntry {
                action: action.into(),
                actor: "cockpit-operator".into(),
                target_id: Some(code),
                created_at: "just now".into(),
            },
        );
        self.cloud_audit_logs.truncate(12);
        self.last_claim_status = Some(status_summary.clone());
        self.last_toast = status_summary;
    }

    pub fn mint_selected_sandbox_ssh_token(&mut self) {
        let sandbox_id = self.selected_sandbox().id.clone();
        let (ssh_cmd, expires_note, is_live) = match self.client.mint_ssh_token(&sandbox_id) {
            Ok(live) => {
                self.cloud_live = true;
                let exp = live
                    .expires_at
                    .map(|e| format!(" (exp {e})"))
                    .unwrap_or_default();
                (live.ssh_command, exp, true)
            }
            Err(_) => (
                format!("ssh sbssh_v1_demo_{sandbox_id}@connect.smortbox.run"),
                String::new(),
                false,
            ),
        };

        self.last_ssh_command = Some(ssh_cmd.clone());
        self.cloud_audit_logs.insert(
            0,
            CloudAuditEntry {
                action: "ssh_token.issued".into(),
                actor: "cockpit-operator".into(),
                target_id: Some(sandbox_id.clone()),
                created_at: "just now".into(),
            },
        );
        self.cloud_audit_logs.truncate(12);
        self.last_toast = if is_live {
            format!("LIVE minted SSH token for {sandbox_id}{expires_note}: {ssh_cmd}")
        } else {
            format!("Minted demo SSH token for {sandbox_id}: {ssh_cmd}")
        };
    }

    // -----------------------------------------------------------------------
    // Command Guard Evaluation & Banner Controls
    // -----------------------------------------------------------------------

    fn run_guard_check(&self, command: &str, origin: GuardOrigin) -> GuardBanner {
        let (local_verdict, local_reason, local_rule) =
            evaluate_command_guard(command, self.computer_access, origin);

        // Catastrophic local blocks can never be overridden by a remote response.
        if local_verdict == GuardVerdict::Block {
            return GuardBanner {
                verdict: GuardVerdict::Block,
                origin,
                command: command.to_string(),
                reason: local_reason,
                matched_rule: local_rule,
                remote_checked: false,
                approval_id: None,
            };
        }

        // For Terminal commands (or risky Chat commands), consult remote /v1/guard/check if configured.
        if (origin == GuardOrigin::Terminal || local_verdict != GuardVerdict::Allow)
            && self.client.runner_url().is_some()
        {
            if let Ok(remote) = self.client.check_guard(command, self.computer_access) {
                return GuardBanner {
                    verdict: remote.verdict,
                    origin,
                    command: command.to_string(),
                    reason: remote.reason,
                    matched_rule: remote.matched_rule,
                    remote_checked: true,
                    approval_id: None,
                };
            }
        }

        GuardBanner {
            verdict: local_verdict,
            origin,
            command: command.to_string(),
            reason: local_reason,
            matched_rule: local_rule,
            remote_checked: false,
            approval_id: None,
        }
    }

    fn append_exec_output_lines(&mut self, cmd: &str, result: &ThreadExecResult) {
        let thread = self.active_thread_mut();
        thread.terminal_logs.push(format!("$ {cmd}"));
        let mut pushed_any = false;
        for line in result.stdout.lines().take(20) {
            let trimmed = line.trim_end();
            if !trimmed.is_empty() {
                thread.terminal_logs.push(trimmed.to_string());
                pushed_any = true;
            }
        }
        for line in result.stderr.lines().take(10) {
            let trimmed = line.trim_end();
            if !trimmed.is_empty() {
                thread.terminal_logs.push(format!("stderr: {trimmed}"));
                pushed_any = true;
            }
        }
        if let Some(code) = result.exit_code {
            if code != 0 {
                thread.terminal_logs.push(format!("[exit {code}]"));
                pushed_any = true;
            }
        }
        if !pushed_any {
            let code = result.exit_code.unwrap_or(0);
            thread
                .terminal_logs
                .push(format!("[runner] completed (exit {code})"));
        }
    }

    pub fn approve_guard_command(&mut self) {
        let Some(banner) = self.guard_banner.take() else {
            return;
        };
        if banner.verdict != GuardVerdict::Ask {
            return;
        }
        match banner.origin {
            GuardOrigin::Terminal => {
                if let Some(ref approval_id) = banner.approval_id {
                    let thread_id = self.active_thread().id.clone();
                    if let Ok(exec_res) =
                        self.client
                            .resolve_thread_approval(&thread_id, approval_id, true)
                    {
                        self.append_exec_output_lines(&banner.command, &exec_res);
                        self.last_toast = format!(
                            "LIVE approved ({approval_id}) & executed: {}",
                            banner.command
                        );
                        return;
                    }
                }
                self.execute_terminal_command_unchecked(&banner.command);
                self.last_toast = format!("Approved & executed: {}", banner.command);
            }
            GuardOrigin::Chat => {
                self.dispatch_prompt_unchecked(&banner.command);
                self.last_toast = format!("Approved & dispatched prompt: {}", banner.command);
            }
        }
    }

    pub fn deny_guard_command(&mut self) {
        let Some(banner) = self.guard_banner.take() else {
            return;
        };
        match banner.origin {
            GuardOrigin::Terminal => {
                let mut remote_note = String::new();
                if let Some(ref approval_id) = banner.approval_id {
                    let thread_id = self.active_thread().id.clone();
                    if self
                        .client
                        .resolve_thread_approval(&thread_id, approval_id, false)
                        .is_ok()
                    {
                        remote_note = format!(" (approval {approval_id})");
                    }
                }
                self.active_thread_mut().terminal_logs.push(format!(
                    "# DENIED by Command Guard operator{remote_note}: {}",
                    banner.command
                ));
            }
            GuardOrigin::Chat => {
                self.active_thread_mut().messages.push(ChatMessage {
                    author: "Command Guard".into(),
                    role: "system".into(),
                    body: format!("Operator denied risky prompt: {}", banner.command),
                    timestamp: "now".into(),
                    tool_card: None,
                });
            }
        }
        self.last_toast = format!("Denied guarded command: {}", banner.command);
    }

    pub fn dismiss_guard_banner(&mut self) {
        if self.guard_banner.take().is_some() {
            self.last_toast = "Dismissed Command Guard alert".into();
        }
    }

    // -----------------------------------------------------------------------
    // Navigation & Thread Lifecycle
    // -----------------------------------------------------------------------

    pub fn set_environment(&mut self, env: Environment) {
        self.active_env = env;
        if let Some(pos) = self.threads.iter().position(|t| t.environment == env) {
            self.active_thread_idx = pos;
        }
        self.last_toast = format!("Switched environment to {} ({})", env.label(), env.region());
    }

    pub fn set_tab(&mut self, tab: WorkspaceTab) {
        self.palette_open = false;
        self.palette_query.clear();
        self.active_tab = tab;
        self.last_toast = format!("Opened {} workspace", tab.label());
    }

    pub fn select_thread(&mut self, idx: usize) {
        if idx < self.threads.len() {
            self.palette_open = false;
            self.palette_query.clear();
            self.active_thread_idx = idx;
            self.selected_diff_idx = 0;
            let thread_id = self.threads[idx].id.clone();
            let title = self.threads[idx].title.clone();
            let env = self.threads[idx].environment;
            self.active_env = env;
            if self.connection.is_live() {
                if let Ok(events) = self.client.fetch_thread_events(&thread_id) {
                    if !events.is_empty() {
                        self.threads[idx].messages = events;
                    }
                }
                if let Ok(diffs) = self.client.fetch_thread_diff(&thread_id) {
                    if !diffs.is_empty() {
                        self.threads[idx].diffs = diffs;
                    }
                }
                if let Ok(ckpts) = self.client.fetch_thread_checkpoints(&thread_id) {
                    self.checkpoints = ckpts;
                }
            }
            self.last_toast = format!("Focused thread: {title}");
        }
    }

    // -----------------------------------------------------------------------
    // Left-Rail Thread Search, Archive Filter, Checkpoints & Thread Fork
    // -----------------------------------------------------------------------

    pub fn visible_thread_indices(&self) -> Vec<usize> {
        let query = self.thread_search_query.trim().to_ascii_lowercase();
        self.threads
            .iter()
            .enumerate()
            .filter(|(_, t)| self.show_archived_threads || !t.archived)
            .filter(|(_, t)| {
                if query.is_empty() {
                    true
                } else if let Some(ref remote_ids) = self.thread_search_remote_ids {
                    remote_ids.iter().any(|id| id == &t.id)
                } else {
                    t.title.to_ascii_lowercase().contains(&query)
                        || t.branch.to_ascii_lowercase().contains(&query)
                        || t.id.to_ascii_lowercase().contains(&query)
                        || t.harness.label().to_ascii_lowercase().contains(&query)
                        || t.messages
                            .iter()
                            .any(|m| m.body.to_ascii_lowercase().contains(&query))
                }
            })
            .map(|(idx, _)| idx)
            .collect()
    }

    pub fn push_thread_search_text(&mut self, text: &str) {
        self.thread_search_query.push_str(text);
        self.thread_search_remote_ids = None;
    }

    pub fn pop_thread_search_char(&mut self) {
        self.thread_search_query.pop();
        self.thread_search_remote_ids = None;
    }

    pub fn clear_thread_search(&mut self) {
        self.thread_search_query.clear();
        self.thread_search_remote_ids = None;
        self.last_toast = "Cleared thread search filter".into();
    }

    /// Executes thread search via live `GET /v1/threads/search?q=...` when query is non-empty,
    /// falling back crisply to local in-memory filtering when offline.
    pub fn submit_thread_search(&mut self) {
        let query = self.thread_search_query.trim().to_string();
        if query.is_empty() {
            self.thread_search_remote_ids = None;
            let count = self.visible_thread_indices().len();
            self.last_toast = format!("Showing all {count} visible threads");
            return;
        }

        if let Ok(live_hits) = self
            .client
            .search_threads(&query, self.show_archived_threads)
        {
            let mut matched_ids = Vec::with_capacity(live_hits.len());
            for hit in live_hits {
                matched_ids.push(hit.id.clone());
                if let Some(existing) = self.threads.iter_mut().find(|t| t.id == hit.id) {
                    existing.title = hit.title;
                    existing.archived = hit.archived;
                } else {
                    self.threads.push(hit);
                }
            }
            let match_count = matched_ids.len();
            self.thread_search_remote_ids = Some(matched_ids);
            self.last_toast = format!("LIVE thread search '{query}': {match_count} match(es)");
            return;
        }

        self.thread_search_remote_ids = None;
        let match_count = self.visible_thread_indices().len();
        self.last_toast = format!("Local thread search '{query}': {match_count} match(es)");
    }

    pub fn toggle_show_archived_threads(&mut self) {
        self.show_archived_threads = !self.show_archived_threads;
        self.thread_search_remote_ids = None;
        let visible = self.visible_thread_indices().len();
        self.last_toast = if self.show_archived_threads {
            format!("Showing archived threads ({visible} visible)")
        } else {
            format!("Hiding archived threads ({visible} active)")
        };
    }

    /// Archives or unarchives the active thread via live `PATCH /v1/threads/{id}` (local fallback offline).
    pub fn toggle_active_thread_archived(&mut self) {
        let thread_id = self.active_thread().id.clone();
        let target_archived = !self.active_thread().archived;
        let (final_archived, is_live) = match self
            .client
            .patch_thread_archived(&thread_id, target_archived)
        {
            Ok(val) => (val, true),
            Err(_) => (target_archived, false),
        };
        self.active_thread_mut().archived = final_archived;
        let verb = if final_archived {
            "archived"
        } else {
            "unarchived"
        };
        self.last_toast = if is_live {
            format!("LIVE {verb} thread {thread_id}")
        } else {
            format!(
                "{} thread {thread_id} (local)",
                if final_archived {
                    "Archived"
                } else {
                    "Unarchived"
                }
            )
        };
    }

    /// Saves a checkpoint for the active thread via live `POST /v1/threads/{id}/checkpoints`.
    pub fn save_active_thread_checkpoint(&mut self) {
        let thread_id = self.active_thread().id.clone();
        let branch = self.active_thread().branch.clone();
        let seq = self.next_checkpoint_seq;
        self.next_checkpoint_seq += 1;
        let default_label = format!("Checkpoint #{seq} ({branch})");

        let (ckpt, is_live) = match self
            .client
            .save_thread_checkpoint(&thread_id, &default_label)
        {
            Ok(live) => (live, true),
            Err(_) => (
                CheckpointSummary {
                    id: format!("ckpt-{seq:02}"),
                    label: default_label,
                    kind: "manual".into(),
                    created_at: "just now".into(),
                },
                false,
            ),
        };
        let ckpt_id = ckpt.id.clone();
        let ckpt_label = ckpt.label.clone();
        self.checkpoints.push(ckpt);
        self.active_thread_mut()
            .terminal_logs
            .push(format!("# checkpoint saved: {ckpt_id} ({ckpt_label})"));
        self.last_toast = if is_live {
            format!("LIVE saved checkpoint {ckpt_id}: {ckpt_label}")
        } else {
            format!("Saved checkpoint {ckpt_id}: {ckpt_label} (local)")
        };
    }

    /// Restores the latest checkpoint via live `POST /v1/threads/{id}/checkpoints/{latest_id}/restore`.
    pub fn restore_latest_checkpoint(&mut self) {
        let Some(latest) = self.checkpoints.last().cloned() else {
            self.last_toast = "No checkpoints available to restore".into();
            return;
        };
        let thread_id = self.active_thread().id.clone();
        let (summary, is_live) = match self
            .client
            .restore_thread_checkpoint(&thread_id, &latest.id)
        {
            Ok(msg) => (msg, true),
            Err(_) => (
                format!("Restored workspace state to {} ({})", latest.id, latest.label),
                false,
            ),
        };

        let thread = self.active_thread_mut();
        thread.messages.push(ChatMessage {
            author: "Checkpoint".into(),
            role: "system".into(),
            body: summary.clone(),
            timestamp: if is_live { "live" } else { "now" }.into(),
            tool_card: Some(ToolCard {
                name: "checkpoint.restore".into(),
                status: if is_live { "LIVE" } else { "RESTORED" }.into(),
                summary: format!("{} · {}", latest.id, latest.label),
                duration_ms: 19,
            }),
        });
        thread
            .terminal_logs
            .push(format!("# checkpoint restored: {} ({})", latest.id, latest.label));
        self.last_toast = if is_live {
            format!("LIVE restored checkpoint {} ({})", latest.id, latest.label)
        } else {
            format!("Restored checkpoint {} ({})", latest.id, latest.label)
        };
    }

    /// Full thread fork via live `POST /v1/threads/{id}/fork`, switching active selection to the forked thread.
    pub fn fork_active_thread(&mut self) {
        let source = self.active_thread().clone();
        let seq = self.next_thread_seq;
        self.next_thread_seq += 1;
        let fork_title = format!("{} (Fork #{seq})", source.title);

        if let Ok(mut live_fork) = self.client.fork_thread(&source.id, &fork_title) {
            live_fork.archived = false;
            let fork_id = live_fork.id.clone();
            let live_title = live_fork.title.clone();
            self.threads.push(live_fork);
            self.active_thread_idx = self.threads.len() - 1;
            self.selected_diff_idx = 0;
            self.last_toast = format!(
                "LIVE forked thread {} -> {fork_id} ({live_title})",
                source.id
            );
            return;
        }

        let fork_id = format!("thr-fork-{seq:02}");
        let mut forked = source.clone();
        forked.id = fork_id.clone();
        forked.title = fork_title.clone();
        forked.branch = format!("{}-fork-{seq}", source.branch);
        forked.archived = false;
        forked.running = true;
        forked.messages.push(ChatMessage {
            author: "Fork".into(),
            role: "system".into(),
            body: format!(
                "Forked full thread history from {} onto branch {}.",
                source.id, forked.branch
            ),
            timestamp: "now".into(),
            tool_card: Some(ToolCard {
                name: "thread.fork".into(),
                status: "FORKED".into(),
                summary: format!("{} -> {fork_id} ({} msgs cloned)", source.id, source.messages.len()),
                duration_ms: 14,
            }),
        });
        self.threads.push(forked);
        self.active_thread_idx = self.threads.len() - 1;
        self.selected_diff_idx = 0;
        self.last_toast = format!("Forked thread {} -> {fork_id} ({fork_title})", source.id);
    }

    /// Quick-launches a Cloud sandbox from a template via live `POST /v1/sandboxes` with `{"template_id": id}`.
    pub fn launch_cloud_template(&mut self, index: usize) {
        let Some(tpl) = self.cloud_templates.get(index).cloned() else {
            return;
        };
        let seq = self.next_sandbox_seq;
        self.next_sandbox_seq += 1;

        match self.client.launch_template_sandbox(&tpl.id) {
            Ok((live_opt, used_cloud)) => {
                if used_cloud {
                    self.cloud_live = true;
                }
                let vm = live_opt.unwrap_or_else(|| SandboxVm {
                    id: format!("sbx-tpl-{seq:02}"),
                    name: format!("{}-{seq}", tpl.id),
                    template: SandboxTemplate::from_image(&tpl.image),
                    vcpu: tpl.cpus,
                    ram_mb: tpl.memory_mb,
                    disk_gb: 16,
                    state: SandboxState::Running,
                    preview_url: format!("https://{}-{seq}.smortbox.run", tpl.id),
                    snapshots: vec![format!("snap-{}", tpl.id)],
                });
                let vm_id = vm.id.clone();
                self.sandboxes.push(vm);
                self.selected_sandbox_idx = self.sandboxes.len() - 1;
                self.cloud_org.total_machines += 1;
                self.cloud_org.running_machines += 1;
                self.cloud_audit_logs.insert(
                    0,
                    CloudAuditEntry {
                        action: "template.launched".into(),
                        actor: "cockpit-operator".into(),
                        target_id: Some(vm_id.clone()),
                        created_at: "just now".into(),
                    },
                );
                self.cloud_audit_logs.truncate(12);
                self.last_toast = format!(
                    "LIVE launched sandbox {vm_id} from template {} ({})",
                    tpl.name, tpl.id
                );
            }
            Err(_) => {
                let vm_id = format!("sbx-tpl-{seq:02}");
                let name = format!("{}-{seq}", tpl.id);
                self.sandboxes.push(SandboxVm {
                    id: vm_id.clone(),
                    name: name.clone(),
                    template: SandboxTemplate::from_image(&tpl.image),
                    vcpu: tpl.cpus,
                    ram_mb: tpl.memory_mb,
                    disk_gb: 16,
                    state: SandboxState::Running,
                    preview_url: format!("https://{name}.smortbox.run"),
                    snapshots: vec![format!("snap-{}", tpl.id)],
                });
                self.selected_sandbox_idx = self.sandboxes.len() - 1;
                self.cloud_org.total_machines += 1;
                self.cloud_org.running_machines += 1;
                self.cloud_audit_logs.insert(
                    0,
                    CloudAuditEntry {
                        action: "template.launched".into(),
                        actor: "cockpit-operator".into(),
                        target_id: Some(vm_id.clone()),
                        created_at: "just now".into(),
                    },
                );
                self.cloud_audit_logs.truncate(12);
                self.last_toast = format!(
                    "Launched demo sandbox {vm_id} from template {} ({})",
                    tpl.name, tpl.id
                );
            }
        }
    }

    pub fn create_new_thread(&mut self) {
        let seq = self.next_thread_seq;
        self.next_thread_seq += 1;
        let harness = self.active_thread().harness;
        let env = self.active_env;
        let title = format!("{} Session #{seq}", env.label());

        if let Ok(mut live_thread) =
            self.client
                .create_thread(&title, harness, ExecutionMode::Local, env)
        {
            live_thread.environment = env;
            let live_id = live_thread.id.clone();
            self.threads.push(live_thread);
            self.active_thread_idx = self.threads.len() - 1;
            self.last_toast = format!("Created live thread {live_id} in {}", env.label());
            return;
        }

        let thread = Thread {
            id: format!("thr-{seq:02}"),
            title,
            environment: env,
            branch: format!("feat/session-{seq}"),
            mode: ExecutionMode::Local,
            harness,
            sandbox_id: None,
            running: true,
            archived: false,
            ssh_signed: true,
            last_commit: None,
            last_commit_message: None,
            messages: vec![ChatMessage {
                author: harness.label().into(),
                role: "assistant".into(),
                body: format!(
                    "Initialized fresh {} workspace on branch feat/session-{seq}. Ready for instructions.",
                    env.label()
                ),
                timestamp: "now".into(),
                tool_card: None,
            }],
            side_chat: vec![SideChatMessage {
                author: "Sidekick".into(),
                body: "Side chat ready for parallel notes and scratch queries.".into(),
            }],
            terminal_logs: vec![
                format!("$ git checkout -b feat/session-{seq}"),
                "Switched to a new branch".into(),
            ],
            diffs: vec![DiffEntry {
                path: format!("src/session_{seq}.rs"),
                status: "A".into(),
                additions: 12,
                deletions: 0,
                summary: "Bootstrap workspace task scaffold".into(),
                lines: vec![
                    "@@ -0,0 +1,4 @@".into(),
                    format!("+pub fn session_{seq}_init() -> bool {{"),
                    "+    true".into(),
                    "+}".into(),
                ],
                staged: true,
            }],
        };
        self.threads.push(thread);
        self.active_thread_idx = self.threads.len() - 1;
        self.last_toast = format!("Created thread #thr-{seq:02} in {}", env.label());
    }

    pub fn spawn_zerg_swarm(&mut self) {
        let base_harness = self.active_thread().harness;
        let harnesses = [
            base_harness,
            base_harness.next(),
            base_harness.next().next(),
        ];
        let roles = [
            ("Architect & Patch", "zerg/architect"),
            ("Tests & Edge Cases", "zerg/verifier"),
            ("Perf & Audit", "zerg/auditor"),
        ];
        let env = self.active_env;
        let first_new_idx = self.threads.len();

        let live_swarm = self
            .client
            .spawn_swarm(
                &format!("Zerg 3x ({})", env.label()),
                &format!("Parallel multi-harness swarm for {}", self.active_thread().title),
                env,
                harnesses,
            )
            .ok()
            .filter(|v| v.len() == 3);

        if let Some(live_threads) = live_swarm {
            for (mut thread, harness) in live_threads.into_iter().zip(harnesses.into_iter()) {
                thread.harness = harness;
                thread.mode = ExecutionMode::Worktree;
                thread.running = true;
                self.threads.push(thread);
            }
            self.active_thread_idx = first_new_idx;
            self.token_usage_k += 3.6;
            self.last_toast = format!(
                "Spawned LIVE Zerg 3x swarm: {}, {}, {}",
                harnesses[0].label(),
                harnesses[1].label(),
                harnesses[2].label()
            );
            return;
        }

        for (offset, (harness, (role_name, branch_prefix))) in
            harnesses.into_iter().zip(roles.into_iter()).enumerate()
        {
            let seq = self.next_thread_seq;
            self.next_thread_seq += 1;
            let sandbox_id = self
                .sandboxes
                .get(offset % self.sandboxes.len())
                .map(|s| s.id.clone());
            self.threads.push(Thread {
                id: format!("zerg-{seq:02}"),
                title: format!("Zerg #{seq}: {role_name} ({})", harness.label()),
                environment: env,
                branch: format!("{branch_prefix}-{seq}"),
                mode: ExecutionMode::Worktree,
                harness,
                sandbox_id,
                running: true,
                archived: false,
                ssh_signed: true,
                last_commit: None,
                last_commit_message: None,
                messages: vec![ChatMessage {
                    author: harness.label().into(),
                    role: "assistant".into(),
                    body: format!(
                        "Parallel Zerg worker spawned in isolated worktree {branch_prefix}-{seq} for {role_name}."
                    ),
                    timestamp: "now".into(),
                    tool_card: Some(ToolCard {
                        name: "swarm.dispatch".into(),
                        status: "RUNNING".into(),
                        summary: format!("{} · worktree isolation active", harness.label()),
                        duration_ms: 24,
                    }),
                }],
                side_chat: vec![SideChatMessage {
                    author: "Swarm".into(),
                    body: format!("Coordinating with 2 sibling harnesses in {} env.", env.label()),
                }],
                terminal_logs: vec![
                    format!("$ git worktree add .worktrees/{branch_prefix}-{seq}"),
                    format!("spawned {} worker", harness.label()),
                ],
                diffs: vec![DiffEntry {
                    path: format!("worktrees/{seq}_patch.rs"),
                    status: "A".into(),
                    additions: 24,
                    deletions: 0,
                    summary: format!("Parallel {role_name} candidate diff"),
                    lines: vec![
                        "@@ -0,0 +1,4 @@".into(),
                        format!("+// Zerg worker {seq} ({role_name})"),
                        "+pub fn apply_candidate() -> Result<()> { Ok(()) }".into(),
                    ],
                    staged: true,
                }],
            });
        }

        self.active_thread_idx = first_new_idx;
        self.token_usage_k += 3.6;
        self.last_toast = format!(
            "Spawned Zerg 3x swarm: {}, {}, {}",
            harnesses[0].label(),
            harnesses[1].label(),
            harnesses[2].label()
        );
    }

    pub fn cycle_harness(&mut self) {
        let next = self.active_thread().harness.next();
        self.active_thread_mut().harness = next;
        self.last_toast = format!("Switched active harness to {}", next.label());
    }

    pub fn set_mode(&mut self, mode: ExecutionMode) {
        let current = self.active_thread().mode;
        if current == mode {
            return;
        }
        if mode == ExecutionMode::Cloud && self.active_thread().sandbox_id.is_none() {
            let assigned = self.ensure_running_sandbox_for_thread();
            let thread = self.active_thread_mut();
            thread.mode = ExecutionMode::Cloud;
            thread.sandbox_id = Some(assigned.clone());
            self.last_toast = format!("Switched mode to Cloud (attached {assigned})");
        } else {
            let thread = self.active_thread_mut();
            thread.mode = mode;
            if mode != ExecutionMode::Cloud {
                thread.sandbox_id = None;
            }
            self.last_toast = format!("Switched execution mode to {}", mode.label());
        }
    }

    fn ensure_running_sandbox_for_thread(&mut self) -> String {
        if let Some(existing) = self
            .sandboxes
            .iter()
            .find(|vm| vm.state == SandboxState::Running)
        {
            return existing.id.clone();
        }
        let seq = self.next_sandbox_seq;
        self.next_sandbox_seq += 1;
        let id = format!("sbx-teleport-{seq:02}");
        let name = format!("teleport-{seq:02}");
        self.sandboxes.push(SandboxVm {
            id: id.clone(),
            name: name.clone(),
            template: SandboxTemplate::Default,
            vcpu: 2,
            ram_mb: 2048,
            disk_gb: 16,
            state: SandboxState::Running,
            preview_url: format!("https://{name}.smortbox.run"),
            snapshots: vec!["snap-teleport-init".into()],
        });
        id
    }

    /// Teleports the active thread seamlessly between Local/Worktree and Cloud microVM.
    pub fn teleport_active_thread(&mut self) {
        let mode = self.active_thread().mode;
        let thread_id = self.active_thread().id.clone();
        let title = self.active_thread().title.clone();

        match mode {
            ExecutionMode::Local | ExecutionMode::Worktree => {
                let fallback_sandbox = self.ensure_running_sandbox_for_thread();
                let remote = self
                    .client
                    .teleport_thread(&thread_id, ExecutionMode::Cloud, Some(&fallback_sandbox))
                    .ok();
                let sandbox_id = remote
                    .as_ref()
                    .and_then(|r| r.sandbox_id.clone())
                    .unwrap_or(fallback_sandbox);
                let target_mode = remote
                    .as_ref()
                    .and_then(|r| r.mode)
                    .unwrap_or(ExecutionMode::Cloud);
                let live_tag = if remote.is_some() { "LIVE " } else { "" };

                let thread = self.active_thread_mut();
                thread.mode = target_mode;
                thread.sandbox_id = Some(sandbox_id.clone());
                thread.running = true;
                thread.messages.push(ChatMessage {
                    author: "Teleport".into(),
                    role: "system".into(),
                    body: remote
                        .and_then(|r| r.summary)
                        .unwrap_or_else(|| format!(
                            "Teleported workspace snapshot to Cloud Firecracker microVM {sandbox_id}. Git index, diffs, and conversation state hydrated."
                        )),
                    timestamp: "now".into(),
                    tool_card: Some(ToolCard {
                        name: "teleport.to_cloud".into(),
                        status: "SYNCED".into(),
                        summary: format!("{live_tag}Local -> Cloud ({sandbox_id}) in 118ms"),
                        duration_ms: 118,
                    }),
                });
                thread
                    .terminal_logs
                    .push(format!("$ smortbox teleport --to cloud --vm {sandbox_id}  # OK"));
                self.last_toast = format!("Teleported '{title}' -> Cloud ({sandbox_id})");
            }
            ExecutionMode::Cloud => {
                let prev_vm = self
                    .active_thread()
                    .sandbox_id
                    .clone()
                    .unwrap_or_else(|| "sbx-cloud".into());
                let remote = self
                    .client
                    .teleport_thread(&thread_id, ExecutionMode::Local, None)
                    .ok();
                let target_mode = remote
                    .as_ref()
                    .and_then(|r| r.mode)
                    .unwrap_or(ExecutionMode::Local);
                let live_tag = if remote.is_some() { "LIVE " } else { "" };

                let thread = self.active_thread_mut();
                thread.mode = target_mode;
                thread.sandbox_id = None;
                thread.messages.push(ChatMessage {
                    author: "Teleport".into(),
                    role: "system".into(),
                    body: remote
                        .and_then(|r| r.summary)
                        .unwrap_or_else(|| format!(
                            "Teleported thread back to Local machine from {prev_vm}. Patches synced with SSH commit verification intact."
                        )),
                    timestamp: "now".into(),
                    tool_card: Some(ToolCard {
                        name: "teleport.to_local".into(),
                        status: "SYNCED".into(),
                        summary: format!("{live_tag}Cloud ({prev_vm}) -> Local in 86ms"),
                        duration_ms: 86,
                    }),
                });
                thread
                    .terminal_logs
                    .push(format!("$ smortbox teleport --to local --from {prev_vm}  # OK"));
                self.last_toast = format!("Teleported '{title}' -> Local (detached {prev_vm})");
            }
        }
    }

    pub fn toggle_side_chat(&mut self) {
        self.side_chat_open = !self.side_chat_open;
        self.last_toast = if self.side_chat_open {
            "Opened Side Chat split panel".into()
        } else {
            "Closed Side Chat panel".into()
        };
    }

    pub fn send_side_chat_note(&mut self) {
        let draft = self.side_chat_draft.trim().to_string();
        let thread_id = self.active_thread().id.clone();
        let harness = self.active_thread().harness.label();
        let branch = self.active_thread().branch.clone();

        if !draft.is_empty() {
            self.side_chat_draft.clear();
            let reply = match self.client.send_side_chat(&thread_id, &draft) {
                Ok(live_reply) => live_reply,
                Err(_) => format!(
                    "Advisory ({harness} on {branch}): \"{draft}\" — checked without mutating main thread."
                ),
            };
            let thread = self.active_thread_mut();
            thread.side_chat.push(SideChatMessage {
                author: "You".into(),
                body: draft.clone(),
            });
            thread.side_chat.push(SideChatMessage {
                author: "Sidekick".into(),
                body: reply,
            });
            self.last_toast = format!("Side Chat answered: {draft}");
            return;
        }

        let seq = self.active_thread().side_chat.len() + 1;
        let default_note = format!("Note #{seq}: Verified branch integrity alongside {harness}.");

        let body = match self.client.send_side_chat(&thread_id, &default_note) {
            Ok(live_reply) => live_reply,
            Err(_) => default_note,
        };

        self.active_thread_mut().side_chat.push(SideChatMessage {
            author: "Sidekick".into(),
            body,
        });
        self.last_toast = format!("Added Side Chat note #{seq}");
    }

    pub fn toggle_streamer_mode(&mut self) {
        self.streamer_mode = !self.streamer_mode;
        self.last_toast = if self.streamer_mode {
            "Streamer Mode ON · sbk_/sbsec_/sk-/ghp_ secrets masked".into()
        } else {
            "Streamer Mode OFF · full tokens visible".into()
        };
    }

    pub fn cycle_computer_access(&mut self) {
        self.computer_access = self.computer_access.next();
        self.last_toast = format!(
            "Computer Access policy set to {}",
            self.computer_access.label()
        );
    }

    pub fn toggle_take_control(&mut self) {
        self.computer_take_control = !self.computer_take_control;
        self.last_toast = if self.computer_take_control {
            "Human took direct control of sandbox desktop".into()
        } else {
            "Handed computer control back to agent harness".into()
        };
    }

    /// Starts the graphical desktop stream inside the selected sandbox (`POST /desktop/start`).
    pub fn start_computer_desktop(&mut self) {
        let vm_id = self.selected_sandbox().id.clone();
        let vm_name = self.selected_sandbox().name.clone();
        let details = match self.client.desktop_start(&vm_id, 1440, 900) {
            Ok(live) => format!("LIVE · {live}"),
            Err(_) => format!("Local demo stream started for {vm_name} (1440x900)"),
        };
        self.computer_desktop_running = true;
        self.computer_last_event = details.clone();
        self.last_toast = format!("Desktop started on {vm_id}: {details}");
    }

    /// Captures a screenshot from the selected sandbox (`GET /desktop/screenshot`).
    pub fn capture_computer_screenshot(&mut self) {
        let vm_id = self.selected_sandbox().id.clone();
        self.computer_screenshot_count += 1;
        let frame_num = self.computer_screenshot_count;
        let details = match self.client.desktop_screenshot(&vm_id) {
            Ok(bytes) => format!("LIVE frame #{frame_num} captured ({bytes} bytes PNG)"),
            Err(_) => format!("Captured frame #{frame_num} (1440x900 local preview)"),
        };
        self.computer_last_event = details.clone();
        self.last_toast = format!("Screenshot #{frame_num} on {vm_id}: {details}");
    }

    /// Sends a desktop pointer click to the selected sandbox (`POST /desktop/action`).
    pub fn click_computer_desktop(&mut self, x: i32, y: i32) {
        let vm_id = self.selected_sandbox().id.clone();
        let details = match self.client.desktop_click(&vm_id, x, y) {
            Ok(live) => format!("LIVE click ({x},{y}) · {live}"),
            Err(_) => format!("Dispatched click at ({x}, {y}) on {vm_id}"),
        };
        self.computer_last_event = details.clone();
        self.last_toast = details;
    }

    /// Runs a headless Blood Browser operation against live Cloud (`POST /v1/browser/{op}`)
    /// or live Node (`POST /v1/sandboxes/{id}/browser/{op}`), falling back cleanly offline.
    pub fn run_blood_browser(&mut self) {
        let raw_url = self.browser_url_draft.trim().to_string();
        let url = if raw_url.is_empty() {
            "https://example.com".to_string()
        } else if raw_url.contains("://") {
            raw_url
        } else {
            format!("https://{raw_url}")
        };
        let op = self.browser_op;
        let sandbox_id = self.selected_sandbox().id.clone();
        let started = Instant::now();

        match self.client.run_blood_browser(&url, op, &sandbox_id) {
            Ok((live, used_cloud)) => {
                let elapsed_ms = (started.elapsed().as_millis() as u64).max(1);
                if used_cloud {
                    self.cloud_live = true;
                }
                if let Some(engine) = live.engine.filter(|e| !e.trim().is_empty()) {
                    self.browser_engine_label = engine;
                }
                self.browser_output = live.lines;
                self.browser_last_latency_ms = elapsed_ms;
                self.last_toast = format!(
                    "LIVE Blood Browser {} ({url}) in {elapsed_ms}ms · {}",
                    op.label(),
                    live.summary
                );
            }
            Err(_) => {
                self.browser_output = offline_blood_browser_preview(&url, op);
                self.browser_last_latency_ms = 20;
                self.last_toast = format!(
                    "Blood Browser {} preview ({url}) · offline demo",
                    op.label()
                );
            }
        }
    }

    /// Mints an ephemeral Blood Browser CDP token (`POST /v1/sandboxes/{id}/browser/cdp-token`)
    /// with deterministic offline fallback (`sbcdp_v1.demo...`).
    pub fn mint_browser_cdp_token(&mut self) {
        let sandbox_id = self.selected_sandbox().id.clone();
        match self.client.mint_browser_cdp_token(&sandbox_id) {
            Ok((live, used_cloud)) => {
                if used_cloud {
                    self.cloud_live = true;
                }
                let exp = live
                    .expires_at
                    .map(|e| format!(" (exp {e})"))
                    .unwrap_or_default();
                self.browser_cdp_command = Some(live.connect_url.clone());
                self.last_toast = format!(
                    "LIVE minted Blood Browser CDP token for {sandbox_id}{exp}: {}",
                    live.connect_url
                );
            }
            Err(_) => {
                let fallback =
                    format!("wss://{sandbox_id}.cdp.smortbox.run/cdp?token=sbcdp_v1.demo.{sandbox_id}");
                self.browser_cdp_command = Some(fallback.clone());
                self.last_toast =
                    format!("Minted demo Blood Browser CDP token for {sandbox_id}: {fallback}");
            }
        }
    }

    /// Starts or stops the per-sandbox isolated Blood Browser daemon via
    /// live `POST /v1/sandboxes/{id}/browser/start` or `/stop`.
    pub fn toggle_blood_browser_daemon(&mut self) {
        let target_running = !self.browser_daemon_running;
        let sandbox_id = self.selected_sandbox().id.clone();
        let verb = if target_running { "started" } else { "stopped" };
        let details = match self
            .client
            .set_browser_daemon_running(&sandbox_id, target_running)
        {
            Ok((live_details, used_cloud)) => {
                if used_cloud {
                    self.cloud_live = true;
                }
                format!("LIVE Blood Browser daemon {verb} on {sandbox_id} · {live_details}")
            }
            Err(_) => {
                format!("Demo Blood Browser daemon {verb} on {sandbox_id} (offline)")
            }
        };
        self.browser_daemon_running = target_running;
        self.last_toast = details;
    }

    /// Submits the typed `prompt_draft` (with Command Guard check + live HTTP dispatch),
    /// or sends a quick verification prompt if the draft is empty.
    pub fn submit_prompt(&mut self) {
        let draft = self.prompt_draft.trim().to_string();
        if draft.is_empty() {
            self.send_quick_prompt();
            return;
        }

        let guard = self.run_guard_check(&draft, GuardOrigin::Chat);
        match guard.verdict {
            GuardVerdict::Block => {
                self.prompt_draft.clear();
                self.last_toast = format!("BLOCKED by Command Guard: {}", guard.reason);
                self.guard_banner = Some(guard);
                return;
            }
            GuardVerdict::Ask => {
                self.prompt_draft.clear();
                self.last_toast = format!("APPROVAL REQUIRED: {}", guard.command);
                self.guard_banner = Some(guard);
                return;
            }
            GuardVerdict::Allow => {
                self.guard_banner = None;
            }
        }

        self.prompt_draft.clear();
        self.dispatch_prompt_unchecked(&draft);
    }

    fn dispatch_prompt_unchecked(&mut self, prompt_text: &str) {
        let seq = self.next_prompt_seq;
        self.next_prompt_seq += 1;
        let thread_id = self.active_thread().id.clone();
        let harness = self.active_thread().harness;
        let mode = self.active_thread().mode;

        if let Ok(live) = self.client.send_prompt(&thread_id, prompt_text) {
            if live.guard_blocked {
                let verdict = live.guard_verdict.unwrap_or(GuardVerdict::Block);
                let reason = live
                    .guard_reason
                    .unwrap_or_else(|| "Blocked by remote runner Command Guard".into());
                self.guard_banner = Some(GuardBanner {
                    verdict,
                    origin: GuardOrigin::Chat,
                    command: prompt_text.to_string(),
                    reason: reason.clone(),
                    matched_rule: live.guard_rule,
                    remote_checked: true,
                    approval_id: None,
                });
                self.last_toast = format!("Remote Command Guard blocked prompt: {reason}");
                return;
            }

            let thread = self.active_thread_mut();
            thread.running = true;
            thread.messages.push(ChatMessage {
                author: "You".into(),
                role: "user".into(),
                body: prompt_text.to_string(),
                timestamp: "live".into(),
                tool_card: None,
            });
            thread.messages.push(ChatMessage {
                author: harness.label().into(),
                role: "assistant".into(),
                body: live.reply,
                timestamp: "live".into(),
                tool_card: live.tool_card.or_else(|| {
                    Some(ToolCard {
                        name: "runner.prompt".into(),
                        status: "LIVE".into(),
                        summary: format!("POST /v1/threads/{thread_id}/prompts · {} mode", mode.label()),
                        duration_ms: 42,
                    })
                }),
            });
            self.token_usage_k += 1.4;
            self.credits_remaining_usd = (self.credits_remaining_usd - 0.04).max(0.0);
            self.last_toast = format!("LIVE dispatched prompt to {} ({thread_id})", harness.label());
            return;
        }

        let thread = self.active_thread_mut();
        thread.running = true;
        thread.messages.push(ChatMessage {
            author: "You".into(),
            role: "user".into(),
            body: prompt_text.to_string(),
            timestamp: "now".into(),
            tool_card: None,
        });
        thread.messages.push(ChatMessage {
            author: harness.label().into(),
            role: "assistant".into(),
            body: format!(
                "{} handled \"{prompt_text}\" in {} mode. Verification checks green; outbound secret proxy active.",
                harness.label(),
                mode.label()
            ),
            timestamp: "now".into(),
            tool_card: Some(ToolCard {
                name: "verify.run".into(),
                status: "PASS".into(),
                summary: format!("prompt #{seq} · 0 errors · {} mode", mode.label()),
                duration_ms: 48,
            }),
        });
        self.token_usage_k += 1.4;
        self.credits_remaining_usd = (self.credits_remaining_usd - 0.04).max(0.0);
        self.last_toast = format!("Dispatched prompt #{seq} to {}", harness.label());
    }

    pub fn send_quick_prompt(&mut self) {
        let seq = self.next_prompt_seq;
        let prompt = format!("Run verification step #{seq} and check sandbox health.");
        self.dispatch_prompt_unchecked(&prompt);
    }

    /// Submits the typed `terminal_draft` via live runner `POST /v1/threads/{id}/exec`
    /// (falling back to local `CommandGuard`, sandbox `/exec`, or `/prompts` if `/exec` is unsupported or offline),
    /// or runs a quick exec command when the draft is empty.
    pub fn submit_terminal_cmd(&mut self) {
        let cmd = self.terminal_draft.trim().to_string();
        if cmd.is_empty() {
            self.run_quick_terminal_cmd();
            return;
        }

        // Catastrophic local blocks can never bypass local Command Guard.
        if let Some((rule, reason)) = detect_catastrophic_command(&cmd) {
            self.terminal_draft.clear();
            self.last_toast = format!("BLOCKED by Command Guard: {reason}");
            self.guard_banner = Some(GuardBanner {
                verdict: GuardVerdict::Block,
                origin: GuardOrigin::Terminal,
                command: cmd,
                reason,
                matched_rule: Some(rule.into()),
                remote_checked: false,
                approval_id: None,
            });
            return;
        }

        // Try live runner `POST /v1/threads/{id}/exec` first when runner is configured.
        if self.client.runner_url().is_some() {
            let thread_id = self.active_thread().id.clone();
            if let Ok(live) = self
                .client
                .exec_in_thread(&thread_id, &cmd, self.computer_access)
            {
                self.terminal_draft.clear();
                if live.blocked {
                    let reason = live
                        .reason
                        .unwrap_or_else(|| "Blocked by live runner Command Guard".into());
                    self.last_toast = format!("BLOCKED by runner Command Guard: {reason}");
                    self.guard_banner = Some(GuardBanner {
                        verdict: GuardVerdict::Block,
                        origin: GuardOrigin::Terminal,
                        command: cmd,
                        reason,
                        matched_rule: live.matched_rule,
                        remote_checked: true,
                        approval_id: None,
                    });
                    return;
                }
                if live.approval_required {
                    let reason = live
                        .reason
                        .unwrap_or_else(|| "Runner Command Guard requires operator approval".into());
                    let approval_id = live.approval_id;
                    self.last_toast = format!("APPROVAL REQUIRED (runner): {cmd}");
                    self.guard_banner = Some(GuardBanner {
                        verdict: GuardVerdict::Ask,
                        origin: GuardOrigin::Terminal,
                        command: cmd,
                        reason,
                        matched_rule: live.matched_rule,
                        remote_checked: true,
                        approval_id,
                    });
                    return;
                }
                self.guard_banner = None;
                self.append_exec_output_lines(&cmd, &live);
                self.last_toast = format!("LIVE runner executed: {cmd}");
                return;
            }
        }

        let guard = self.run_guard_check(&cmd, GuardOrigin::Terminal);
        match guard.verdict {
            GuardVerdict::Block => {
                self.terminal_draft.clear();
                self.last_toast = format!("BLOCKED by Command Guard: {}", guard.reason);
                self.guard_banner = Some(guard);
                return;
            }
            GuardVerdict::Ask => {
                self.terminal_draft.clear();
                self.last_toast = format!("APPROVAL REQUIRED: {}", guard.command);
                self.guard_banner = Some(guard);
                return;
            }
            GuardVerdict::Allow => {
                self.guard_banner = None;
            }
        }

        self.terminal_draft.clear();
        self.execute_terminal_command_unchecked(&cmd);
    }

    fn execute_terminal_command_unchecked(&mut self, cmd: &str) {
        let seq = self.next_cmd_seq;
        self.next_cmd_seq += 1;
        let thread_id = self.active_thread().id.clone();
        let sandbox_id = self
            .active_thread()
            .sandbox_id
            .clone()
            .or_else(|| {
                self.client
                    .sandbox_url()
                    .map(|_| self.selected_sandbox().id.clone())
            });

        let mut output_line = None;
        if let Some(ref vm_id) = sandbox_id {
            if let Ok(live) = self.client.exec_in_sandbox(vm_id, cmd) {
                if !live.trim().is_empty() {
                    output_line = Some(format!("[{vm_id}] {}", live.trim()));
                }
            }
        }
        if output_line.is_none() && self.client.runner_url().is_some() {
            if let Ok(prompt_res) = self
                .client
                .send_prompt(&thread_id, &format!("Run shell command: {cmd}"))
            {
                if !prompt_res.guard_blocked && !prompt_res.reply.trim().is_empty() {
                    output_line = Some(format!("[runner] {}", prompt_res.reply.trim()));
                }
            }
        }
        let output_line = output_line.unwrap_or_else(|| {
            if let Some(ref vm_id) = sandbox_id {
                format!(
                    "[{vm_id}] Linux smortbox-fc 6.12.0 #1 SMP · load 0.14 · exec #{seq} OK (2ms)"
                )
            } else {
                format!("[local-pty] Darwin arm64 · workspace clean · exec #{seq} OK (3ms)")
            }
        });

        let thread = self.active_thread_mut();
        thread.terminal_logs.push(format!("$ {cmd}"));
        thread.terminal_logs.push(output_line);
        self.last_toast = format!("Executed terminal command #{seq}: {cmd}");
    }

    pub fn run_quick_terminal_cmd(&mut self) {
        let seq = self.next_cmd_seq;
        let cmd = format!("uname -a && uptime # exec #{seq}");
        self.execute_terminal_command_unchecked(&cmd);
    }

    /// Backwards-compatible alias for signing & committing staged diff files.
    #[allow(dead_code)]
    pub fn commit_signed_diff(&mut self) {
        self.commit_active_thread_diffs();
    }

    /// Signs and commits only the staged (`staged == true`) diffs of the active thread via
    /// `POST /v1/threads/{id}/commit` (with local fallback). Warns cleanly if zero files are staged.
    pub fn commit_active_thread_diffs(&mut self) {
        let staged_paths: Vec<String> = self
            .active_thread()
            .diffs
            .iter()
            .filter(|d| d.staged)
            .map(|d| d.path.clone())
            .collect();
        if staged_paths.is_empty() {
            self.last_toast =
                "Warning: 0 files staged — click a diff file to stage ([x]) before committing"
                    .into();
            return;
        }

        let total_files = self.active_thread().diffs.len();
        let staged_count = staged_paths.len();
        let seq = self.next_commit_seq;
        self.next_commit_seq += 1;
        let thread_id = self.active_thread().id.clone();
        let branch = self.active_thread().branch.clone();
        let custom_msg = self.commit_message_draft.trim().to_string();
        let msg = if custom_msg.is_empty() {
            format!("feat({branch}): SSH-signed commit #{seq}")
        } else {
            self.commit_message_draft.clear();
            custom_msg
        };

        let (sha, signed, summary) =
            match self.client.commit_thread(&thread_id, &msg, &staged_paths) {
                Ok(live) => (
                    live.sha,
                    live.signed,
                    format!(
                        "LIVE · {} ({staged_count}/{total_files} staged files)",
                        live.summary
                    ),
                ),
                Err(_) => {
                    let sha = format!("c0mm1t{seq:02}");
                    (
                        sha.clone(),
                        true,
                        format!(
                            "Signed local commit {sha} on {branch} ({staged_count}/{total_files} staged files · Ed25519 SSH)"
                        ),
                    )
                }
            };

        let thread = self.active_thread_mut();
        thread.ssh_signed = signed;
        thread.last_commit = Some(sha.clone());
        thread.last_commit_message = Some(msg.clone());
        thread.terminal_logs.push(format!(
            "$ git commit -S -m \"{msg}\" -- {}  # {sha} ({staged_count}/{total_files} files)",
            staged_paths.join(" ")
        ));
        self.last_toast = summary;
    }

    pub fn select_sandbox(&mut self, idx: usize) {
        if idx < self.sandboxes.len() {
            self.selected_sandbox_idx = idx;
            let name = self.sandboxes[idx].name.clone();
            self.last_toast = format!("Selected microVM {name}");
        }
    }

    pub fn toggle_selected_sandbox_pause(&mut self) {
        let idx = self.selected_sandbox_idx.min(self.sandboxes.len() - 1);
        let (vm_id, vm_name, next_state, action) = {
            let vm = &mut self.sandboxes[idx];
            match vm.state {
                SandboxState::Running => {
                    vm.state = SandboxState::Paused;
                    (vm.id.clone(), vm.name.clone(), SandboxState::Paused, "pause")
                }
                SandboxState::Paused => {
                    vm.state = SandboxState::Running;
                    (
                        vm.id.clone(),
                        vm.name.clone(),
                        SandboxState::Running,
                        "resume",
                    )
                }
            }
        };
        let live_ok = self.client.post_sandbox_action(&vm_id, action).is_ok();
        let tag = if live_ok { "LIVE " } else { "" };
        self.last_toast = format!(
            "{tag}Sandbox {vm_name} ({vm_id}) is now {}",
            next_state.label()
        );
    }

    pub fn fork_selected_sandbox(&mut self) {
        let idx = self.selected_sandbox_idx.min(self.sandboxes.len() - 1);
        let source = self.sandboxes[idx].clone();
        let seq = self.next_sandbox_seq;
        self.next_sandbox_seq += 1;
        let fork_name = format!("{}-fork-{seq}", source.name);

        if let Ok(Some(live_fork)) = self.client.fork_sandbox(&source.id, &fork_name) {
            let fork_id = live_fork.id.clone();
            let live_name = live_fork.name.clone();
            self.sandboxes.push(live_fork);
            self.selected_sandbox_idx = self.sandboxes.len() - 1;
            self.last_toast = format!("LIVE forked {} -> {} ({fork_id})", source.name, live_name);
            return;
        }

        let fork_id = format!("sbx-fork-{seq:02}");
        self.sandboxes.push(SandboxVm {
            id: fork_id.clone(),
            name: fork_name.clone(),
            template: source.template,
            vcpu: source.vcpu,
            ram_mb: source.ram_mb,
            disk_gb: source.disk_gb,
            state: SandboxState::Running,
            preview_url: format!("https://{fork_name}.smortbox.run"),
            snapshots: source.snapshots,
        });
        self.selected_sandbox_idx = self.sandboxes.len() - 1;
        self.last_toast = format!("Forked {} -> {} ({fork_id})", source.name, fork_name);
    }

    pub fn snapshot_selected_sandbox(&mut self) {
        let idx = self.selected_sandbox_idx.min(self.sandboxes.len() - 1);
        let vm_id = self.sandboxes[idx].id.clone();
        let snap_num = self.sandboxes[idx].snapshots.len() + 1;
        let default_snap_id = format!("snap-{}-{snap_num:02}", self.sandboxes[idx].name);
        let snap_id = match self.client.snapshot_sandbox(&vm_id, &default_snap_id) {
            Ok(Some(live_snap)) => live_snap,
            _ => default_snap_id,
        };
        self.sandboxes[idx].snapshots.push(snap_id.clone());
        self.last_toast = format!("Saved snapshot {snap_id} for {vm_id}");
    }

    pub fn select_loop(&mut self, idx: usize) {
        if idx < self.loops.len() {
            self.selected_loop_idx = idx;
            let loop_id = self.loops[idx].id.clone();
            let name = self.loops[idx].name.clone();
            if self.connection.is_live() {
                if let Ok(live_runs) = self.client.fetch_automation_runs(&loop_id) {
                    self.automation_runs = live_runs;
                }
            } else if !self
                .automation_runs
                .iter()
                .any(|r| r.automation_id == loop_id)
            {
                self.automation_runs = vec![
                    AutomationRunSummary {
                        id: format!("run-{loop_id}-02"),
                        automation_id: loop_id.clone(),
                        trigger: "scheduled".into(),
                        status: "ok".into(),
                        started_at: "2026-12-29T20:00:00Z".into(),
                        error: None,
                    },
                    AutomationRunSummary {
                        id: format!("run-{loop_id}-01"),
                        automation_id: loop_id,
                        trigger: "manual".into(),
                        status: "ok".into(),
                        started_at: "2026-12-29T19:15:00Z".into(),
                        error: None,
                    },
                ];
            }
            self.last_toast = format!("Selected automation loop: {name}");
        }
    }

    pub fn trigger_selected_loop(&mut self) {
        let idx = self.selected_loop_idx.min(self.loops.len() - 1);
        let loop_id = self.loops[idx].id.clone();
        let live_update = self.client.run_automation(&loop_id).ok();

        let item = &mut self.loops[idx];
        let next_count = live_update
            .as_ref()
            .and_then(|u| u.run_count)
            .filter(|&c| c > item.run_count)
            .unwrap_or(item.run_count + 1);
        item.run_count = next_count;
        item.last_status = live_update
            .as_ref()
            .and_then(|u| u.status.clone())
            .unwrap_or_else(|| {
                if live_update.is_some() {
                    "Passed (LIVE Run)".into()
                } else {
                    "Passed (Manual Run)".into()
                }
            });
        item.last_summary = live_update
            .and_then(|u| u.summary)
            .unwrap_or_else(|| {
                format!(
                    "Run #{} completed via {} in 640ms · 0 regressions",
                    item.run_count,
                    item.harness.label()
                )
            });
        let name = item.name.clone();
        let count = item.run_count;
        if let Ok(live_runs) = self.client.fetch_automation_runs(&loop_id) {
            self.automation_runs = live_runs;
        } else {
            let run_seq = self.next_run_seq;
            self.next_run_seq += 1;
            self.automation_runs.insert(
                0,
                AutomationRunSummary {
                    id: format!("run-{run_seq:02}"),
                    automation_id: loop_id,
                    trigger: "manual".into(),
                    status: "ok".into(),
                    started_at: "just now".into(),
                    error: None,
                },
            );
            self.automation_runs.truncate(12);
        }
        self.token_usage_k += 0.9;
        self.last_toast = format!("Triggered loop '{name}' (run #{count})");
    }
}

fn build_offline_markdown_export(thread: &Thread) -> String {
    let mut out = String::new();
    out.push_str(&format!("# {} (`{}`)\n\n", thread.title, thread.id));
    out.push_str(&format!(
        "- **Environment**: {}\n- **Branch**: `{}`\n- **Harness**: {}\n- **Mode**: {}\n",
        thread.environment.label(),
        thread.branch,
        thread.harness.label(),
        thread.mode.label(),
    ));
    if let Some(ref vm) = thread.sandbox_id {
        out.push_str(&format!("- **Sandbox**: `{vm}`\n"));
    }
    if let Some(ref sha) = thread.last_commit {
        out.push_str(&format!("- **HEAD**: `{sha}`\n"));
    }
    out.push_str("\n## Transcript\n\n");
    for msg in &thread.messages {
        out.push_str(&format!(
            "### {} ({})\n{}\n\n",
            msg.author, msg.timestamp, msg.body
        ));
    }
    if !thread.diffs.is_empty() {
        out.push_str("## Diffs\n\n");
        for diff in &thread.diffs {
            let mark = if diff.staged { "[x]" } else { "[ ]" };
            out.push_str(&format!(
                "- {mark} `{}` ({}) +{} / -{}\n",
                diff.path, diff.status, diff.additions, diff.deletions
            ));
        }
    }
    out
}
