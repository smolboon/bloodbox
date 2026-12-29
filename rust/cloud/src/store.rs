//! `SQLite` multi-tenant persistence layer for `smortbox-cloud`.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::Path;
use std::str::FromStr;
use std::sync::{Arc, Mutex, MutexGuard};

use rusqlite::types::Type;
use rusqlite::{
    Connection, ErrorCode, OptionalExtension, Row, Transaction, TransactionBehavior, params,
};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::billing::{
    Plan, PlanLimits, QuotaCheckInput, QuotaViolation, UsageCostBreakdown, UsageMeterInput,
    calculate_usage_cost, check_quota_with_options, microdollars_to_usd,
};
use crate::crypto::{
    CryptoError, EncryptedBlob, MasterKey, api_key_prefix, decrypt_with_aad, encrypt_with_aad,
    format_rfc3339, generate_api_key, generate_claim_code, generate_id, generate_poll_token,
    generate_secret_placeholder, generate_webhook_secret, now_unix, sha256_hex,
    sign_webhook_payload,
};
use crate::scheduler::{
    FleetNode, NoEligibleNode, NodeStatus, PlacementDecision, PlacementRequest, select_node,
};

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS users (
    id TEXT PRIMARY KEY,
    email TEXT NOT NULL UNIQUE,
    name TEXT NOT NULL,
    created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS orgs (
    id TEXT PRIMARY KEY,
    slug TEXT NOT NULL UNIQUE,
    name TEXT NOT NULL,
    plan TEXT NOT NULL DEFAULT 'free',
    created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS memberships (
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    org_id TEXT NOT NULL REFERENCES orgs(id) ON DELETE CASCADE,
    role TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (user_id, org_id)
);

CREATE TABLE IF NOT EXISTS api_keys (
    id TEXT PRIMARY KEY,
    org_id TEXT NOT NULL REFERENCES orgs(id) ON DELETE CASCADE,
    user_id TEXT REFERENCES users(id) ON DELETE SET NULL,
    name TEXT NOT NULL,
    prefix TEXT NOT NULL,
    key_hash TEXT NOT NULL UNIQUE,
    scopes TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    expires_at INTEGER,
    revoked_at INTEGER,
    last_used_at INTEGER
);
CREATE INDEX IF NOT EXISTS idx_api_keys_org_id ON api_keys(org_id);

CREATE TABLE IF NOT EXISTS agent_claims (
    id TEXT PRIMARY KEY,
    code TEXT NOT NULL UNIQUE,
    poll_token_hash TEXT NOT NULL UNIQUE,
    agent_name TEXT NOT NULL,
    requested_scopes TEXT NOT NULL,
    granted_scopes TEXT,
    status TEXT NOT NULL,
    org_id TEXT REFERENCES orgs(id) ON DELETE CASCADE,
    approved_by_user_id TEXT REFERENCES users(id) ON DELETE SET NULL,
    issued_key_encrypted BLOB,
    issued_key_nonce BLOB,
    key_delivered INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL,
    resolved_at INTEGER
);

CREATE TABLE IF NOT EXISTS org_secrets (
    id TEXT PRIMARY KEY,
    org_id TEXT NOT NULL REFERENCES orgs(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    allowed_hosts TEXT NOT NULL,
    placeholder TEXT NOT NULL UNIQUE,
    ciphertext BLOB NOT NULL,
    nonce BLOB NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    UNIQUE(org_id, name)
);
CREATE INDEX IF NOT EXISTS idx_org_secrets_org_id ON org_secrets(org_id);

CREATE TABLE IF NOT EXISTS nodes (
    id TEXT PRIMARY KEY,
    region TEXT NOT NULL,
    url TEXT NOT NULL,
    total_cpus INTEGER NOT NULL,
    used_cpus INTEGER NOT NULL DEFAULT 0,
    total_memory_mb INTEGER NOT NULL,
    used_memory_mb INTEGER NOT NULL DEFAULT 0,
    total_disk_gb INTEGER NOT NULL,
    used_disk_gb INTEGER NOT NULL DEFAULT 0,
    gpu_type TEXT,
    gpu_count INTEGER NOT NULL DEFAULT 0,
    used_gpus INTEGER NOT NULL DEFAULT 0,
    gpu_available INTEGER NOT NULL DEFAULT 0,
    tags TEXT NOT NULL DEFAULT '[]',
    snapshots TEXT NOT NULL DEFAULT '[]',
    status TEXT NOT NULL DEFAULT 'online',
    last_heartbeat INTEGER NOT NULL,
    created_at INTEGER NOT NULL,
    api_key_enc BLOB,
    api_key_nonce BLOB
);

CREATE TABLE IF NOT EXISTS sandbox_templates (
    id TEXT PRIMARY KEY,
    org_id TEXT NOT NULL REFERENCES orgs(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    image TEXT,
    cpus INTEGER NOT NULL DEFAULT 1,
    memory_mb INTEGER NOT NULL DEFAULT 512,
    disk_mb INTEGER NOT NULL DEFAULT 4096,
    timeout_minutes INTEGER,
    auto_suspend_seconds INTEGER,
    internet INTEGER NOT NULL DEFAULT 1,
    allow_hosts_json TEXT NOT NULL DEFAULT '[]',
    blood_browser INTEGER NOT NULL DEFAULT 0,
    env_json TEXT NOT NULL DEFAULT '{}',
    default_ports_json TEXT NOT NULL DEFAULT '[]',
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    UNIQUE(org_id, name)
);
CREATE INDEX IF NOT EXISTS idx_sandbox_templates_org_id ON sandbox_templates(org_id);

CREATE TABLE IF NOT EXISTS sandboxes_index (
    sandbox_id TEXT PRIMARY KEY,
    org_id TEXT NOT NULL REFERENCES orgs(id) ON DELETE CASCADE,
    node_id TEXT NOT NULL REFERENCES nodes(id),
    name TEXT NOT NULL,
    state TEXT NOT NULL,
    cpus INTEGER NOT NULL,
    memory_mb INTEGER NOT NULL,
    disk_gb INTEGER NOT NULL,
    gpu_type TEXT,
    gpu_count INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL,
    last_metered_at INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS idx_sandboxes_index_org_id ON sandboxes_index(org_id);

CREATE TABLE IF NOT EXISTS usage_events (
    id TEXT PRIMARY KEY,
    org_id TEXT NOT NULL REFERENCES orgs(id) ON DELETE CASCADE,
    sandbox_id TEXT,
    cpus INTEGER NOT NULL,
    memory_mb INTEGER NOT NULL,
    disk_gb INTEGER NOT NULL,
    gpu_type TEXT,
    gpu_count INTEGER NOT NULL DEFAULT 0,
    egress_mb INTEGER NOT NULL DEFAULT 0,
    duration_secs INTEGER NOT NULL,
    cost_microdollars INTEGER NOT NULL,
    recorded_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_usage_events_org_id ON usage_events(org_id);

CREATE TABLE IF NOT EXISTS credit_ledger (
    id TEXT PRIMARY KEY,
    org_id TEXT NOT NULL REFERENCES orgs(id) ON DELETE CASCADE,
    delta_microdollars INTEGER NOT NULL,
    kind TEXT NOT NULL,
    description TEXT NOT NULL,
    reference_id TEXT,
    created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_credit_ledger_org_id ON credit_ledger(org_id);
CREATE INDEX IF NOT EXISTS idx_credit_ledger_reference_id ON credit_ledger(reference_id);

CREATE TABLE IF NOT EXISTS webhooks (
    id TEXT PRIMARY KEY,
    org_id TEXT NOT NULL REFERENCES orgs(id) ON DELETE CASCADE,
    url TEXT NOT NULL,
    events TEXT NOT NULL,
    secret_enc BLOB NOT NULL,
    secret_nonce BLOB NOT NULL,
    created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_webhooks_org_id ON webhooks(org_id);

CREATE TABLE IF NOT EXISTS webhook_deliveries (
    id TEXT PRIMARY KEY,
    webhook_id TEXT NOT NULL REFERENCES webhooks(id) ON DELETE CASCADE,
    event TEXT NOT NULL,
    status_code INTEGER,
    attempts INTEGER NOT NULL,
    ok INTEGER NOT NULL,
    error TEXT,
    created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_webhook_deliveries_webhook_id
    ON webhook_deliveries(webhook_id, created_at DESC);

CREATE TABLE IF NOT EXISTS audit_logs (
    id TEXT PRIMARY KEY,
    org_id TEXT NOT NULL REFERENCES orgs(id) ON DELETE CASCADE,
    actor TEXT NOT NULL,
    action TEXT NOT NULL,
    target_id TEXT,
    metadata TEXT NOT NULL DEFAULT '{}',
    created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_audit_logs_org_id ON audit_logs(org_id, created_at DESC);
CREATE TRIGGER IF NOT EXISTS trg_audit_logs_immutable_update
BEFORE UPDATE ON audit_logs
BEGIN
    SELECT RAISE(ABORT, 'audit_logs is immutable');
END;
";

/// Errors returned by [`Store`] operations.
#[derive(Debug)]
pub enum StoreError {
    /// Input validation error (`400`).
    Invalid { code: &'static str, message: String },
    /// Authentication credential rejected (`401`).
    Unauthorized { code: &'static str, message: String },
    /// Authorization or scope escalation rejected (`403`).
    Forbidden { code: &'static str, message: String },
    /// Resource does not exist or is outside the caller's workspace (`404`).
    NotFound(String),
    /// Uniqueness or state conflict (`409`).
    Conflict { code: &'static str, message: String },
    /// Billing or quota rule failed (`402` or `409`).
    Quota(QuotaViolation),
    /// No compute node satisfied placement constraints (`503`).
    NoCapacity(NoEligibleNode),
    /// Cryptographic failure (`500`).
    Crypto(CryptoError),
    /// Underlying `SQLite` error (`500`).
    Sqlite(rusqlite::Error),
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid { message, .. }
            | Self::Unauthorized { message, .. }
            | Self::Forbidden { message, .. }
            | Self::NotFound(message)
            | Self::Conflict { message, .. } => f.write_str(message),
            Self::Quota(err) => err.fmt(f),
            Self::NoCapacity(err) => err.fmt(f),
            Self::Crypto(err) => err.fmt(f),
            Self::Sqlite(err) => err.fmt(f),
        }
    }
}

impl std::error::Error for StoreError {}

impl From<CryptoError> for StoreError {
    fn from(value: CryptoError) -> Self {
        Self::Crypto(value)
    }
}

impl From<QuotaViolation> for StoreError {
    fn from(value: QuotaViolation) -> Self {
        Self::Quota(value)
    }
}

impl From<NoEligibleNode> for StoreError {
    fn from(value: NoEligibleNode) -> Self {
        Self::NoCapacity(value)
    }
}

impl From<rusqlite::Error> for StoreError {
    fn from(value: rusqlite::Error) -> Self {
        Self::Sqlite(value)
    }
}

/// Membership role inside an organization.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MemberRole {
    Owner,
    Admin,
    Member,
}

impl MemberRole {
    /// Canonical lowercase role name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Owner => "owner",
            Self::Admin => "admin",
            Self::Member => "member",
        }
    }
}

impl FromStr for MemberRole {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "owner" => Ok(Self::Owner),
            "admin" => Ok(Self::Admin),
            "member" => Ok(Self::Member),
            other => Err(format!("unknown membership role '{other}'")),
        }
    }
}

/// Lifecycle state of an agent self-signup claim.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ClaimStatus {
    Pending,
    Approved,
    Denied,
}

impl ClaimStatus {
    /// Canonical lowercase status name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Approved => "approved",
            Self::Denied => "denied",
        }
    }
}

impl FromStr for ClaimStatus {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "pending" => Ok(Self::Pending),
            "approved" => Ok(Self::Approved),
            "denied" => Ok(Self::Denied),
            other => Err(format!("unknown claim status '{other}'")),
        }
    }
}

/// User record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct User {
    pub id: String,
    pub email: String,
    pub name: String,
    pub created_at: String,
}

/// Organization record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Org {
    pub id: String,
    pub slug: String,
    pub name: String,
    pub plan: Plan,
    pub limits: PlanLimits,
    pub created_at: String,
}

/// Organization together with the caller's role in it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrgSummary {
    #[serde(flatten)]
    pub org: Org,
    pub role: MemberRole,
}

/// Non-secret metadata for a scoped API key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiKeyInfo {
    pub id: String,
    pub org_id: String,
    pub workspace_id: String,
    pub user_id: Option<String>,
    pub name: String,
    pub prefix: String,
    pub scopes: Vec<String>,
    pub created_at: String,
    pub expires_at: Option<String>,
    pub revoked_at: Option<String>,
    pub last_used_at: Option<String>,
}

/// Verified API key identity returned by [`Store::authenticate_api_key`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthenticatedKey {
    pub key_id: String,
    pub org_id: String,
    pub user_id: Option<String>,
    pub scopes: Vec<String>,
}

impl AuthenticatedKey {
    /// Returns the canonical audit actor identifier (user ID if present, else API key ID).
    #[must_use]
    pub fn actor(&self) -> &str {
        self.user_id.as_deref().unwrap_or(&self.key_id)
    }
}

/// Organization member record returned by `GET`/`POST /v1/orgs/{org}/members`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrgMember {
    pub user_id: String,
    pub email: String,
    pub name: String,
    pub org_id: String,
    pub role: MemberRole,
    pub created_at: String,
}

/// Result of upserting an organization member.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpsertedOrgMember {
    pub member: OrgMember,
    pub created: bool,
    pub previous_role: Option<MemberRole>,
}

/// Immutable audit log entry recorded in `audit_logs`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditLogEntry {
    pub id: String,
    pub org_id: String,
    pub actor: String,
    pub action: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_id: Option<String>,
    pub metadata: serde_json::Value,
    pub created_at: String,
}

/// Result of `POST /v1/auth/signup`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignupResult {
    pub user: User,
    pub org: Org,
    pub api_key: String,
    pub key: ApiKeyInfo,
}

/// Result of `POST /v1/orgs`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateOrgResult {
    pub org: Org,
    pub api_key: String,
    pub key: ApiKeyInfo,
}

/// Result of `POST /v1/keys`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreatedApiKey {
    pub api_key: String,
    pub key: ApiKeyInfo,
}

/// Result of `POST /v1/keys/{id}/rotate`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RotatedApiKey {
    pub rotated_from: String,
    pub key: ApiKeyInfo,
    pub plaintext: String,
}

/// Per-organization reusable sandbox template stored in `sandbox_templates`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxTemplate {
    pub id: String,
    pub org_id: String,
    pub name: String,
    pub description: String,
    pub image: Option<String>,
    pub cpus: u32,
    pub memory_mb: u32,
    pub disk_mb: u32,
    pub timeout_minutes: Option<u32>,
    pub auto_suspend_seconds: Option<u64>,
    pub internet: bool,
    pub allow_hosts: Vec<String>,
    pub blood_browser: bool,
    pub env: BTreeMap<String, String>,
    pub default_ports: Vec<u16>,
    pub created_at: String,
    pub updated_at: String,
}

const fn default_template_cpus() -> u32 {
    1
}

const fn default_template_memory_mb() -> u32 {
    512
}

const fn default_template_disk_mb() -> u32 {
    4_096
}

const fn default_template_internet() -> bool {
    true
}

/// Three-state JSON patch value distinguishing omitted (`Unchanged`), explicit `null` (`Clear`),
/// and a concrete replacement value (`Set(T)`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum PatchField<T> {
    #[default]
    Unchanged,
    Clear,
    Set(T),
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for PatchField<T> {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        match Option::<T>::deserialize(deserializer)? {
            Some(val) => Ok(Self::Set(val)),
            None => Ok(Self::Clear),
        }
    }
}

/// Input for creating a per-org sandbox template via `POST /v1/templates`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateTemplateInput {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub image: Option<String>,
    #[serde(default = "default_template_cpus")]
    pub cpus: u32,
    #[serde(default = "default_template_memory_mb")]
    pub memory_mb: u32,
    #[serde(default = "default_template_disk_mb")]
    pub disk_mb: u32,
    #[serde(default)]
    pub timeout_minutes: Option<u32>,
    #[serde(default)]
    pub auto_suspend_seconds: Option<u64>,
    #[serde(default = "default_template_internet")]
    pub internet: bool,
    #[serde(default)]
    pub allow_hosts: Vec<String>,
    #[serde(default)]
    pub blood_browser: bool,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub default_ports: Vec<u16>,
}

/// Input for partially updating a per-org sandbox template via `PATCH /v1/templates/{id}`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateTemplateInput {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub image: PatchField<String>,
    #[serde(default)]
    pub cpus: Option<u32>,
    #[serde(default)]
    pub memory_mb: Option<u32>,
    #[serde(default)]
    pub disk_mb: Option<u32>,
    #[serde(default)]
    pub timeout_minutes: PatchField<u32>,
    #[serde(default)]
    pub auto_suspend_seconds: PatchField<u64>,
    #[serde(default)]
    pub internet: Option<bool>,
    #[serde(default)]
    pub allow_hosts: Option<Vec<String>>,
    #[serde(default)]
    pub blood_browser: Option<bool>,
    #[serde(default)]
    pub env: Option<BTreeMap<String, String>>,
    #[serde(default)]
    pub default_ports: Option<Vec<u16>>,
}

/// Normalized billable usage entry shared by CSV and JSON usage exports.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageExportEntry {
    pub id: String,
    pub sandbox_id: Option<String>,
    pub metric: String,
    pub quantity: u64,
    pub unit_microdollars: i64,
    pub cost_microdollars: i64,
    pub created_at: String,
}

/// Structured response for `GET /v1/usage/export?format=json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageExport {
    pub org_id: String,
    pub count: usize,
    pub total_cost_microdollars: i64,
    pub entries: Vec<UsageExportEntry>,
}

/// Result of `POST /v1/agent-auth/register`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegisteredAgentClaim {
    pub claim_id: String,
    pub code: String,
    pub poll_token: String,
    pub agent_name: String,
    pub requested_scopes: Vec<String>,
    pub status: ClaimStatus,
    pub claim_url: String,
    pub expires_at: String,
}

/// Result of `POST /v1/agent-auth/claim`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedAgentClaim {
    pub claim_id: String,
    pub code: String,
    pub agent_name: String,
    pub status: ClaimStatus,
    pub org_id: String,
    pub granted_scopes: Vec<String>,
    pub resolved_at: String,
}

/// Result of `GET /v1/agent-auth/poll`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentClaimPollResult {
    pub claim_id: String,
    pub status: ClaimStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub org_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub granted_scopes: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    pub key_already_delivered: bool,
    pub expires_at: String,
}

/// Non-secret metadata for an encrypted organization secret.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrgSecretMeta {
    pub id: String,
    pub org_id: String,
    pub name: String,
    pub allowed_hosts: Vec<String>,
    pub placeholder: String,
    pub created_at: String,
    pub updated_at: String,
}

/// Decrypted host-bound secret returned by internal secret resolution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedOrgSecret {
    pub name: String,
    pub placeholder: String,
    pub allowed_hosts: Vec<String>,
    pub value: String,
}

/// Input for registering a fleet node.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct RegisterNodeInput {
    pub id: String,
    pub region: String,
    pub url: String,
    pub total_cpus: u32,
    pub total_memory_mb: u32,
    pub total_disk_gb: u32,
    #[serde(default)]
    pub used_cpus: u32,
    #[serde(default)]
    pub used_memory_mb: u32,
    #[serde(default)]
    pub used_disk_gb: u32,
    #[serde(default)]
    pub gpu_type: Option<String>,
    #[serde(default)]
    pub gpu_count: u32,
    #[serde(default)]
    pub used_gpus: u32,
    #[serde(default)]
    pub gpu_available: Option<bool>,
    #[serde(default)]
    pub tags: Option<serde_json::Value>,
    #[serde(default)]
    pub snapshots: Vec<String>,
    /// Optional per-node bearer token sent by `smortbox-cloud` when proxying requests to this node.
    #[serde(default, alias = "bearer_token", alias = "token", alias = "node_api_key")]
    pub api_key: Option<String>,
}

/// Operator update payload for `PATCH /v1/nodes/{id}`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateNodeInput {
    #[serde(default)]
    pub status: Option<NodeStatus>,
    #[serde(default)]
    pub region: Option<String>,
    #[serde(default)]
    pub gpu_available: Option<bool>,
    #[serde(default)]
    pub tags: Option<serde_json::Value>,
    #[serde(default)]
    pub org_id: Option<String>,
}

/// Input for updating a fleet node heartbeat.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct HeartbeatNodeInput {
    #[serde(default)]
    pub used_cpus: Option<u32>,
    #[serde(default)]
    pub used_memory_mb: Option<u32>,
    #[serde(default)]
    pub used_disk_gb: Option<u32>,
    #[serde(default)]
    pub used_gpus: Option<u32>,
    #[serde(default)]
    pub snapshots: Option<Vec<String>>,
    #[serde(default)]
    pub status: Option<NodeStatus>,
}

/// Input for scheduling a sandbox onto the fleet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduleSandboxInput {
    pub name: Option<String>,
    pub region: Option<String>,
    pub strict_region: bool,
    pub cpus: u32,
    pub memory_mb: u32,
    pub disk_gb: u32,
    pub gpu_type: Option<String>,
    pub gpu_count: u32,
    pub snapshot_id: Option<String>,
    pub fork_from_sandbox_id: Option<String>,
    pub dry_run: bool,
    pub heartbeat_ttl_secs: i64,
}

/// Result of scheduling (and optionally reserving) a sandbox on a fleet node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduledSandbox {
    pub sandbox_id: String,
    pub org_id: String,
    pub name: String,
    pub node_id: String,
    pub node_url: String,
    pub region: String,
    pub score: i64,
    pub reasons: Vec<String>,
    pub reserved: bool,
    pub created_at: String,
}

/// Metered usage event stored in `usage_events`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UsageEvent {
    pub id: String,
    pub org_id: String,
    pub sandbox_id: Option<String>,
    pub cpus: u32,
    pub memory_mb: u32,
    pub disk_gb: u32,
    pub gpu_type: Option<String>,
    pub gpu_count: u32,
    pub egress_mb: u64,
    pub duration_secs: u64,
    pub cost_microdollars: i64,
    pub cost_usd: f64,
    pub recorded_at: String,
}

/// Credit ledger entry stored in `credit_ledger`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CreditLedgerEntry {
    pub id: String,
    pub org_id: String,
    pub delta_microdollars: i64,
    pub delta_usd: f64,
    pub kind: String,
    pub description: String,
    pub reference_id: Option<String>,
    pub created_at: String,
}

/// Aggregate resource usage metrics for an organization.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UsageTotals {
    pub cpu_seconds: u64,
    pub memory_mb_seconds: u64,
    pub disk_gb_seconds: u64,
    pub gpu_seconds: u64,
    pub egress_mb: u64,
    pub total_cost_microdollars: i64,
    pub total_cost_usd: f64,
}

/// Full usage, quota, and credit balance view returned by `GET /v1/usage`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OrgUsageSummary {
    pub org_id: String,
    pub plan: Plan,
    pub limits: PlanLimits,
    pub credit_balance_microdollars: i64,
    pub credit_balance_usd: f64,
    pub total_machines: u32,
    pub running_machines: u32,
    pub totals: UsageTotals,
    pub recent_usage_events: Vec<UsageEvent>,
    pub recent_ledger: Vec<CreditLedgerEntry>,
}

/// Result of `POST /v1/billing/credits`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CreditGrantResult {
    pub entry: CreditLedgerEntry,
    pub balance_microdollars: i64,
    pub balance_usd: f64,
}

/// Result of an idempotent credit grant keyed by `reference_id` (e.g. Stripe `event.id`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IdempotentCreditResult {
    pub duplicate: bool,
    pub org_id: String,
    pub entry: CreditLedgerEntry,
    pub balance_microdollars: i64,
    pub balance_usd: f64,
}

/// Fleet-wide aggregated snapshot availability across online compute nodes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FleetSnapshotSummary {
    pub id: String,
    pub node_ids: Vec<String>,
    pub regions: Vec<String>,
}

/// Result of `POST /v1/billing/meter`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MeterRecordResult {
    pub event: UsageEvent,
    pub breakdown: UsageCostBreakdown,
    pub balance_microdollars: i64,
    pub balance_usd: f64,
}

/// Non-secret metadata for a configured webhook.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebhookInfo {
    pub id: String,
    pub org_id: String,
    pub url: String,
    pub events: Vec<String>,
    pub created_at: String,
}

/// Result of `POST /v1/orgs/{org}/webhooks` (signing secret returned once).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreatedWebhook {
    pub webhook: WebhookInfo,
    pub signing_secret: String,
}

/// Signed webhook delivery metadata produced by [`Store::sign_for_webhook`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedWebhookDelivery {
    pub webhook_id: String,
    pub url: String,
    pub timestamp: i64,
    pub signature_header: String,
}

/// Decrypted webhook target subscribed to a given event.
#[derive(Debug, Clone)]
pub struct SubscribedWebhook {
    pub webhook_id: String,
    pub org_id: String,
    pub url: String,
    pub signing_secret: String,
}

/// Logged webhook delivery attempt receipt stored in `webhook_deliveries`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebhookDelivery {
    pub id: String,
    pub webhook_id: String,
    pub event: String,
    pub status_code: Option<u16>,
    pub attempts: u32,
    pub ok: bool,
    pub error: Option<String>,
    pub created_at: String,
}

/// Org-scoped indexed sandbox summary returned by `GET /v1/sandboxes`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexedSandbox {
    pub id: String,
    pub sandbox_id: String,
    pub org_id: String,
    pub node_id: String,
    pub region: String,
    pub name: String,
    pub state: String,
    pub cpus: u32,
    pub memory_mb: u32,
    pub disk_gb: u32,
    pub gpu_type: Option<String>,
    pub gpu_count: u32,
    pub created_at: String,
}

/// Input for indexing a live sandbox created or forked on a fleet `smortbox-node`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexSandboxInput {
    pub sandbox_id: String,
    pub org_id: String,
    pub node_id: String,
    pub name: String,
    pub state: String,
    pub cpus: u32,
    pub memory_mb: u32,
    pub disk_gb: u32,
    pub gpu_type: Option<String>,
    pub gpu_count: u32,
}

/// Internal sandbox + owning node routing info used by the live gateway proxy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SandboxRoute {
    pub sandbox: IndexedSandbox,
    pub node: FleetNode,
    pub node_bearer_token: Option<String>,
}

/// Aggregated control-plane inventory counts for Prometheus `/metrics`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreMetricsSnapshot {
    pub orgs_total: u64,
    pub nodes_by_status: BTreeMap<String, u64>,
    pub sandboxes_by_state: BTreeMap<String, u64>,
}

/// Checks whether `granted` scopes authorize the `required` scope string.
///
/// Supports exact matches, full wildcard (`*`), and namespace wildcards (`billing:*`).
#[must_use]
pub fn scopes_allow(granted: &[String], required: &str) -> bool {
    let required_prefix = required.split_once(':').map(|(ns, _)| ns);
    granted.iter().any(|scope| {
        if scope == "*" || scope == required {
            return true;
        }
        if let (Some(granted_ns), Some(req_ns)) = (scope.strip_suffix(":*"), required_prefix) {
            return granted_ns == req_ns;
        }
        false
    })
}

/// Checks that every scope in `requested` is authorized by `caller_scopes`.
#[must_use]
pub fn scopes_are_subset(caller_scopes: &[String], requested: &[String]) -> bool {
    requested.iter().all(|req| {
        if req == "*" {
            caller_scopes.iter().any(|s| s == "*")
        } else {
            scopes_allow(caller_scopes, req)
        }
    })
}

/// Validates a non-empty list of scope strings.
///
/// # Errors
/// Returns [`StoreError::Invalid`] if the list is empty or any scope is malformed.
pub fn validate_scopes(scopes: &[String]) -> Result<(), StoreError> {
    if scopes.is_empty() {
        return Err(StoreError::Invalid {
            code: "invalid_scopes",
            message: "scopes must contain at least one scope".into(),
        });
    }
    for scope in scopes {
        let valid = scope == "*"
            || scope
                .split_once(':')
                .is_some_and(|(ns, action)| is_scope_segment(ns) && (action == "*" || is_scope_segment(action)));
        if !valid {
            return Err(StoreError::Invalid {
                code: "invalid_scopes",
                message: format!("invalid scope '{scope}'"),
            });
        }
    }
    Ok(())
}

fn is_scope_segment(seg: &str) -> bool {
    !seg.is_empty()
        && seg
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

/// Thread-safe handle to the `SQLite` multi-tenant control-plane store.
#[derive(Clone)]
pub struct Store {
    conn: Arc<Mutex<Connection>>,
    master_key: MasterKey,
}

impl Store {
    /// Opens (or creates) a `SQLite` database file and initializes all control-plane tables.
    ///
    /// # Errors
    /// Returns [`StoreError::Sqlite`] if opening or schema setup fails.
    pub fn open(path: impl AsRef<Path>, master_key: MasterKey) -> Result<Self, StoreError> {
        let conn = Connection::open(path)?;
        Self::init(conn, master_key)
    }

    /// Opens an in-memory `SQLite` database for tests or ephemeral sessions.
    ///
    /// # Errors
    /// Returns [`StoreError::Sqlite`] if initialization fails.
    pub fn open_in_memory(master_key: MasterKey) -> Result<Self, StoreError> {
        let conn = Connection::open_in_memory()?;
        Self::init(conn, master_key)
    }

    fn init(conn: Connection, master_key: MasterKey) -> Result<Self, StoreError> {
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA foreign_keys = ON;
             PRAGMA busy_timeout = 5000;",
        )?;
        conn.execute_batch(SCHEMA)?;
        ensure_column(&conn, "nodes", "api_key_enc", "BLOB")?;
        ensure_column(&conn, "nodes", "api_key_nonce", "BLOB")?;
        ensure_column(&conn, "nodes", "gpu_available", "INTEGER NOT NULL DEFAULT 0")?;
        ensure_column(&conn, "nodes", "tags", "TEXT NOT NULL DEFAULT '[]'")?;
        ensure_column(
            &conn,
            "sandboxes_index",
            "last_metered_at",
            "INTEGER NOT NULL DEFAULT 0",
        )?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            master_key,
        })
    }

    /// Returns a reference to the master encryption key backing this store.
    #[must_use]
    pub const fn master_key(&self) -> &MasterKey {
        &self.master_key
    }

    fn lock(&self) -> MutexGuard<'_, Connection> {
        self.conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Creates a new user, personal org, owner membership, initial plan credits, and admin API key.
    ///
    /// # Errors
    /// Returns [`StoreError::Invalid`] for bad inputs or [`StoreError::Conflict`] for duplicate email/slug.
    pub fn signup(
        &self,
        email: &str,
        name: &str,
        org_name: Option<&str>,
        org_slug: Option<&str>,
        plan: Plan,
    ) -> Result<SignupResult, StoreError> {
        let email = email.trim().to_ascii_lowercase();
        let name = name.trim();
        if !email.contains('@') || email.len() < 3 {
            return Err(StoreError::Invalid {
                code: "invalid_email",
                message: "a valid email address is required".into(),
            });
        }
        if name.is_empty() {
            return Err(StoreError::Invalid {
                code: "invalid_name",
                message: "name must not be empty".into(),
            });
        }

        let user_id = generate_id("usr")?;
        let org_id = generate_id("org")?;
        let resolved_org_name = org_name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map_or_else(|| format!("{name}'s Org"), str::to_owned);
        let slug = resolve_slug(org_slug, &resolved_org_name, &org_id)?;
        let now = now_unix();

        let mut conn = self.lock();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;

        tx.execute(
            "INSERT INTO users(id, email, name, created_at) VALUES (?1, ?2, ?3, ?4)",
            params![user_id, email, name, now],
        )
        .map_err(|err| map_unique_err(err, "email_exists", "a user with that email already exists"))?;

        let org = insert_org_tx(&tx, &org_id, &slug, &resolved_org_name, plan, now)?;

        tx.execute(
            "INSERT INTO memberships(user_id, org_id, role, created_at) VALUES (?1, ?2, ?3, ?4)",
            params![user_id, org_id, MemberRole::Owner.as_str(), now],
        )?;

        let scopes = vec!["*".to_owned()];
        let created_key =
            insert_api_key_tx(&tx, &org_id, Some(&user_id), "default-admin", &scopes, None, now)?;

        tx.commit()?;

        Ok(SignupResult {
            user: User {
                id: user_id,
                email,
                name: name.to_owned(),
                created_at: format_rfc3339(now),
            },
            org,
            api_key: created_key.api_key,
            key: created_key.key,
        })
    }

    /// Creates a new organization, seeds plan credits, links `owner_user_id` if present,
    /// and mints an initial admin API key for the new organization.
    ///
    /// # Errors
    /// Returns [`StoreError::Invalid`] or [`StoreError::Conflict`].
    pub fn create_org(
        &self,
        owner_user_id: Option<&str>,
        name: &str,
        slug: Option<&str>,
        plan: Plan,
    ) -> Result<CreateOrgResult, StoreError> {
        let name = name.trim();
        if name.is_empty() {
            return Err(StoreError::Invalid {
                code: "invalid_org_name",
                message: "organization name must not be empty".into(),
            });
        }
        let org_id = generate_id("org")?;
        let resolved_slug = resolve_slug(slug, name, &org_id)?;
        let now = now_unix();

        let mut conn = self.lock();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;

        let org = insert_org_tx(&tx, &org_id, &resolved_slug, name, plan, now)?;
        if let Some(uid) = owner_user_id {
            tx.execute(
                "INSERT INTO memberships(user_id, org_id, role, created_at) VALUES (?1, ?2, ?3, ?4)",
                params![uid, org_id, MemberRole::Owner.as_str(), now],
            )?;
        }

        let scopes = vec!["*".to_owned()];
        let created_key =
            insert_api_key_tx(&tx, &org_id, owner_user_id, "org-admin", &scopes, None, now)?;
        tx.commit()?;

        Ok(CreateOrgResult {
            org,
            api_key: created_key.api_key,
            key: created_key.key,
        })
    }

    /// Lists organizations accessible to a user (or the current key's org if userless).
    ///
    /// # Errors
    /// Returns [`StoreError::Sqlite`] on query failure.
    pub fn list_orgs(
        &self,
        user_id: Option<&str>,
        current_org_id: &str,
    ) -> Result<Vec<OrgSummary>, StoreError> {
        let conn = self.lock();
        if let Some(uid) = user_id {
            let mut stmt = conn.prepare(
                "SELECT o.id, o.slug, o.name, o.plan, o.created_at, m.role
                 FROM orgs o
                 JOIN memberships m ON m.org_id = o.id
                 WHERE m.user_id = ?1
                 ORDER BY o.created_at ASC",
            )?;
            let rows = stmt.query_map(params![uid], row_to_org_summary)?;
            let mut out = Vec::new();
            for item in rows {
                out.push(item?);
            }
            return Ok(out);
        }

        let org = get_org_by_id_or_slug(&conn, current_org_id)?;
        Ok(vec![OrgSummary {
            org,
            role: MemberRole::Member,
        }])
    }

    /// Resolves an organization by either its `id` or `slug`.
    ///
    /// # Errors
    /// Returns [`StoreError::NotFound`] if no matching organization exists.
    pub fn resolve_org(&self, id_or_slug: &str) -> Result<Org, StoreError> {
        let conn = self.lock();
        get_org_by_id_or_slug(&conn, id_or_slug)
    }

    /// Authenticates a raw `sbk_...` API key, enforcing expiration and revocation.
    ///
    /// # Errors
    /// Returns [`StoreError::Unauthorized`] if the key is unknown, revoked, or expired.
    pub fn authenticate_api_key(&self, raw_key: &str) -> Result<AuthenticatedKey, StoreError> {
        struct AuthRow {
            key_id: String,
            org_id: String,
            user_id: Option<String>,
            scopes_json: String,
            expires_at: Option<i64>,
            revoked_at: Option<i64>,
        }

        let key_hash = sha256_hex(raw_key.as_bytes());
        let now = now_unix();
        let conn = self.lock();
        let row = conn
            .query_row(
                "SELECT id, org_id, user_id, scopes, expires_at, revoked_at
                 FROM api_keys
                 WHERE key_hash = ?1",
                params![key_hash],
                |r| {
                    Ok(AuthRow {
                        key_id: r.get(0)?,
                        org_id: r.get(1)?,
                        user_id: r.get(2)?,
                        scopes_json: r.get(3)?,
                        expires_at: r.get(4)?,
                        revoked_at: r.get(5)?,
                    })
                },
            )
            .optional()?;

        let Some(row) = row else {
            return Err(StoreError::Unauthorized {
                code: "invalid_api_key",
                message: "the provided API key is invalid".into(),
            });
        };

        if row.revoked_at.is_some() {
            return Err(StoreError::Unauthorized {
                code: "api_key_revoked",
                message: "the provided API key has been revoked".into(),
            });
        }

        if let Some(exp) = row.expires_at
            && now >= exp
        {
            return Err(StoreError::Unauthorized {
                code: "api_key_expired",
                message: "the provided API key has expired".into(),
            });
        }

        let scopes: Vec<String> = serde_json::from_str(&row.scopes_json).map_err(|err| {
            rusqlite::Error::FromSqlConversionFailure(3, Type::Text, err.into())
        })?;

        let _ = conn.execute(
            "UPDATE api_keys SET last_used_at = ?1 WHERE id = ?2",
            params![now, row.key_id],
        );

        Ok(AuthenticatedKey {
            key_id: row.key_id,
            org_id: row.org_id,
            user_id: row.user_id,
            scopes,
        })
    }

    /// Creates a scoped API key inside `org_id`.
    ///
    /// # Errors
    /// Returns [`StoreError::Invalid`] if `name` or `scopes` are invalid.
    pub fn create_api_key(
        &self,
        org_id: &str,
        user_id: Option<&str>,
        name: &str,
        scopes: &[String],
        expires_in_seconds: Option<u64>,
    ) -> Result<CreatedApiKey, StoreError> {
        let name = name.trim();
        if name.is_empty() {
            return Err(StoreError::Invalid {
                code: "invalid_key_name",
                message: "API key name must not be empty".into(),
            });
        }
        validate_scopes(scopes)?;

        let now = now_unix();
        let expires_at = expires_in_seconds
            .map(|secs| {
                let delta = i64::try_from(secs).map_err(|_| StoreError::Invalid {
                    code: "invalid_expiration",
                    message: "expires_in_seconds is too large".into(),
                })?;
                if delta <= 0 {
                    return Err(StoreError::Invalid {
                        code: "invalid_expiration",
                        message: "expires_in_seconds must be positive".into(),
                    });
                }
                Ok(now.saturating_add(delta))
            })
            .transpose()?;

        let mut conn = self.lock();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let created = insert_api_key_tx(&tx, org_id, user_id, name, scopes, expires_at, now)?;
        tx.commit()?;
        Ok(created)
    }

    /// Lists all API keys belonging to `org_id` (metadata only, never hashes or raw keys).
    ///
    /// # Errors
    /// Returns [`StoreError::Sqlite`] on query failure.
    pub fn list_api_keys(&self, org_id: &str) -> Result<Vec<ApiKeyInfo>, StoreError> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT id, org_id, user_id, name, prefix, scopes, created_at, expires_at, revoked_at, last_used_at
             FROM api_keys
             WHERE org_id = ?1
             ORDER BY created_at DESC",
        )?;
        let rows = stmt.query_map(params![org_id], row_to_api_key_info)?;
        let mut out = Vec::new();
        for item in rows {
            out.push(item?);
        }
        Ok(out)
    }

    /// Revokes an API key strictly within `org_id`.
    ///
    /// # Errors
    /// Returns [`StoreError::NotFound`] if the key does not exist in `org_id`.
    pub fn revoke_api_key(&self, org_id: &str, key_id: &str) -> Result<ApiKeyInfo, StoreError> {
        let now = now_unix();
        let conn = self.lock();
        let updated = conn.execute(
            "UPDATE api_keys
             SET revoked_at = COALESCE(revoked_at, ?1)
             WHERE id = ?2 AND org_id = ?3",
            params![now, key_id, org_id],
        )?;
        if updated == 0 {
            return Err(StoreError::NotFound(format!(
                "API key '{key_id}' not found in organization"
            )));
        }
        let info = conn.query_row(
            "SELECT id, org_id, user_id, name, prefix, scopes, created_at, expires_at, revoked_at, last_used_at
             FROM api_keys
             WHERE id = ?1 AND org_id = ?2",
            params![key_id, org_id],
            row_to_api_key_info,
        )?;
        Ok(info)
    }

    /// Atomically revokes an active API key in `org_id` and mints a fresh `sbk_...` key
    /// inheriting the exact `name`, `scopes`, `user_id`, `expires_at`, and `org_id`/`workspace_id`.
    ///
    /// # Errors
    /// Returns [`StoreError::NotFound`] if the key is missing or belongs to another org,
    /// [`StoreError::Conflict`] if already revoked or expired, or [`StoreError::Forbidden`]
    /// if the target key's scopes exceed `caller_scopes`.
    pub fn rotate_api_key(
        &self,
        org_id: &str,
        key_id: &str,
        caller_scopes: &[String],
    ) -> Result<RotatedApiKey, StoreError> {
        struct ExistingKey {
            user_id: Option<String>,
            name: String,
            scopes_json: String,
            expires_at: Option<i64>,
            revoked_at: Option<i64>,
        }

        let now = now_unix();
        let mut conn = self.lock();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let existing: Option<ExistingKey> = tx
            .query_row(
                "SELECT user_id, name, scopes, expires_at, revoked_at
                 FROM api_keys
                 WHERE id = ?1 AND org_id = ?2",
                params![key_id, org_id],
                |r| {
                    Ok(ExistingKey {
                        user_id: r.get(0)?,
                        name: r.get(1)?,
                        scopes_json: r.get(2)?,
                        expires_at: r.get(3)?,
                        revoked_at: r.get(4)?,
                    })
                },
            )
            .optional()?;

        let Some(existing) = existing else {
            return Err(StoreError::NotFound(format!(
                "API key '{key_id}' not found in organization"
            )));
        };

        if existing.revoked_at.is_some() {
            return Err(StoreError::Conflict {
                code: "api_key_revoked",
                message: format!("API key '{key_id}' is already revoked and cannot be rotated"),
            });
        }

        if let Some(exp) = existing.expires_at
            && now >= exp
        {
            return Err(StoreError::Conflict {
                code: "api_key_expired",
                message: format!("API key '{key_id}' has expired and cannot be rotated"),
            });
        }

        let scopes: Vec<String> = serde_json::from_str(&existing.scopes_json).map_err(|err| {
            rusqlite::Error::FromSqlConversionFailure(2, Type::Text, err.into())
        })?;
        if !scopes_are_subset(caller_scopes, &scopes) {
            return Err(StoreError::Forbidden {
                code: "scope_escalation",
                message: "cannot rotate an API key whose scopes exceed the caller's own scopes"
                    .into(),
            });
        }

        tx.execute(
            "UPDATE api_keys SET revoked_at = ?1 WHERE id = ?2 AND org_id = ?3",
            params![now, key_id, org_id],
        )?;

        let created = insert_api_key_tx(
            &tx,
            org_id,
            existing.user_id.as_deref(),
            &existing.name,
            &scopes,
            existing.expires_at,
            now,
        )?;
        tx.commit()?;

        Ok(RotatedApiKey {
            rotated_from: key_id.to_owned(),
            key: created.key,
            plaintext: created.api_key,
        })
    }

    // ---------- Per-Org Sandbox Templates ----------

    /// Creates a reusable sandbox template scoped strictly to `org_id`.
    ///
    /// # Errors
    /// Returns [`StoreError::Invalid`] if fields are invalid, or [`StoreError::Conflict`]
    /// if a template with the same `name` already exists in `org_id`.
    pub fn create_template(
        &self,
        org_id: &str,
        input: &CreateTemplateInput,
    ) -> Result<SandboxTemplate, StoreError> {
        let name = validate_template_name(&input.name)?;
        validate_template_resources(input.cpus, input.memory_mb, input.disk_mb, input.timeout_minutes)?;
        let image = normalize_optional_str(input.image.as_deref());
        let id = generate_id("tpl")?;
        let allow_hosts_json = to_json(&input.allow_hosts)?;
        let env_json = to_json(&input.env)?;
        let default_ports_json = to_json(&input.default_ports)?;
        let now = now_unix();
        let auto_suspend_i64 = input
            .auto_suspend_seconds
            .map(|s| i64::try_from(s).unwrap_or(i64::MAX));

        let conn = self.lock();
        conn.execute(
            "INSERT INTO sandbox_templates(
                id, org_id, name, description, image, cpus, memory_mb, disk_mb,
                timeout_minutes, auto_suspend_seconds, internet, allow_hosts_json,
                blood_browser, env_json, default_ports_json, created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?16)",
            params![
                id,
                org_id,
                name,
                input.description.trim(),
                image,
                input.cpus,
                input.memory_mb,
                input.disk_mb,
                input.timeout_minutes,
                auto_suspend_i64,
                i64::from(input.internet),
                allow_hosts_json,
                i64::from(input.blood_browser),
                env_json,
                default_ports_json,
                now,
            ],
        )
        .map_err(|err| {
            map_unique_err(
                err,
                "template_name_exists",
                "a sandbox template with that name already exists in this organization",
            )
        })?;

        get_template_by_id_conn(&conn, org_id, &id)
    }

    /// Lists all sandbox templates belonging strictly to `org_id`.
    ///
    /// # Errors
    /// Returns [`StoreError::Sqlite`] on query failure.
    pub fn list_templates(&self, org_id: &str) -> Result<Vec<SandboxTemplate>, StoreError> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT id, org_id, name, description, image, cpus, memory_mb, disk_mb,
                    timeout_minutes, auto_suspend_seconds, internet, allow_hosts_json,
                    blood_browser, env_json, default_ports_json, created_at, updated_at
             FROM sandbox_templates
             WHERE org_id = ?1
             ORDER BY name ASC",
        )?;
        let rows = stmt.query_map(params![org_id], row_to_sandbox_template)?;
        let mut out = Vec::new();
        for item in rows {
            out.push(item?);
        }
        Ok(out)
    }

    /// Retrieves a single sandbox template strictly within `org_id` by its `tpl_...` ID.
    ///
    /// # Errors
    /// Returns [`StoreError::NotFound`] if the template does not exist in `org_id`.
    pub fn get_template(
        &self,
        org_id: &str,
        template_id: &str,
    ) -> Result<SandboxTemplate, StoreError> {
        let conn = self.lock();
        get_template_by_id_conn(&conn, org_id, template_id)
    }

    /// Retrieves a single sandbox template strictly within `org_id` by name or `tpl_...` ID.
    ///
    /// # Errors
    /// Returns [`StoreError::NotFound`] if no matching template belongs to `org_id`.
    pub fn get_template_by_name_or_id(
        &self,
        org_id: &str,
        selector: &str,
    ) -> Result<SandboxTemplate, StoreError> {
        let trimmed = selector.trim();
        let conn = self.lock();
        let found: Option<SandboxTemplate> = conn
            .query_row(
                "SELECT id, org_id, name, description, image, cpus, memory_mb, disk_mb,
                        timeout_minutes, auto_suspend_seconds, internet, allow_hosts_json,
                        blood_browser, env_json, default_ports_json, created_at, updated_at
                 FROM sandbox_templates
                 WHERE org_id = ?1 AND (id = ?2 OR name = ?2)",
                params![org_id, trimmed],
                row_to_sandbox_template,
            )
            .optional()?;
        found.ok_or_else(|| {
            StoreError::NotFound(format!("sandbox template '{trimmed}' not found"))
        })
    }

    /// Updates mutable fields on an existing org sandbox template.
    ///
    /// # Errors
    /// Returns [`StoreError::NotFound`], [`StoreError::Invalid`], or [`StoreError::Conflict`].
    pub fn update_template(
        &self,
        org_id: &str,
        template_id: &str,
        input: &UpdateTemplateInput,
    ) -> Result<SandboxTemplate, StoreError> {
        let conn = self.lock();
        let existing = get_template_by_id_conn(&conn, org_id, template_id)?;

        let name = match input.name.as_deref() {
            Some(raw) => validate_template_name(raw)?.to_owned(),
            None => existing.name,
        };
        let description = input
            .description
            .as_deref()
            .map_or(existing.description, |d| d.trim().to_owned());
        let image = match &input.image {
            PatchField::Unchanged => existing.image,
            PatchField::Clear => None,
            PatchField::Set(val) => normalize_optional_str(Some(val.as_str())),
        };
        let cpus = input.cpus.unwrap_or(existing.cpus);
        let memory_mb = input.memory_mb.unwrap_or(existing.memory_mb);
        let disk_mb = input.disk_mb.unwrap_or(existing.disk_mb);
        let timeout_minutes = match input.timeout_minutes {
            PatchField::Unchanged => existing.timeout_minutes,
            PatchField::Clear => None,
            PatchField::Set(val) => Some(val),
        };
        let auto_suspend_seconds = match input.auto_suspend_seconds {
            PatchField::Unchanged => existing.auto_suspend_seconds,
            PatchField::Clear => None,
            PatchField::Set(val) => Some(val),
        };
        validate_template_resources(cpus, memory_mb, disk_mb, timeout_minutes)?;

        let internet = input.internet.unwrap_or(existing.internet);
        let allow_hosts = input.allow_hosts.as_ref().unwrap_or(&existing.allow_hosts);
        let blood_browser = input.blood_browser.unwrap_or(existing.blood_browser);
        let env = input.env.as_ref().unwrap_or(&existing.env);
        let default_ports = input.default_ports.as_ref().unwrap_or(&existing.default_ports);

        let allow_hosts_json = to_json(allow_hosts)?;
        let env_json = to_json(env)?;
        let default_ports_json = to_json(default_ports)?;
        let auto_suspend_i64 = auto_suspend_seconds.map(|s| i64::try_from(s).unwrap_or(i64::MAX));
        let now = now_unix();

        conn.execute(
            "UPDATE sandbox_templates
             SET name = ?1,
                 description = ?2,
                 image = ?3,
                 cpus = ?4,
                 memory_mb = ?5,
                 disk_mb = ?6,
                 timeout_minutes = ?7,
                 auto_suspend_seconds = ?8,
                 internet = ?9,
                 allow_hosts_json = ?10,
                 blood_browser = ?11,
                 env_json = ?12,
                 default_ports_json = ?13,
                 updated_at = ?14
             WHERE id = ?15 AND org_id = ?16",
            params![
                name,
                description,
                image,
                cpus,
                memory_mb,
                disk_mb,
                timeout_minutes,
                auto_suspend_i64,
                i64::from(internet),
                allow_hosts_json,
                i64::from(blood_browser),
                env_json,
                default_ports_json,
                now,
                template_id,
                org_id,
            ],
        )
        .map_err(|err| {
            map_unique_err(
                err,
                "template_name_exists",
                "a sandbox template with that name already exists in this organization",
            )
        })?;

        get_template_by_id_conn(&conn, org_id, template_id)
    }

    /// Deletes a sandbox template strictly within `org_id`, returning the deleted template metadata.
    ///
    /// # Errors
    /// Returns [`StoreError::NotFound`] if the template does not belong to `org_id`.
    pub fn delete_template(
        &self,
        org_id: &str,
        template_id: &str,
    ) -> Result<SandboxTemplate, StoreError> {
        let conn = self.lock();
        let existing = get_template_by_id_conn(&conn, org_id, template_id)?;
        conn.execute(
            "DELETE FROM sandbox_templates WHERE id = ?1 AND org_id = ?2",
            params![template_id, org_id],
        )?;
        Ok(existing)
    }

    /// Starts an unauthenticated agent self-signup claim flow, issuing a claim code and poll token.
    ///
    /// # Errors
    /// Returns [`StoreError::Invalid`] if `agent_name` or `requested_scopes` are invalid.
    pub fn register_agent_claim(
        &self,
        agent_name: &str,
        requested_scopes: &[String],
        ttl_secs: i64,
    ) -> Result<RegisteredAgentClaim, StoreError> {
        let agent_name = agent_name.trim();
        if agent_name.is_empty() {
            return Err(StoreError::Invalid {
                code: "invalid_agent_name",
                message: "agent_name must not be empty".into(),
            });
        }
        validate_scopes(requested_scopes)?;

        let claim_id = generate_id("clm")?;
        let code = generate_claim_code()?;
        let poll_token = generate_poll_token()?;
        let poll_token_hash = sha256_hex(poll_token.as_bytes());
        let scopes_json = to_json(requested_scopes)?;
        let now = now_unix();
        let expires_at = now.saturating_add(ttl_secs.max(60));

        let conn = self.lock();
        conn.execute(
            "INSERT INTO agent_claims(
                id, code, poll_token_hash, agent_name, requested_scopes, status, created_at, expires_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                claim_id,
                code,
                poll_token_hash,
                agent_name,
                scopes_json,
                ClaimStatus::Pending.as_str(),
                now,
                expires_at,
            ],
        )?;

        Ok(RegisteredAgentClaim {
            claim_id,
            claim_url: format!("https://cloud.smortbox.dev/claim/{code}"),
            code,
            poll_token,
            agent_name: agent_name.to_owned(),
            requested_scopes: requested_scopes.to_vec(),
            status: ClaimStatus::Pending,
            expires_at: format_rfc3339(expires_at),
        })
    }

    /// Approves or denies a pending agent claim on behalf of an authenticated human/admin.
    ///
    /// On approval, mints a scoped `sbk_...` key for `org_id` and encrypts it with `AES-256-GCM`
    /// for one-time retrieval via [`Store::poll_agent_claim`].
    ///
    /// # Errors
    /// Returns [`StoreError::NotFound`] if the code doesn't exist, or [`StoreError::Conflict`]
    /// if the claim is already resolved or expired.
    pub fn resolve_agent_claim(
        &self,
        code: &str,
        org_id: &str,
        approver_user_id: Option<&str>,
        approve: bool,
        narrowed_scopes: Option<&[String]>,
    ) -> Result<ResolvedAgentClaim, StoreError> {
        let code = code.trim().to_ascii_uppercase();
        if let Some(scopes) = narrowed_scopes {
            validate_scopes(scopes)?;
        }

        let now = now_unix();
        let mut conn = self.lock();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let pending = load_pending_claim_tx(&tx, &code, now)?;

        let (final_status, granted_scopes) = if approve {
            let granted = narrowed_scopes.map_or_else(
                || pending.requested_scopes.clone(),
                <[String]>::to_vec,
            );
            approve_claim_tx(
                &tx,
                &self.master_key,
                &pending,
                org_id,
                approver_user_id,
                &granted,
                now,
            )?;
            (ClaimStatus::Approved, granted)
        } else {
            tx.execute(
                "UPDATE agent_claims
                 SET status = ?1, org_id = ?2, approved_by_user_id = ?3,
                     granted_scopes = '[]', resolved_at = ?4
                 WHERE id = ?5",
                params![
                    ClaimStatus::Denied.as_str(),
                    org_id,
                    approver_user_id,
                    now,
                    pending.claim_id,
                ],
            )?;
            (ClaimStatus::Denied, Vec::new())
        };

        tx.commit()?;

        Ok(ResolvedAgentClaim {
            claim_id: pending.claim_id,
            code,
            agent_name: pending.agent_name,
            status: final_status,
            org_id: org_id.to_owned(),
            granted_scopes,
            resolved_at: format_rfc3339(now),
        })
    }

    /// Polls an agent claim using its secret `poll_token`.
    ///
    /// When approved, decrypts and returns the `sbk_...` key **at most once**, atomically
    /// clearing the encrypted key material from `SQLite`.
    ///
    /// # Errors
    /// Returns [`StoreError::Unauthorized`] if the poll token does not match any claim.
    pub fn poll_agent_claim(&self, poll_token: &str) -> Result<AgentClaimPollResult, StoreError> {
        let hash = sha256_hex(poll_token.as_bytes());
        let mut conn = self.lock();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;

        #[allow(clippy::type_complexity)]
        let row: Option<(
            String,
            String,
            Option<String>,
            Option<String>,
            Option<Vec<u8>>,
            Option<Vec<u8>>,
            i64,
            i64,
        )> = tx
            .query_row(
                "SELECT id, status, org_id, granted_scopes, issued_key_encrypted, issued_key_nonce, key_delivered, expires_at
                 FROM agent_claims
                 WHERE poll_token_hash = ?1",
                params![hash],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                        r.get(6)?,
                        r.get(7)?,
                    ))
                },
            )
            .optional()?;

        let Some((
            claim_id,
            status_str,
            org_id,
            granted_json,
            ciphertext,
            nonce,
            delivered_flag,
            expires_at,
        )) = row
        else {
            return Err(StoreError::Unauthorized {
                code: "invalid_poll_token",
                message: "invalid or unknown poll token".into(),
            });
        };

        let status = ClaimStatus::from_str(&status_str).map_err(|_| StoreError::Conflict {
            code: "invalid_claim_state",
            message: "claim is in an invalid state".into(),
        })?;
        let granted_scopes: Option<Vec<String>> = granted_json
            .map(|j| {
                serde_json::from_str(&j).map_err(|err| {
                    rusqlite::Error::FromSqlConversionFailure(3, Type::Text, err.into())
                })
            })
            .transpose()?;

        let mut api_key = None;
        let key_already_delivered = delivered_flag != 0;

        if status == ClaimStatus::Approved
            && !key_already_delivered
            && let (Some(ct), Some(nc)) = (ciphertext, nonce)
        {
            let aad = claim_aad(&claim_id);
            let plaintext = decrypt_with_aad(
                &self.master_key,
                &EncryptedBlob {
                    ciphertext: ct,
                    nonce: nc,
                },
                aad.as_bytes(),
            )?;
            let raw_key = String::from_utf8(plaintext).map_err(|_| CryptoError::DecryptFailed)?;
            tx.execute(
                "UPDATE agent_claims
                 SET key_delivered = 1, issued_key_encrypted = NULL, issued_key_nonce = NULL
                 WHERE id = ?1",
                params![claim_id],
            )?;
            api_key = Some(raw_key);
        }

        tx.commit()?;

        Ok(AgentClaimPollResult {
            claim_id,
            status,
            org_id,
            granted_scopes,
            api_key,
            key_already_delivered,
            expires_at: format_rfc3339(expires_at),
        })
    }

    /// Creates an encrypted organization secret bound to `allowed_hosts`, returning its `sbsec_...` placeholder.
    ///
    /// # Errors
    /// Returns [`StoreError::Invalid`] or [`StoreError::Conflict`] if the name already exists.
    pub fn create_org_secret(
        &self,
        org_id: &str,
        name: &str,
        value: &str,
        allowed_hosts: &[String],
    ) -> Result<OrgSecretMeta, StoreError> {
        let name = name.trim();
        if name.is_empty()
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        {
            return Err(StoreError::Invalid {
                code: "invalid_secret_name",
                message: "secret name must contain only letters, digits, underscores, or hyphens"
                    .into(),
            });
        }
        if value.is_empty() {
            return Err(StoreError::Invalid {
                code: "invalid_secret_value",
                message: "secret value must not be empty".into(),
            });
        }
        if allowed_hosts.is_empty() || allowed_hosts.iter().any(|h| h.trim().is_empty()) {
            return Err(StoreError::Invalid {
                code: "invalid_allowed_hosts",
                message: "allowed_hosts must contain at least one non-empty host pattern".into(),
            });
        }

        let id = generate_id("sec")?;
        let placeholder = generate_secret_placeholder()?;
        let aad = secret_aad(org_id, name);
        let encrypted = encrypt_with_aad(&self.master_key, value.as_bytes(), aad.as_bytes())?;
        let hosts_json = to_json(allowed_hosts)?;
        let now = now_unix();

        let conn = self.lock();
        conn.execute(
            "INSERT INTO org_secrets(
                id, org_id, name, allowed_hosts, placeholder, ciphertext, nonce, created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(org_id, name) DO UPDATE SET
                allowed_hosts = excluded.allowed_hosts,
                ciphertext = excluded.ciphertext,
                nonce = excluded.nonce,
                updated_at = excluded.updated_at",
            params![
                id,
                org_id,
                name,
                hosts_json,
                placeholder,
                encrypted.ciphertext,
                encrypted.nonce,
                now,
                now,
            ],
        )?;

        let meta = conn.query_row(
            "SELECT id, org_id, name, allowed_hosts, placeholder, created_at, updated_at
             FROM org_secrets
             WHERE org_id = ?1 AND name = ?2",
            params![org_id, name],
            row_to_org_secret_meta,
        )?;
        Ok(meta)
    }

    /// Lists secret metadata for `org_id` (never returning secret plaintext).
    ///
    /// # Errors
    /// Returns [`StoreError::Sqlite`] on query failure.
    pub fn list_org_secrets(&self, org_id: &str) -> Result<Vec<OrgSecretMeta>, StoreError> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT id, org_id, name, allowed_hosts, placeholder, created_at, updated_at
             FROM org_secrets
             WHERE org_id = ?1
             ORDER BY name ASC",
        )?;
        let rows = stmt.query_map(params![org_id], row_to_org_secret_meta)?;
        let mut out = Vec::new();
        for item in rows {
            out.push(item?);
        }
        Ok(out)
    }

    /// Deletes an organization secret by either its `id` or `name`.
    ///
    /// # Errors
    /// Returns [`StoreError::NotFound`] if no matching secret exists in `org_id`.
    pub fn delete_org_secret(&self, org_id: &str, id_or_name: &str) -> Result<String, StoreError> {
        let conn = self.lock();
        let id: Option<String> = conn
            .query_row(
                "SELECT id FROM org_secrets WHERE org_id = ?1 AND (id = ?2 OR name = ?2)",
                params![org_id, id_or_name],
                |r| r.get(0),
            )
            .optional()?;
        let Some(secret_id) = id else {
            return Err(StoreError::NotFound(format!(
                "secret '{id_or_name}' not found in organization"
            )));
        };
        conn.execute(
            "DELETE FROM org_secrets WHERE id = ?1 AND org_id = ?2",
            params![secret_id, org_id],
        )?;
        Ok(secret_id)
    }

    /// Decrypts host-bound secrets for an organization (intended for `smortbox-node` outbound proxy lookup).
    ///
    /// If `placeholders` or `names` are provided, only matching secrets are returned.
    ///
    /// # Errors
    /// Returns [`StoreError::Crypto`] if decryption fails, or [`StoreError::Sqlite`] on DB error.
    pub fn resolve_org_secrets(
        &self,
        org_id: &str,
        placeholders: Option<&[String]>,
        names: Option<&[String]>,
    ) -> Result<Vec<ResolvedOrgSecret>, StoreError> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT name, allowed_hosts, placeholder, ciphertext, nonce
             FROM org_secrets
             WHERE org_id = ?1
             ORDER BY name ASC",
        )?;
        let rows = stmt.query_map(params![org_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                from_json::<Vec<String>>(r, 1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Vec<u8>>(3)?,
                r.get::<_, Vec<u8>>(4)?,
            ))
        })?;

        let filter_by_placeholder = placeholders.is_some_and(|list| !list.is_empty());
        let filter_by_name = names.is_some_and(|list| !list.is_empty());

        let mut out = Vec::new();
        for row in rows {
            let (name, allowed_hosts, placeholder, ciphertext, nonce) = row?;
            if filter_by_placeholder || filter_by_name {
                let p_match = placeholders.is_some_and(|list| list.contains(&placeholder));
                let n_match = names.is_some_and(|list| list.contains(&name));
                if !p_match && !n_match {
                    continue;
                }
            }
            let aad = secret_aad(org_id, &name);
            let plaintext = decrypt_with_aad(
                &self.master_key,
                &EncryptedBlob { ciphertext, nonce },
                aad.as_bytes(),
            )?;
            let value = String::from_utf8(plaintext).map_err(|_| CryptoError::DecryptFailed)?;
            out.push(ResolvedOrgSecret {
                name,
                placeholder,
                allowed_hosts,
                value,
            });
        }
        Ok(out)
    }

    /// Registers or refreshes a `smortbox-node` host in the fleet registry.
    ///
    /// # Errors
    /// Returns [`StoreError::Invalid`] if required fields are invalid.
    pub fn register_node(&self, input: &RegisterNodeInput) -> Result<FleetNode, StoreError> {
        let id = input.id.trim();
        let region = input.region.trim();
        let url = input.url.trim();
        if id.is_empty() || region.is_empty() || url.is_empty() {
            return Err(StoreError::Invalid {
                code: "invalid_node",
                message: "node id, region, and url must not be empty".into(),
            });
        }
        if input.total_cpus == 0 || input.total_memory_mb == 0 || input.total_disk_gb == 0 {
            return Err(StoreError::Invalid {
                code: "invalid_capacity",
                message: "node total_cpus, total_memory_mb, and total_disk_gb must be positive"
                    .into(),
            });
        }

        let now = now_unix();
        let snapshots_json = to_json(&input.snapshots)?;
        let gpu_type = input
            .gpu_type
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let gpu_available = input
            .gpu_available
            .unwrap_or(input.gpu_count > 0 || gpu_type.is_some());
        let tags_val = input
            .tags
            .clone()
            .unwrap_or_else(|| serde_json::Value::Array(Vec::new()));
        validate_node_tags(&tags_val)?;
        let tags_json = to_json(&tags_val)?;
        let encrypted_key = input
            .api_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|token| {
                let aad = node_api_key_aad(id);
                encrypt_with_aad(&self.master_key, token.as_bytes(), aad.as_bytes())
            })
            .transpose()?;
        let api_key_enc = encrypted_key.as_ref().map(|b| b.ciphertext.clone());
        let api_key_nonce = encrypted_key.as_ref().map(|b| b.nonce.clone());

        let conn = self.lock();
        conn.execute(
            "INSERT INTO nodes(
                id, region, url, total_cpus, used_cpus, total_memory_mb, used_memory_mb,
                total_disk_gb, used_disk_gb, gpu_type, gpu_count, used_gpus, gpu_available,
                tags, snapshots, status, last_heartbeat, created_at, api_key_enc, api_key_nonce
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, 'online', ?16, ?16, ?17, ?18)
             ON CONFLICT(id) DO UPDATE SET
                region = excluded.region,
                url = excluded.url,
                total_cpus = excluded.total_cpus,
                used_cpus = excluded.used_cpus,
                total_memory_mb = excluded.total_memory_mb,
                used_memory_mb = excluded.used_memory_mb,
                total_disk_gb = excluded.total_disk_gb,
                used_disk_gb = excluded.used_disk_gb,
                gpu_type = excluded.gpu_type,
                gpu_count = excluded.gpu_count,
                used_gpus = excluded.used_gpus,
                gpu_available = excluded.gpu_available,
                tags = excluded.tags,
                snapshots = excluded.snapshots,
                status = 'online',
                last_heartbeat = excluded.last_heartbeat,
                api_key_enc = COALESCE(excluded.api_key_enc, nodes.api_key_enc),
                api_key_nonce = COALESCE(excluded.api_key_nonce, nodes.api_key_nonce)",
            params![
                id,
                region,
                url,
                input.total_cpus,
                input.used_cpus,
                input.total_memory_mb,
                input.used_memory_mb,
                input.total_disk_gb,
                input.used_disk_gb,
                gpu_type,
                input.gpu_count,
                input.used_gpus,
                i64::from(gpu_available),
                tags_json,
                snapshots_json,
                now,
                api_key_enc,
                api_key_nonce,
            ],
        )?;

        get_node_by_id(&conn, id)
    }

    /// Operator update for a fleet node's `status`, `region`, `gpu_available`, and `tags`.
    ///
    /// # Errors
    /// Returns [`StoreError::NotFound`] if the node is unknown or [`StoreError::Invalid`]
    /// if `region` is empty or `tags` is neither a JSON array nor object.
    pub fn update_node(
        &self,
        node_id: &str,
        input: &UpdateNodeInput,
    ) -> Result<FleetNode, StoreError> {
        let conn = self.lock();
        let existing = get_node_by_id(&conn, node_id)?;

        let status = input.status.unwrap_or(existing.status);
        let region = match input.region.as_deref() {
            Some(r) => {
                let trimmed = r.trim();
                if trimmed.is_empty() {
                    return Err(StoreError::Invalid {
                        code: "invalid_region",
                        message: "node region must not be empty".into(),
                    });
                }
                trimmed.to_owned()
            }
            None => existing.region,
        };
        let gpu_available = input.gpu_available.unwrap_or(existing.gpu_available);
        let tags = match &input.tags {
            Some(val) => {
                validate_node_tags(val)?;
                val.clone()
            }
            None => existing.tags,
        };
        let tags_json = to_json(&tags)?;

        conn.execute(
            "UPDATE nodes
             SET status = ?1,
                 region = ?2,
                 gpu_available = ?3,
                 tags = ?4
             WHERE id = ?5",
            params![
                status.as_str(),
                region,
                i64::from(gpu_available),
                tags_json,
                node_id,
            ],
        )?;

        get_node_by_id(&conn, node_id)
    }

    /// Directly sets a node's `last_heartbeat` Unix timestamp (useful for stale failover tests
    /// and administrative overrides).
    ///
    /// # Errors
    /// Returns [`StoreError::NotFound`] if the node does not exist.
    pub fn set_node_last_heartbeat(
        &self,
        node_id: &str,
        unix_secs: i64,
    ) -> Result<(), StoreError> {
        let conn = self.lock();
        let updated = conn.execute(
            "UPDATE nodes SET last_heartbeat = ?1 WHERE id = ?2",
            params![unix_secs, node_id],
        )?;
        if updated == 0 {
            return Err(StoreError::NotFound(format!("node '{node_id}' not found")));
        }
        Ok(())
    }

    /// Updates a node's heartbeat timestamp, resource usage, cached snapshots, and status.
    ///
    /// # Errors
    /// Returns [`StoreError::NotFound`] if the node is not registered.
    pub fn heartbeat_node(
        &self,
        node_id: &str,
        input: &HeartbeatNodeInput,
    ) -> Result<FleetNode, StoreError> {
        let now = now_unix();
        let conn = self.lock();
        let existing = get_node_by_id(&conn, node_id)?;

        let used_cpus = input.used_cpus.unwrap_or(existing.used_cpus);
        let used_memory_mb = input.used_memory_mb.unwrap_or(existing.used_memory_mb);
        let used_disk_gb = input.used_disk_gb.unwrap_or(existing.used_disk_gb);
        let allocated_gpus = input.used_gpus.unwrap_or(existing.used_gpus);
        let snapshots = input.snapshots.as_ref().unwrap_or(&existing.snapshots);
        let status = input.status.unwrap_or(existing.status);
        let snapshots_json = to_json(snapshots)?;

        conn.execute(
            "UPDATE nodes
             SET used_cpus = ?1,
                 used_memory_mb = ?2,
                 used_disk_gb = ?3,
                 used_gpus = ?4,
                 snapshots = ?5,
                 status = ?6,
                 last_heartbeat = ?7
             WHERE id = ?8",
            params![
                used_cpus,
                used_memory_mb,
                used_disk_gb,
                allocated_gpus,
                snapshots_json,
                status.as_str(),
                now,
                node_id,
            ],
        )?;

        get_node_by_id(&conn, node_id)
    }

    /// Lists registered fleet nodes, optionally filtered by region and/or status.
    ///
    /// # Errors
    /// Returns [`StoreError::Sqlite`] on query failure.
    pub fn list_nodes(
        &self,
        region: Option<&str>,
        status: Option<NodeStatus>,
    ) -> Result<Vec<FleetNode>, StoreError> {
        let conn = self.lock();
        let nodes = load_all_nodes(&conn)?;
        Ok(nodes
            .into_iter()
            .filter(|n| {
                region.is_none_or(|r| n.region.eq_ignore_ascii_case(r))
                    && status.is_none_or(|s| n.status == s)
            })
            .collect())
    }

    /// Validates org credits and plan quotas, picks the best online node via [`select_node`],
    /// and (unless `dry_run` is true) atomically reserves capacity and inserts a `sandboxes_index` row.
    ///
    /// # Errors
    /// Returns [`StoreError::Quota`], [`StoreError::NotFound`], [`StoreError::NoCapacity`], or [`StoreError::Invalid`].
    pub fn schedule_sandbox(
        &self,
        org_id: &str,
        input: &ScheduleSandboxInput,
    ) -> Result<ScheduledSandbox, StoreError> {
        if input.cpus == 0 || input.memory_mb == 0 || input.disk_gb == 0 {
            return Err(StoreError::Invalid {
                code: "invalid_resources",
                message: "cpus, memory_mb, and disk_gb must all be positive".into(),
            });
        }

        let required_gpus = if input.gpu_type.is_some() && input.gpu_count == 0 {
            1
        } else {
            input.gpu_count
        };
        let now = now_unix();
        let ttl = input.heartbeat_ttl_secs.max(0);

        let mut conn = self.lock();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;

        let org = get_org_by_id_or_slug(&tx, org_id)?;
        let balance = credit_balance_tx(&tx, &org.id)?;
        let (total_machines, running_machines) = sandbox_counts_tx(&tx, &org.id)?;

        check_quota_with_options(
            QuotaCheckInput {
                plan: org.plan,
                credit_balance_microdollars: balance,
                current_total_machines: total_machines,
                current_running_machines: running_machines,
                requested_cpus: input.cpus,
                requested_memory_mb: input.memory_mb,
                requested_disk_gb: input.disk_gb,
                requested_gpus: required_gpus,
            },
            true,
            1,
        )?;

        let fork_source_node_id =
            resolve_fork_source_node_tx(&tx, &org.id, input.fork_from_sandbox_id.as_deref())?;

        let nodes = load_all_nodes(&tx)?;
        let decision: PlacementDecision = select_node(
            &nodes,
            &PlacementRequest {
                region: input.region.clone(),
                strict_region: input.strict_region,
                cpus: input.cpus,
                memory_mb: input.memory_mb,
                disk_gb: input.disk_gb,
                gpu_type: input.gpu_type.clone(),
                gpu_count: required_gpus,
                snapshot_id: input.snapshot_id.clone(),
                fork_source_node_id,
                now_unix: now,
                heartbeat_ttl_secs: ttl,
            },
        )?;

        let sandbox_id = generate_id("sbx")?;
        let sandbox_name = input
            .name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map_or_else(|| sandbox_id.clone(), str::to_owned);

        if !input.dry_run {
            reserve_sandbox_tx(
                &tx,
                &sandbox_id,
                &org.id,
                &decision.node_id,
                &sandbox_name,
                input,
                now,
            )?;
        }

        tx.commit()?;

        Ok(ScheduledSandbox {
            sandbox_id,
            org_id: org.id,
            name: sandbox_name,
            node_id: decision.node_id,
            node_url: decision.node_url,
            region: decision.region,
            score: decision.score,
            reasons: decision.reasons,
            reserved: !input.dry_run,
            created_at: format_rfc3339(now),
        })
    }

    /// Returns plan limits, current credit balance, machine counts, usage totals, and recent history.
    ///
    /// # Errors
    /// Returns [`StoreError::NotFound`] if the org does not exist.
    pub fn get_org_usage(&self, org_id: &str) -> Result<OrgUsageSummary, StoreError> {
        let conn = self.lock();
        let org = get_org_by_id_or_slug(&conn, org_id)?;
        let balance = credit_balance_tx(&conn, &org.id)?;
        let (total_machines, running_machines) = sandbox_counts_tx(&conn, &org.id)?;

        let totals = conn.query_row(
            "SELECT
                COALESCE(SUM(cpus * duration_secs), 0),
                COALESCE(SUM(memory_mb * duration_secs), 0),
                COALESCE(SUM(disk_gb * duration_secs), 0),
                COALESCE(SUM(gpu_count * duration_secs), 0),
                COALESCE(SUM(egress_mb), 0),
                COALESCE(SUM(cost_microdollars), 0)
             FROM usage_events
             WHERE org_id = ?1",
            params![org.id],
            |r| {
                let total_cost: i64 = r.get(5)?;
                Ok(UsageTotals {
                    cpu_seconds: u64::try_from(r.get::<_, i64>(0)?).unwrap_or(0),
                    memory_mb_seconds: u64::try_from(r.get::<_, i64>(1)?).unwrap_or(0),
                    disk_gb_seconds: u64::try_from(r.get::<_, i64>(2)?).unwrap_or(0),
                    gpu_seconds: u64::try_from(r.get::<_, i64>(3)?).unwrap_or(0),
                    egress_mb: u64::try_from(r.get::<_, i64>(4)?).unwrap_or(0),
                    total_cost_microdollars: total_cost,
                    total_cost_usd: microdollars_to_usd(total_cost),
                })
            },
        )?;

        let mut evt_stmt = conn.prepare(
            "SELECT id, org_id, sandbox_id, cpus, memory_mb, disk_gb, gpu_type, gpu_count,
                    egress_mb, duration_secs, cost_microdollars, recorded_at
             FROM usage_events
             WHERE org_id = ?1
             ORDER BY recorded_at DESC
             LIMIT 50",
        )?;
        let evt_rows = evt_stmt.query_map(params![org.id], row_to_usage_event)?;
        let mut recent_usage_events = Vec::new();
        for item in evt_rows {
            recent_usage_events.push(item?);
        }

        let mut led_stmt = conn.prepare(
            "SELECT id, org_id, delta_microdollars, kind, description, reference_id, created_at
             FROM credit_ledger
             WHERE org_id = ?1
             ORDER BY created_at DESC, rowid DESC
             LIMIT 50",
        )?;
        let led_rows = led_stmt.query_map(params![org.id], row_to_ledger_entry)?;
        let mut recent_ledger = Vec::new();
        for item in led_rows {
            recent_ledger.push(item?);
        }

        Ok(OrgUsageSummary {
            org_id: org.id,
            plan: org.plan,
            limits: org.limits,
            credit_balance_microdollars: balance,
            credit_balance_usd: microdollars_to_usd(balance),
            total_machines,
            running_machines,
            totals,
            recent_usage_events,
            recent_ledger,
        })
    }

    /// Exports all billable usage entries for `org_id` (metered sandbox compute/egress events
    /// plus billed Blood Browser jobs) for `GET /v1/usage/export`.
    ///
    /// # Errors
    /// Returns [`StoreError::NotFound`] if the org does not exist, or [`StoreError::Sqlite`].
    pub fn export_org_usage(&self, org_id: &str) -> Result<UsageExport, StoreError> {
        let conn = self.lock();
        let org = get_org_by_id_or_slug(&conn, org_id)?;

        let mut stamped: Vec<(i64, UsageExportEntry)> = Vec::new();

        let mut evt_stmt = conn.prepare(
            "SELECT id, sandbox_id, gpu_count, egress_mb, duration_secs, cost_microdollars, recorded_at
             FROM usage_events
             WHERE org_id = ?1",
        )?;
        let evt_rows = evt_stmt.query_map(params![org.id], |r| {
            let id: String = r.get(0)?;
            let sandbox_id: Option<String> = r.get(1)?;
            let gpu_count: u32 = r.get(2)?;
            let egress_mb = u64::try_from(r.get::<_, i64>(3)?).unwrap_or(0);
            let duration_secs = u64::try_from(r.get::<_, i64>(4)?).unwrap_or(0);
            let cost_microdollars: i64 = r.get(5)?;
            let recorded_at: i64 = r.get(6)?;
            let (metric, quantity) = if duration_secs > 0 {
                let m = if gpu_count > 0 {
                    "gpu_compute_seconds"
                } else {
                    "compute_seconds"
                };
                (m.to_owned(), duration_secs)
            } else {
                ("egress_mb".to_owned(), egress_mb.max(1))
            };
            let denom = i64::try_from(quantity.max(1)).unwrap_or(1);
            let unit_microdollars = cost_microdollars / denom;
            Ok((
                recorded_at,
                UsageExportEntry {
                    id,
                    sandbox_id,
                    metric,
                    quantity,
                    unit_microdollars,
                    cost_microdollars,
                    created_at: format_rfc3339(recorded_at),
                },
            ))
        })?;
        for item in evt_rows {
            stamped.push(item?);
        }

        let mut brw_stmt = conn.prepare(
            "SELECT id, reference_id, delta_microdollars, created_at
             FROM credit_ledger
             WHERE org_id = ?1 AND kind = 'browser_usage'",
        )?;
        let brw_rows = brw_stmt.query_map(params![org.id], |r| {
            let id: String = r.get(0)?;
            let sandbox_id: Option<String> = r.get(1)?;
            let delta: i64 = r.get(2)?;
            let created_at: i64 = r.get(3)?;
            let cost = delta.saturating_neg().max(0);
            Ok((
                created_at,
                UsageExportEntry {
                    id,
                    sandbox_id,
                    metric: "browser_job".to_owned(),
                    quantity: 1,
                    unit_microdollars: cost,
                    cost_microdollars: cost,
                    created_at: format_rfc3339(created_at),
                },
            ))
        })?;
        for item in brw_rows {
            stamped.push(item?);
        }

        stamped.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.id.cmp(&a.1.id)));
        let entries: Vec<UsageExportEntry> = stamped.into_iter().map(|(_, e)| e).collect();
        let total_cost_microdollars = entries
            .iter()
            .map(|e| e.cost_microdollars)
            .fold(0i64, i64::saturating_add);
        let count = entries.len();

        Ok(UsageExport {
            org_id: org.id,
            count,
            total_cost_microdollars,
            entries,
        })
    }

    /// Adds a positive credit top-up to an organization's `credit_ledger`.
    ///
    /// # Errors
    /// Returns [`StoreError::Invalid`] if `amount_microdollars <= 0`.
    pub fn add_credits(
        &self,
        org_id: &str,
        amount_microdollars: i64,
        description: &str,
        reference_id: Option<&str>,
    ) -> Result<CreditGrantResult, StoreError> {
        if amount_microdollars <= 0 {
            return Err(StoreError::Invalid {
                code: "invalid_credit_amount",
                message: "credit amount must be strictly positive".into(),
            });
        }
        let now = now_unix();
        let entry_id = generate_id("crd")?;
        let desc = if description.trim().is_empty() {
            "Credit top-up"
        } else {
            description.trim()
        };

        let mut conn = self.lock();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let org = get_org_by_id_or_slug(&tx, org_id)?;

        tx.execute(
            "INSERT INTO credit_ledger(id, org_id, delta_microdollars, kind, description, reference_id, created_at)
             VALUES (?1, ?2, ?3, 'topup', ?4, ?5, ?6)",
            params![entry_id, org.id, amount_microdollars, desc, reference_id, now],
        )?;
        let balance = credit_balance_tx(&tx, &org.id)?;
        tx.commit()?;

        Ok(CreditGrantResult {
            entry: CreditLedgerEntry {
                id: entry_id,
                org_id: org.id,
                delta_microdollars: amount_microdollars,
                delta_usd: microdollars_to_usd(amount_microdollars),
                kind: "topup".into(),
                description: desc.to_owned(),
                reference_id: reference_id.map(str::to_owned),
                created_at: format_rfc3339(now),
            },
            balance_microdollars: balance,
            balance_usd: microdollars_to_usd(balance),
        })
    }

    /// Atomically credits an organization if no `credit_ledger` entry with `reference_id` already exists.
    ///
    /// Returns `duplicate: true` without mutating balances when `reference_id` has already been processed.
    ///
    /// # Errors
    /// Returns [`StoreError::Invalid`] if `amount_microdollars <= 0` or `reference_id` is empty,
    /// or [`StoreError::NotFound`] if the organization does not exist.
    pub fn add_credits_idempotent(
        &self,
        org_id: &str,
        amount_microdollars: i64,
        kind: &str,
        description: &str,
        reference_id: &str,
    ) -> Result<IdempotentCreditResult, StoreError> {
        if amount_microdollars <= 0 {
            return Err(StoreError::Invalid {
                code: "invalid_credit_amount",
                message: "credit amount must be strictly positive".into(),
            });
        }
        let reference_id = reference_id.trim();
        if reference_id.is_empty() {
            return Err(StoreError::Invalid {
                code: "missing_reference_id",
                message: "reference_id must not be empty".into(),
            });
        }
        let now = now_unix();
        let entry_id = generate_id("crd")?;
        let desc = if description.trim().is_empty() {
            "Stripe credit top-up"
        } else {
            description.trim()
        };
        let entry_kind = if kind.trim().is_empty() {
            "stripe_topup"
        } else {
            kind.trim()
        };

        let mut conn = self.lock();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let org = get_org_by_id_or_slug(&tx, org_id)?;

        let existing: Option<CreditLedgerEntry> = tx
            .query_row(
                "SELECT id, org_id, delta_microdollars, kind, description, reference_id, created_at
                 FROM credit_ledger
                 WHERE reference_id = ?1
                 LIMIT 1",
                params![reference_id],
                row_to_ledger_entry,
            )
            .optional()?;

        if let Some(entry) = existing {
            let balance = credit_balance_tx(&tx, &entry.org_id)?;
            let existing_org_id = entry.org_id.clone();
            tx.commit()?;
            return Ok(IdempotentCreditResult {
                duplicate: true,
                org_id: existing_org_id,
                entry,
                balance_microdollars: balance,
                balance_usd: microdollars_to_usd(balance),
            });
        }

        tx.execute(
            "INSERT INTO credit_ledger(id, org_id, delta_microdollars, kind, description, reference_id, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                entry_id,
                org.id,
                amount_microdollars,
                entry_kind,
                desc,
                reference_id,
                now,
            ],
        )?;
        let balance = credit_balance_tx(&tx, &org.id)?;
        tx.commit()?;

        Ok(IdempotentCreditResult {
            duplicate: false,
            org_id: org.id.clone(),
            entry: CreditLedgerEntry {
                id: entry_id,
                org_id: org.id,
                delta_microdollars: amount_microdollars,
                delta_usd: microdollars_to_usd(amount_microdollars),
                kind: entry_kind.to_owned(),
                description: desc.to_owned(),
                reference_id: Some(reference_id.to_owned()),
                created_at: format_rfc3339(now),
            },
            balance_microdollars: balance,
            balance_usd: microdollars_to_usd(balance),
        })
    }

    /// Records a metered usage event and atomically debits its computed cost from `credit_ledger`.
    ///
    /// # Errors
    /// Returns [`StoreError::Invalid`] if duration and egress are both zero, or [`StoreError::NotFound`] if org is unknown.
    pub fn record_usage_meter(
        &self,
        org_id: &str,
        sandbox_id: Option<&str>,
        input: &UsageMeterInput,
    ) -> Result<MeterRecordResult, StoreError> {
        if input.duration_secs == 0 && input.egress_mb == 0 {
            return Err(StoreError::Invalid {
                code: "invalid_usage_event",
                message: "duration_secs or egress_mb must be positive".into(),
            });
        }
        let breakdown = calculate_usage_cost(input);
        let event_id = generate_id("usg")?;
        let ledger_id = generate_id("chg")?;
        let now = now_unix();

        let mut conn = self.lock();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let org = get_org_by_id_or_slug(&tx, org_id)?;

        let duration_i64 = i64::try_from(input.duration_secs).unwrap_or(i64::MAX);
        let egress_i64 = i64::try_from(input.egress_mb).unwrap_or(i64::MAX);

        tx.execute(
            "INSERT INTO usage_events(
                id, org_id, sandbox_id, cpus, memory_mb, disk_gb, gpu_type, gpu_count,
                egress_mb, duration_secs, cost_microdollars, recorded_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                event_id,
                org.id,
                sandbox_id,
                input.cpus,
                input.memory_mb,
                input.disk_gb,
                input.gpu_type,
                input.gpu_count,
                egress_i64,
                duration_i64,
                breakdown.total_microdollars,
                now,
            ],
        )?;

        if breakdown.total_microdollars > 0 {
            let desc = sandbox_id.map_or_else(
                || format!("Metered usage ({}s)", input.duration_secs),
                |sbx| format!("Metered usage for {sbx} ({}s)", input.duration_secs),
            );
            tx.execute(
                "INSERT INTO credit_ledger(id, org_id, delta_microdollars, kind, description, reference_id, created_at)
                 VALUES (?1, ?2, ?3, 'usage_charge', ?4, ?5, ?6)",
                params![
                    ledger_id,
                    org.id,
                    -breakdown.total_microdollars,
                    desc,
                    event_id,
                    now,
                ],
            )?;
        }

        let balance = credit_balance_tx(&tx, &org.id)?;
        tx.commit()?;

        Ok(MeterRecordResult {
            event: UsageEvent {
                id: event_id,
                org_id: org.id,
                sandbox_id: sandbox_id.map(str::to_owned),
                cpus: input.cpus,
                memory_mb: input.memory_mb,
                disk_gb: input.disk_gb,
                gpu_type: input.gpu_type.clone(),
                gpu_count: input.gpu_count,
                egress_mb: input.egress_mb,
                duration_secs: input.duration_secs,
                cost_microdollars: breakdown.total_microdollars,
                cost_usd: breakdown.total_usd,
                recorded_at: format_rfc3339(now),
            },
            breakdown,
            balance_microdollars: balance,
            balance_usd: microdollars_to_usd(balance),
        })
    }

    /// Checks remaining credit balance (when `enforce_credits` is true) and atomically debits
    /// `cost_microdollars` from `credit_ledger` with `kind = "browser_usage"`.
    ///
    /// Returns the organization's updated credit balance in microdollars.
    ///
    /// # Errors
    /// Returns [`StoreError::Quota`] (`InsufficientCredits`) when `enforce_credits` is true and
    /// credits are depleted, [`StoreError::Invalid`] if `cost_microdollars < 0`, or
    /// [`StoreError::NotFound`] if the organization does not exist.
    pub fn charge_browser_job(
        &self,
        org_id: &str,
        sandbox_id: Option<&str>,
        op: &str,
        cost_microdollars: i64,
        enforce_credits: bool,
    ) -> Result<i64, StoreError> {
        if cost_microdollars < 0 {
            return Err(StoreError::Invalid {
                code: "invalid_browser_cost",
                message: "browser job cost must be non-negative".into(),
            });
        }
        let now = now_unix();
        let entry_id = generate_id("brw")?;
        let mut conn = self.lock();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let org = get_org_by_id_or_slug(&tx, org_id)?;
        let balance = credit_balance_tx(&tx, &org.id)?;

        if enforce_credits && (balance <= 0 || balance < cost_microdollars) {
            return Err(StoreError::Quota(QuotaViolation::InsufficientCredits {
                balance_microdollars: balance,
            }));
        }

        if cost_microdollars > 0 {
            let desc = sandbox_id.map_or_else(
                || format!("Blood Browser {op}"),
                |sbx| format!("Blood Browser {op} ({sbx})"),
            );
            tx.execute(
                "INSERT INTO credit_ledger(id, org_id, delta_microdollars, kind, description, reference_id, created_at)
                 VALUES (?1, ?2, ?3, 'browser_usage', ?4, ?5, ?6)",
                params![entry_id, org.id, -cost_microdollars, desc, sandbox_id, now],
            )?;
        }

        let updated_balance = credit_balance_tx(&tx, &org.id)?;
        tx.commit()?;
        Ok(updated_balance)
    }

    /// Creates a webhook with a newly generated encrypted signing secret (`whsec_...`).
    ///
    /// # Errors
    /// Returns [`StoreError::Invalid`] if `url` or `events` are invalid.
    pub fn create_webhook(
        &self,
        org_id: &str,
        url: &str,
        events: &[String],
    ) -> Result<CreatedWebhook, StoreError> {
        let url = url.trim();
        if !(url.starts_with("https://") || url.starts_with("http://")) {
            return Err(StoreError::Invalid {
                code: "invalid_webhook_url",
                message: "webhook url must start with https:// or http://".into(),
            });
        }
        if events.is_empty() || events.iter().any(|e| e.trim().is_empty()) {
            return Err(StoreError::Invalid {
                code: "invalid_webhook_events",
                message: "events must contain at least one event name".into(),
            });
        }

        let webhook_id = generate_id("wh")?;
        let signing_secret = generate_webhook_secret()?;
        let aad = webhook_aad(org_id, &webhook_id);
        let encrypted =
            encrypt_with_aad(&self.master_key, signing_secret.as_bytes(), aad.as_bytes())?;
        let events_json = to_json(events)?;
        let now = now_unix();

        let conn = self.lock();
        conn.execute(
            "INSERT INTO webhooks(id, org_id, url, events, secret_enc, secret_nonce, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                webhook_id,
                org_id,
                url,
                events_json,
                encrypted.ciphertext,
                encrypted.nonce,
                now,
            ],
        )?;

        Ok(CreatedWebhook {
            webhook: WebhookInfo {
                id: webhook_id,
                org_id: org_id.to_owned(),
                url: url.to_owned(),
                events: events.to_vec(),
                created_at: format_rfc3339(now),
            },
            signing_secret,
        })
    }

    /// Lists webhooks configured for `org_id` (without returning signing secrets).
    ///
    /// # Errors
    /// Returns [`StoreError::Sqlite`] on query failure.
    pub fn list_webhooks(&self, org_id: &str) -> Result<Vec<WebhookInfo>, StoreError> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT id, org_id, url, events, created_at
             FROM webhooks
             WHERE org_id = ?1
             ORDER BY created_at DESC",
        )?;
        let rows = stmt.query_map(params![org_id], row_to_webhook_info)?;
        let mut out = Vec::new();
        for item in rows {
            out.push(item?);
        }
        Ok(out)
    }

    /// Deletes a webhook strictly within `org_id`.
    ///
    /// # Errors
    /// Returns [`StoreError::NotFound`] if no matching webhook exists in `org_id`.
    pub fn delete_webhook(&self, org_id: &str, webhook_id: &str) -> Result<String, StoreError> {
        let conn = self.lock();
        let deleted = conn.execute(
            "DELETE FROM webhooks WHERE id = ?1 AND org_id = ?2",
            params![webhook_id, org_id],
        )?;
        if deleted == 0 {
            return Err(StoreError::NotFound(format!(
                "webhook '{webhook_id}' not found in organization"
            )));
        }
        Ok(webhook_id.to_owned())
    }

    /// Decrypts a webhook's signing secret and computes a `X-Smortbox-Signature` header for `payload`.
    ///
    /// # Errors
    /// Returns [`StoreError::NotFound`] or [`StoreError::Crypto`].
    pub fn sign_for_webhook(
        &self,
        org_id: &str,
        webhook_id: &str,
        timestamp: i64,
        payload: &[u8],
    ) -> Result<SignedWebhookDelivery, StoreError> {
        let conn = self.lock();
        let row: Option<(String, Vec<u8>, Vec<u8>)> = conn
            .query_row(
                "SELECT url, secret_enc, secret_nonce
                 FROM webhooks
                 WHERE id = ?1 AND org_id = ?2",
                params![webhook_id, org_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;

        let Some((url, ciphertext, nonce)) = row else {
            return Err(StoreError::NotFound(format!(
                "webhook '{webhook_id}' not found in organization"
            )));
        };

        let aad = webhook_aad(org_id, webhook_id);
        let secret_bytes = decrypt_with_aad(
            &self.master_key,
            &EncryptedBlob { ciphertext, nonce },
            aad.as_bytes(),
        )?;
        let secret = String::from_utf8(secret_bytes).map_err(|_| CryptoError::DecryptFailed)?;
        let signature_header = sign_webhook_payload(&secret, timestamp, payload);

        Ok(SignedWebhookDelivery {
            webhook_id: webhook_id.to_owned(),
            url,
            timestamp,
            signature_header,
        })
    }

    // ---------- Live Gateway Proxy Sandbox Index & Routing ----------

    /// Validates org plan quotas & credits (when enabled) and picks the best online fleet node
    /// without reserving capacity yet (used prior to proxying live `POST /v1/sandboxes`).
    ///
    /// # Errors
    /// Returns [`StoreError::Quota`], [`StoreError::NotFound`], [`StoreError::NoCapacity`], or [`StoreError::Invalid`].
    pub fn select_node_for_sandbox(
        &self,
        org_id: &str,
        input: &ScheduleSandboxInput,
        credits_enabled: bool,
    ) -> Result<(PlacementDecision, Option<String>), StoreError> {
        if input.cpus == 0 || input.memory_mb == 0 || input.disk_gb == 0 {
            return Err(StoreError::Invalid {
                code: "invalid_resources",
                message: "cpus, memory_mb, and disk_gb must all be positive".into(),
            });
        }
        let required_gpus = effective_gpu_count(input.gpu_type.as_deref(), input.gpu_count);
        let now = now_unix();
        let ttl = input.heartbeat_ttl_secs.max(0);

        let conn = self.lock();
        let org = get_org_by_id_or_slug(&conn, org_id)?;
        let balance = credit_balance_tx(&conn, &org.id)?;
        let (total_machines, running_machines) = sandbox_counts_tx(&conn, &org.id)?;

        check_quota_with_options(
            QuotaCheckInput {
                plan: org.plan,
                credit_balance_microdollars: balance,
                current_total_machines: total_machines,
                current_running_machines: running_machines,
                requested_cpus: input.cpus,
                requested_memory_mb: input.memory_mb,
                requested_disk_gb: input.disk_gb,
                requested_gpus: required_gpus,
            },
            credits_enabled,
            1,
        )?;

        let fork_source_node_id =
            resolve_fork_source_node_conn(&conn, &org.id, input.fork_from_sandbox_id.as_deref())?;
        let nodes = load_all_nodes(&conn)?;
        let decision = select_node(
            &nodes,
            &PlacementRequest {
                region: input.region.clone(),
                strict_region: input.strict_region,
                cpus: input.cpus,
                memory_mb: input.memory_mb,
                disk_gb: input.disk_gb,
                gpu_type: input.gpu_type.clone(),
                gpu_count: required_gpus,
                snapshot_id: input.snapshot_id.clone(),
                fork_source_node_id,
                now_unix: now,
                heartbeat_ttl_secs: ttl,
            },
        )?;
        let bearer = decrypt_node_api_key(&conn, &self.master_key, &decision.node_id)?;
        Ok((decision, bearer))
    }

    /// Validates org plan quotas & credits before proxying `POST /v1/sandboxes/{id}/fork`.
    ///
    /// # Errors
    /// Returns [`StoreError::Quota`] or [`StoreError::NotFound`].
    pub fn check_fork_quota(
        &self,
        org_id: &str,
        parent: &IndexedSandbox,
        fork_count: u32,
        credits_enabled: bool,
    ) -> Result<(), StoreError> {
        let count = fork_count.max(1);
        let conn = self.lock();
        let org = get_org_by_id_or_slug(&conn, org_id)?;
        let balance = credit_balance_tx(&conn, &org.id)?;
        let (total_machines, running_machines) = sandbox_counts_tx(&conn, &org.id)?;
        check_quota_with_options(
            QuotaCheckInput {
                plan: org.plan,
                credit_balance_microdollars: balance,
                current_total_machines: total_machines,
                current_running_machines: running_machines,
                requested_cpus: parent.cpus,
                requested_memory_mb: parent.memory_mb,
                requested_disk_gb: parent.disk_gb,
                requested_gpus: parent.gpu_count,
            },
            credits_enabled,
            count,
        )?;
        Ok(())
    }

    /// Validates that requested resize CPU/RAM dimensions fit within the org's plan limits.
    ///
    /// # Errors
    /// Returns [`StoreError::Quota`] if a limit would be exceeded.
    pub fn check_resize_quota(
        &self,
        org_id: &str,
        new_cpus: Option<u32>,
        new_memory_mb: Option<u32>,
    ) -> Result<(), StoreError> {
        let conn = self.lock();
        let org = get_org_by_id_or_slug(&conn, org_id)?;
        let limits = org.plan.limits();
        if let Some(cpus) = new_cpus
            && cpus > limits.max_vcpus_per_machine
        {
            return Err(StoreError::Quota(QuotaViolation::LimitExceeded {
                resource: "vcpus",
                requested: cpus,
                limit: limits.max_vcpus_per_machine,
                plan: org.plan,
            }));
        }
        if let Some(memory_mb) = new_memory_mb
            && memory_mb > limits.max_memory_mb_per_machine
        {
            return Err(StoreError::Quota(QuotaViolation::LimitExceeded {
                resource: "memory_mb",
                requested: memory_mb,
                limit: limits.max_memory_mb_per_machine,
                plan: org.plan,
            }));
        }
        Ok(())
    }

    /// Indexes a live sandbox in `sandboxes_index` and reserves its capacity on the owning node.
    ///
    /// # Errors
    /// Returns [`StoreError::Sqlite`] or [`StoreError::NotFound`] if the node is missing.
    pub fn index_sandbox(&self, input: &IndexSandboxInput) -> Result<IndexedSandbox, StoreError> {
        let now = now_unix();
        let mut conn = self.lock();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let node = get_node_by_id(&tx, &input.node_id)?;

        let existing: Option<String> = tx
            .query_row(
                "SELECT sandbox_id FROM sandboxes_index WHERE sandbox_id = ?1",
                params![input.sandbox_id],
                |r| r.get(0),
            )
            .optional()?;

        if existing.is_none() {
            let active = is_active_state(&input.state);
            tx.execute(
                "UPDATE nodes
                 SET used_cpus = used_cpus + ?1,
                     used_memory_mb = used_memory_mb + ?2,
                     used_disk_gb = used_disk_gb + ?3,
                     used_gpus = used_gpus + ?4
                 WHERE id = ?5",
                params![
                    if active { input.cpus } else { 0 },
                    if active { input.memory_mb } else { 0 },
                    input.disk_gb,
                    if active { input.gpu_count } else { 0 },
                    input.node_id,
                ],
            )?;
            tx.execute(
                "INSERT INTO sandboxes_index(
                    sandbox_id, org_id, node_id, name, state, cpus, memory_mb, disk_gb,
                    gpu_type, gpu_count, created_at, last_metered_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?11)",
                params![
                    input.sandbox_id,
                    input.org_id,
                    input.node_id,
                    input.name,
                    input.state,
                    input.cpus,
                    input.memory_mb,
                    input.disk_gb,
                    input.gpu_type,
                    input.gpu_count,
                    now,
                ],
            )?;
        }

        tx.commit()?;

        Ok(IndexedSandbox {
            id: input.sandbox_id.clone(),
            sandbox_id: input.sandbox_id.clone(),
            org_id: input.org_id.clone(),
            node_id: input.node_id.clone(),
            region: node.region,
            name: input.name.clone(),
            state: input.state.clone(),
            cpus: input.cpus,
            memory_mb: input.memory_mb,
            disk_gb: input.disk_gb,
            gpu_type: input.gpu_type.clone(),
            gpu_count: input.gpu_count,
            created_at: format_rfc3339(now),
        })
    }

    /// Lists all non-deleted sandboxes belonging strictly to `org_id`.
    ///
    /// # Errors
    /// Returns [`StoreError::Sqlite`] on query failure.
    pub fn list_sandboxes(&self, org_id: &str) -> Result<Vec<IndexedSandbox>, StoreError> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT s.sandbox_id, s.org_id, s.node_id, n.region, s.name, s.state,
                    s.cpus, s.memory_mb, s.disk_gb, s.gpu_type, s.gpu_count, s.created_at
             FROM sandboxes_index s
             JOIN nodes n ON n.id = s.node_id
             WHERE s.org_id = ?1 AND s.state != 'deleted'
             ORDER BY s.created_at DESC, s.rowid DESC",
        )?;
        let rows = stmt.query_map(params![org_id], row_to_indexed_sandbox)?;
        let mut out = Vec::new();
        for item in rows {
            out.push(item?);
        }
        Ok(out)
    }

    /// Looks up a sandbox owned by `org_id` together with its owning `smortbox-node` route.
    ///
    /// Returns [`StoreError::NotFound`] (`404`) if the sandbox does not exist, is deleted,
    /// or belongs to a different organization (workspace isolation).
    ///
    /// # Errors
    /// Returns [`StoreError::NotFound`], [`StoreError::Crypto`], or [`StoreError::Sqlite`].
    pub fn get_sandbox_route(
        &self,
        org_id: &str,
        sandbox_id: &str,
    ) -> Result<SandboxRoute, StoreError> {
        let conn = self.lock();
        let sandbox: Option<IndexedSandbox> = conn
            .query_row(
                "SELECT s.sandbox_id, s.org_id, s.node_id, n.region, s.name, s.state,
                        s.cpus, s.memory_mb, s.disk_gb, s.gpu_type, s.gpu_count, s.created_at
                 FROM sandboxes_index s
                 JOIN nodes n ON n.id = s.node_id
                 WHERE s.sandbox_id = ?1 AND s.org_id = ?2 AND s.state != 'deleted'",
                params![sandbox_id, org_id],
                row_to_indexed_sandbox,
            )
            .optional()?;
        let Some(sandbox) = sandbox else {
            return Err(StoreError::NotFound(format!(
                "sandbox '{sandbox_id}' not found"
            )));
        };
        let node = get_node_by_id(&conn, &sandbox.node_id)?;
        let node_bearer_token = decrypt_node_api_key(&conn, &self.master_key, &node.id)?;
        Ok(SandboxRoute {
            sandbox,
            node,
            node_bearer_token,
        })
    }

    /// Finds the most recent active running sandbox belonging to `org_id` on an online fleet node.
    ///
    /// Used as the microVM-first fallback for serverless `/v1/browser/{op}` calls when no shared
    /// `blood-browser` pool URL is configured.
    ///
    /// # Errors
    /// Returns [`StoreError::Crypto`] or [`StoreError::Sqlite`] on lookup failure.
    pub fn find_active_sandbox_route(
        &self,
        org_id: &str,
    ) -> Result<Option<SandboxRoute>, StoreError> {
        let conn = self.lock();
        let sandbox: Option<IndexedSandbox> = conn
            .query_row(
                "SELECT s.sandbox_id, s.org_id, s.node_id, n.region, s.name, s.state,
                        s.cpus, s.memory_mb, s.disk_gb, s.gpu_type, s.gpu_count, s.created_at
                 FROM sandboxes_index s
                 JOIN nodes n ON n.id = s.node_id
                 WHERE s.org_id = ?1 AND s.state = 'running' AND n.status = 'online'
                 ORDER BY s.created_at DESC, s.rowid DESC
                 LIMIT 1",
                params![org_id],
                row_to_indexed_sandbox,
            )
            .optional()?;
        let Some(sandbox) = sandbox else {
            return Ok(None);
        };
        let node = get_node_by_id(&conn, &sandbox.node_id)?;
        let node_bearer_token = decrypt_node_api_key(&conn, &self.master_key, &node.id)?;
        Ok(Some(SandboxRoute {
            sandbox,
            node,
            node_bearer_token,
        }))
    }

    /// Updates a sandbox's state in `sandboxes_index`, reconciles node resource accounting,
    /// and optionally meters elapsed active runtime on pause or delete.
    ///
    /// # Errors
    /// Returns [`StoreError::NotFound`] if the sandbox does not exist in `org_id`.
    pub fn transition_sandbox_state(
        &self,
        org_id: &str,
        sandbox_id: &str,
        new_state: &str,
        meter_elapsed: bool,
    ) -> Result<Option<MeterRecordResult>, StoreError> {
        struct SbxRow {
            node_id: String,
            state: String,
            cpus: u32,
            memory_mb: u32,
            disk_gb: u32,
            gpu_type: Option<String>,
            gpu_count: u32,
            created_at: i64,
            last_metered_at: i64,
        }

        let now = now_unix();
        let mut conn = self.lock();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let row: Option<SbxRow> = tx
            .query_row(
                "SELECT node_id, state, cpus, memory_mb, disk_gb, gpu_type, gpu_count, created_at, last_metered_at
                 FROM sandboxes_index
                 WHERE sandbox_id = ?1 AND org_id = ?2",
                params![sandbox_id, org_id],
                |r| {
                    Ok(SbxRow {
                        node_id: r.get(0)?,
                        state: r.get(1)?,
                        cpus: r.get(2)?,
                        memory_mb: r.get(3)?,
                        disk_gb: r.get(4)?,
                        gpu_type: r.get(5)?,
                        gpu_count: r.get(6)?,
                        created_at: r.get(7)?,
                        last_metered_at: r.get(8)?,
                    })
                },
            )
            .optional()?;
        let Some(row) = row else {
            return Err(StoreError::NotFound(format!(
                "sandbox '{sandbox_id}' not found"
            )));
        };

        let was_active = is_active_state(&row.state);
        let will_be_active = is_active_state(new_state);
        let was_deleted = row.state == "deleted";
        let will_be_deleted = new_state == "deleted";

        let metered = if meter_elapsed && was_active && !will_be_active {
            let anchor = row.last_metered_at.max(row.created_at);
            let elapsed = u64::try_from(now.saturating_sub(anchor)).unwrap_or(0).max(1);
            let meter_input = UsageMeterInput {
                cpus: row.cpus,
                memory_mb: row.memory_mb,
                disk_gb: row.disk_gb,
                gpu_type: row.gpu_type.clone(),
                gpu_count: row.gpu_count,
                egress_mb: 0,
                duration_secs: elapsed,
            };
            Some(insert_usage_meter_tx(
                &tx,
                org_id,
                Some(sandbox_id),
                &meter_input,
                now,
            )?)
        } else {
            None
        };

        if was_active && !will_be_active {
            tx.execute(
                "UPDATE nodes
                 SET used_cpus = MAX(0, used_cpus - ?1),
                     used_memory_mb = MAX(0, used_memory_mb - ?2),
                     used_gpus = MAX(0, used_gpus - ?3)
                 WHERE id = ?4",
                params![row.cpus, row.memory_mb, row.gpu_count, row.node_id],
            )?;
        } else if !was_active && will_be_active && !was_deleted {
            tx.execute(
                "UPDATE nodes
                 SET used_cpus = used_cpus + ?1,
                     used_memory_mb = used_memory_mb + ?2,
                     used_gpus = used_gpus + ?3
                 WHERE id = ?4",
                params![row.cpus, row.memory_mb, row.gpu_count, row.node_id],
            )?;
        }

        if !was_deleted && will_be_deleted {
            tx.execute(
                "UPDATE nodes SET used_disk_gb = MAX(0, used_disk_gb - ?1) WHERE id = ?2",
                params![row.disk_gb, row.node_id],
            )?;
        }

        tx.execute(
            "UPDATE sandboxes_index SET state = ?1, last_metered_at = ?2 WHERE sandbox_id = ?3 AND org_id = ?4",
            params![new_state, now, sandbox_id, org_id],
        )?;
        tx.commit()?;
        Ok(metered)
    }

    /// Updates a sandbox's indexed CPU and memory allocation after a successful `/resize`.
    ///
    /// # Errors
    /// Returns [`StoreError::NotFound`] if the sandbox is missing from `org_id`.
    pub fn update_sandbox_resources(
        &self,
        org_id: &str,
        sandbox_id: &str,
        new_cpus: u32,
        new_memory_mb: u32,
    ) -> Result<(), StoreError> {
        let mut conn = self.lock();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let existing: Option<(String, String, u32, u32)> = tx
            .query_row(
                "SELECT node_id, state, cpus, memory_mb FROM sandboxes_index WHERE sandbox_id = ?1 AND org_id = ?2",
                params![sandbox_id, org_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        let Some((node_id, state, old_cpus, old_mem)) = existing else {
            return Err(StoreError::NotFound(format!(
                "sandbox '{sandbox_id}' not found"
            )));
        };

        tx.execute(
            "UPDATE sandboxes_index SET cpus = ?1, memory_mb = ?2 WHERE sandbox_id = ?3 AND org_id = ?4",
            params![new_cpus, new_memory_mb, sandbox_id, org_id],
        )?;

        if is_active_state(&state) {
            let cpu_delta = i64::from(new_cpus) - i64::from(old_cpus);
            let mem_delta = i64::from(new_memory_mb) - i64::from(old_mem);
            tx.execute(
                "UPDATE nodes
                 SET used_cpus = MAX(0, used_cpus + ?1),
                     used_memory_mb = MAX(0, used_memory_mb + ?2)
                 WHERE id = ?3",
                params![cpu_delta, mem_delta, node_id],
            )?;
        }

        tx.commit()?;
        Ok(())
    }

    /// Adds a snapshot ID to a node's cached `snapshots` list if not already present.
    ///
    /// # Errors
    /// Returns [`StoreError::Sqlite`] or [`StoreError::NotFound`].
    pub fn add_node_snapshot(&self, node_id: &str, snapshot_id: &str) -> Result<(), StoreError> {
        let conn = self.lock();
        let mut node = get_node_by_id(&conn, node_id)?;
        if !node.snapshots.iter().any(|s| s == snapshot_id) {
            node.snapshots.push(snapshot_id.to_owned());
            let json = to_json(&node.snapshots)?;
            conn.execute(
                "UPDATE nodes SET snapshots = ?1 WHERE id = ?2",
                params![json, node_id],
            )?;
        }
        Ok(())
    }

    /// Removes a snapshot ID from a node's cached `snapshots` list if present.
    ///
    /// # Errors
    /// Returns [`StoreError::Sqlite`] or [`StoreError::NotFound`].
    pub fn remove_node_snapshot(&self, node_id: &str, snapshot_id: &str) -> Result<(), StoreError> {
        let conn = self.lock();
        let mut node = get_node_by_id(&conn, node_id)?;
        let before = node.snapshots.len();
        node.snapshots.retain(|s| s != snapshot_id);
        if node.snapshots.len() != before {
            let json = to_json(&node.snapshots)?;
            conn.execute(
                "UPDATE nodes SET snapshots = ?1 WHERE id = ?2",
                params![json, node_id],
            )?;
        }
        Ok(())
    }

    /// Aggregates cached snapshot IDs across all healthy online compute nodes.
    ///
    /// # Errors
    /// Returns [`StoreError::Sqlite`] on query failure.
    pub fn list_fleet_snapshots(
        &self,
        heartbeat_ttl_secs: i64,
    ) -> Result<Vec<FleetSnapshotSummary>, StoreError> {
        let now = now_unix();
        let ttl = heartbeat_ttl_secs.max(0);
        let conn = self.lock();
        let nodes = load_all_nodes(&conn)?;
        let mut by_snapshot: BTreeMap<String, (BTreeSet<String>, BTreeSet<String>)> = BTreeMap::new();
        for node in nodes {
            if !is_node_healthy(&node, now, ttl) {
                continue;
            }
            for snap_id in node.snapshots {
                let entry = by_snapshot.entry(snap_id).or_default();
                entry.0.insert(node.id.clone());
                entry.1.insert(node.region.clone());
            }
        }
        Ok(by_snapshot
            .into_iter()
            .map(|(id, (node_ids, regions))| FleetSnapshotSummary {
                id,
                node_ids: node_ids.into_iter().collect(),
                regions: regions.into_iter().collect(),
            })
            .collect())
    }

    /// Selects a healthy online node for `POST /v1/snapshots/import` (respecting optional `region`).
    ///
    /// # Errors
    /// Returns [`StoreError::NoCapacity`] if no healthy online node matches, or [`StoreError::Sqlite`]/[`StoreError::Crypto`].
    pub fn select_node_for_snapshot_import(
        &self,
        region: Option<&str>,
        strict_region: bool,
        heartbeat_ttl_secs: i64,
    ) -> Result<(FleetNode, Option<String>), StoreError> {
        let now = now_unix();
        let ttl = heartbeat_ttl_secs.max(0);
        let conn = self.lock();
        let nodes = load_all_nodes(&conn)?;
        let decision = select_node(
            &nodes,
            &PlacementRequest {
                region: region.map(str::to_owned),
                strict_region,
                cpus: 0,
                memory_mb: 0,
                disk_gb: 0,
                gpu_type: None,
                gpu_count: 0,
                snapshot_id: None,
                fork_source_node_id: None,
                now_unix: now,
                heartbeat_ttl_secs: ttl,
            },
        )?;
        let node = get_node_by_id(&conn, &decision.node_id)?;
        let bearer = decrypt_node_api_key(&conn, &self.master_key, &node.id)?;
        Ok((node, bearer))
    }

    /// Resolves target healthy online node(s) for `DELETE /v1/snapshots/{id}`:
    /// all healthy online nodes caching `snapshot_id`, or the first healthy online node if none cache it.
    ///
    /// # Errors
    /// Returns [`StoreError::NoCapacity`] if no healthy online nodes are available.
    pub fn find_nodes_for_snapshot_delete(
        &self,
        snapshot_id: &str,
        heartbeat_ttl_secs: i64,
    ) -> Result<Vec<(FleetNode, Option<String>)>, StoreError> {
        let now = now_unix();
        let ttl = heartbeat_ttl_secs.max(0);
        let conn = self.lock();
        let nodes = load_all_nodes(&conn)?;
        let checked_nodes = nodes.len();
        let healthy: Vec<FleetNode> = nodes
            .into_iter()
            .filter(|n| is_node_healthy(n, now, ttl))
            .collect();

        let holders: Vec<FleetNode> = healthy
            .iter()
            .filter(|n| n.snapshots.iter().any(|s| s == snapshot_id))
            .cloned()
            .collect();

        let selected = if holders.is_empty() {
            healthy.into_iter().take(1).collect()
        } else {
            holders
        };

        if selected.is_empty() {
            return Err(StoreError::NoCapacity(NoEligibleNode {
                checked_nodes,
                message: "no healthy online fleet nodes available for snapshot deletion".into(),
            }));
        }

        let mut out = Vec::with_capacity(selected.len());
        for node in selected {
            let bearer = decrypt_node_api_key(&conn, &self.master_key, &node.id)?;
            out.push((node, bearer));
        }
        Ok(out)
    }

    // ---------- Team Memberships ----------

    /// Looks up a user's [`MemberRole`] inside `org_id`.
    ///
    /// # Errors
    /// Returns [`StoreError::Sqlite`] on query failure.
    pub fn get_member_role(
        &self,
        org_id: &str,
        user_id: &str,
    ) -> Result<Option<MemberRole>, StoreError> {
        let conn = self.lock();
        let raw: Option<String> = conn
            .query_row(
                "SELECT role FROM memberships WHERE org_id = ?1 AND user_id = ?2",
                params![org_id, user_id],
                |r| r.get(0),
            )
            .optional()?;
        raw.map(|r| {
            MemberRole::from_str(&r).map_err(|err| StoreError::Conflict {
                code: "invalid_member_role",
                message: err,
            })
        })
        .transpose()
    }

    /// Lists all members of `org_id` along with their email, name, and role.
    ///
    /// # Errors
    /// Returns [`StoreError::Sqlite`] on query failure.
    pub fn list_org_members(&self, org_id: &str) -> Result<Vec<OrgMember>, StoreError> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT u.id, u.email, u.name, m.org_id, m.role, m.created_at
             FROM memberships m
             JOIN users u ON u.id = m.user_id
             WHERE m.org_id = ?1
             ORDER BY m.created_at ASC, u.email ASC",
        )?;
        let rows = stmt.query_map(params![org_id], row_to_org_member)?;
        let mut out = Vec::new();
        for item in rows {
            out.push(item?);
        }
        Ok(out)
    }

    /// Adds or updates a member's role (`owner|admin|member`) in `org_id`.
    ///
    /// Resolves the target user by `user_id` or `email` (provisioning a user record if an
    /// unrecognized valid email is supplied). Prevents demoting the last `owner` of an org.
    ///
    /// # Errors
    /// Returns [`StoreError::Invalid`], [`StoreError::NotFound`], or [`StoreError::Conflict`].
    pub fn upsert_org_member(
        &self,
        org_id: &str,
        user_id: Option<&str>,
        email: Option<&str>,
        name: Option<&str>,
        role: MemberRole,
    ) -> Result<UpsertedOrgMember, StoreError> {
        let now = now_unix();
        let mut conn = self.lock();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;

        let (resolved_uid, resolved_email, resolved_name) =
            resolve_or_create_member_user_tx(&tx, user_id, email, name, now)?;

        let existing_role: Option<MemberRole> = tx
            .query_row(
                "SELECT role FROM memberships WHERE org_id = ?1 AND user_id = ?2",
                params![org_id, resolved_uid],
                |r| r.get::<_, String>(0),
            )
            .optional()?
            .map(|r| {
                MemberRole::from_str(&r).map_err(|err| StoreError::Conflict {
                    code: "invalid_member_role",
                    message: err,
                })
            })
            .transpose()?;

        if existing_role == Some(MemberRole::Owner) && role != MemberRole::Owner {
            let owner_count: i64 = tx.query_row(
                "SELECT COUNT(*) FROM memberships WHERE org_id = ?1 AND role = 'owner'",
                params![org_id],
                |r| r.get(0),
            )?;
            if owner_count <= 1 {
                return Err(StoreError::Conflict {
                    code: "last_owner",
                    message: "cannot demote the last owner of an organization".into(),
                });
            }
        }

        let created = existing_role.is_none();
        tx.execute(
            "INSERT INTO memberships(user_id, org_id, role, created_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(user_id, org_id) DO UPDATE SET role = excluded.role",
            params![resolved_uid, org_id, role.as_str(), now],
        )?;

        let member_created_at: i64 = tx.query_row(
            "SELECT created_at FROM memberships WHERE org_id = ?1 AND user_id = ?2",
            params![org_id, resolved_uid],
            |r| r.get(0),
        )?;
        tx.commit()?;

        Ok(UpsertedOrgMember {
            member: OrgMember {
                user_id: resolved_uid,
                email: resolved_email,
                name: resolved_name,
                org_id: org_id.to_owned(),
                role,
                created_at: format_rfc3339(member_created_at),
            },
            created,
            previous_role: existing_role,
        })
    }

    // ---------- Immutable Audit Log ----------

    /// Appends an immutable entry to `audit_logs`.
    ///
    /// # Errors
    /// Returns [`StoreError::Sqlite`] or [`StoreError::Crypto`].
    pub fn record_audit_log(
        &self,
        org_id: &str,
        actor: &str,
        action: &str,
        target_id: Option<&str>,
        metadata: &serde_json::Value,
    ) -> Result<AuditLogEntry, StoreError> {
        let id = generate_id("aud")?;
        let now = now_unix();
        let meta_json = to_json(metadata)?;
        let conn = self.lock();
        conn.execute(
            "INSERT INTO audit_logs(id, org_id, actor, action, target_id, metadata, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![id, org_id, actor, action, target_id, meta_json, now],
        )?;
        Ok(AuditLogEntry {
            id,
            org_id: org_id.to_owned(),
            actor: actor.to_owned(),
            action: action.to_owned(),
            target_id: target_id.map(str::to_owned),
            metadata: metadata.clone(),
            created_at: format_rfc3339(now),
        })
    }

    /// Lists immutable audit logs for `org_id` (newest first), optionally filtered by `action`.
    ///
    /// # Errors
    /// Returns [`StoreError::Sqlite`] on query failure.
    pub fn list_audit_logs(
        &self,
        org_id: &str,
        action: Option<&str>,
        limit: u32,
    ) -> Result<Vec<AuditLogEntry>, StoreError> {
        let capped = i64::from(limit.clamp(1, 500));
        let conn = self.lock();
        let mut out = Vec::new();
        if let Some(act) = action {
            let mut stmt = conn.prepare(
                "SELECT id, org_id, actor, action, target_id, metadata, created_at
                 FROM audit_logs
                 WHERE org_id = ?1 AND action = ?2
                 ORDER BY created_at DESC, rowid DESC
                 LIMIT ?3",
            )?;
            let rows = stmt.query_map(params![org_id, act, capped], row_to_audit_log)?;
            for item in rows {
                out.push(item?);
            }
        } else {
            let mut stmt = conn.prepare(
                "SELECT id, org_id, actor, action, target_id, metadata, created_at
                 FROM audit_logs
                 WHERE org_id = ?1
                 ORDER BY created_at DESC, rowid DESC
                 LIMIT ?2",
            )?;
            let rows = stmt.query_map(params![org_id, capped], row_to_audit_log)?;
            for item in rows {
                out.push(item?);
            }
        }
        Ok(out)
    }

    // ---------- Webhook Delivery Receipts ----------

    /// Lists decrypted webhooks for `org_id` whose event subscriptions match `event`.
    ///
    /// # Errors
    /// Returns [`StoreError::Crypto`] or [`StoreError::Sqlite`].
    pub fn list_subscribed_webhooks(
        &self,
        org_id: &str,
        event: &str,
    ) -> Result<Vec<SubscribedWebhook>, StoreError> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT id, url, events, secret_enc, secret_nonce
             FROM webhooks
             WHERE org_id = ?1",
        )?;
        let rows = stmt.query_map(params![org_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                from_json::<Vec<String>>(r, 2)?,
                r.get::<_, Vec<u8>>(3)?,
                r.get::<_, Vec<u8>>(4)?,
            ))
        })?;

        let mut out = Vec::new();
        for row in rows {
            let (webhook_id, url, events, ciphertext, nonce) = row?;
            if !webhook_matches_event(&events, event) {
                continue;
            }
            let aad = webhook_aad(org_id, &webhook_id);
            let secret_bytes = decrypt_with_aad(
                &self.master_key,
                &EncryptedBlob { ciphertext, nonce },
                aad.as_bytes(),
            )?;
            let signing_secret =
                String::from_utf8(secret_bytes).map_err(|_| CryptoError::DecryptFailed)?;
            out.push(SubscribedWebhook {
                webhook_id,
                org_id: org_id.to_owned(),
                url,
                signing_secret,
            });
        }
        Ok(out)
    }

    /// Logs a webhook delivery attempt into `webhook_deliveries`.
    ///
    /// # Errors
    /// Returns [`StoreError::Sqlite`] or [`StoreError::Crypto`].
    pub fn record_webhook_delivery(
        &self,
        webhook_id: &str,
        event: &str,
        status_code: Option<u16>,
        attempts: u32,
        ok: bool,
        error: Option<&str>,
    ) -> Result<WebhookDelivery, StoreError> {
        let id = generate_id("whd")?;
        let now = now_unix();
        let status_i64 = status_code.map(i64::from);
        let ok_i64 = i64::from(ok);
        let conn = self.lock();
        conn.execute(
            "INSERT INTO webhook_deliveries(
                id, webhook_id, event, status_code, attempts, ok, error, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![id, webhook_id, event, status_i64, attempts, ok_i64, error, now],
        )?;
        Ok(WebhookDelivery {
            id,
            webhook_id: webhook_id.to_owned(),
            event: event.to_owned(),
            status_code,
            attempts,
            ok,
            error: error.map(str::to_owned),
            created_at: format_rfc3339(now),
        })
    }

    /// Lists delivery receipts for `webhook_id` within `org_id` (newest first).
    ///
    /// # Errors
    /// Returns [`StoreError::NotFound`] if the webhook does not belong to `org_id`.
    pub fn list_webhook_deliveries(
        &self,
        org_id: &str,
        webhook_id: &str,
        limit: u32,
    ) -> Result<Vec<WebhookDelivery>, StoreError> {
        let capped = i64::from(limit.clamp(1, 500));
        let conn = self.lock();
        let exists: Option<String> = conn
            .query_row(
                "SELECT id FROM webhooks WHERE id = ?1 AND org_id = ?2",
                params![webhook_id, org_id],
                |r| r.get(0),
            )
            .optional()?;
        if exists.is_none() {
            return Err(StoreError::NotFound(format!(
                "webhook '{webhook_id}' not found in organization"
            )));
        }
        let mut stmt = conn.prepare(
            "SELECT id, webhook_id, event, status_code, attempts, ok, error, created_at
             FROM webhook_deliveries
             WHERE webhook_id = ?1
             ORDER BY created_at DESC, rowid DESC
             LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![webhook_id, capped], row_to_webhook_delivery)?;
        let mut out = Vec::new();
        for item in rows {
            out.push(item?);
        }
        Ok(out)
    }

    /// Lightweight read-only lookup resolving a valid (non-revoked, non-expired) API key
    /// to its `(org_id, Plan)` for per-organization rate limiting.
    ///
    /// Returns `None` if the key does not exist, is revoked, or has expired so that the
    /// downstream route handler produces the authoritative `401` response.
    #[must_use]
    pub fn lookup_org_plan_for_api_key(&self, raw_key: &str) -> Option<(String, Plan)> {
        let key_hash = sha256_hex(raw_key.as_bytes());
        let now = now_unix();
        let conn = self.lock();
        let row: Option<(String, String, Option<i64>, Option<i64>)> = conn
            .query_row(
                "SELECT k.org_id, o.plan, k.expires_at, k.revoked_at
                 FROM api_keys k
                 JOIN orgs o ON o.id = k.org_id
                 WHERE k.key_hash = ?1",
                params![key_hash],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()
            .ok()?;

        let (org_id, plan_str, expires_at, revoked_at) = row?;
        if revoked_at.is_some() {
            return None;
        }
        if let Some(exp) = expires_at
            && now >= exp
        {
            return None;
        }
        let plan = Plan::from_str(&plan_str).unwrap_or(Plan::Free);
        Some((org_id, plan))
    }

    /// Resolves an organization's [`Plan`] by `org_id`, returning `None` if not found.
    #[must_use]
    pub fn get_org_plan(&self, org_id: &str) -> Option<Plan> {
        let conn = self.lock();
        let plan_str: Option<String> = conn
            .query_row(
                "SELECT plan FROM orgs WHERE id = ?1",
                params![org_id],
                |r| r.get(0),
            )
            .optional()
            .ok()?;
        Some(Plan::from_str(&plan_str?).unwrap_or(Plan::Free))
    }

    /// Collects consistent org, fleet-node, and sandbox counts for Prometheus `/metrics`.
    ///
    /// # Errors
    /// Returns [`StoreError::Sqlite`] on database query failure.
    pub fn metrics_snapshot(
        &self,
        heartbeat_ttl_secs: i64,
    ) -> Result<StoreMetricsSnapshot, StoreError> {
        let now = now_unix();
        let conn = self.lock();

        let orgs_raw: i64 = conn.query_row("SELECT COUNT(*) FROM orgs", [], |r| r.get(0))?;
        let orgs_total = u64::try_from(orgs_raw).unwrap_or(0);

        let mut nodes_by_status = BTreeMap::new();
        nodes_by_status.insert("online".to_owned(), 0);
        nodes_by_status.insert("draining".to_owned(), 0);
        nodes_by_status.insert("offline".to_owned(), 0);

        let mut node_stmt = conn.prepare("SELECT status, last_heartbeat FROM nodes")?;
        let node_rows = node_stmt.query_map([], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
        })?;
        for row in node_rows {
            let (status, last_heartbeat) = row?;
            let effective = if status == "online"
                && heartbeat_ttl_secs > 0
                && now.saturating_sub(last_heartbeat) > heartbeat_ttl_secs
            {
                "offline".to_owned()
            } else {
                status
            };
            *nodes_by_status.entry(effective).or_insert(0) += 1;
        }

        let mut sandboxes_by_state = BTreeMap::new();
        sandboxes_by_state.insert("running".to_owned(), 0);
        sandboxes_by_state.insert("paused".to_owned(), 0);
        sandboxes_by_state.insert("deleted".to_owned(), 0);

        let mut sbx_stmt =
            conn.prepare("SELECT state, COUNT(*) FROM sandboxes_index GROUP BY state")?;
        let sbx_rows = sbx_stmt.query_map([], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
        })?;
        for row in sbx_rows {
            let (state, count) = row?;
            let count_u64 = u64::try_from(count).unwrap_or(0);
            *sandboxes_by_state.entry(state).or_insert(0) += count_u64;
        }

        Ok(StoreMetricsSnapshot {
            orgs_total,
            nodes_by_status,
            sandboxes_by_state,
        })
    }
}

fn insert_org_tx(
    tx: &Transaction<'_>,
    org_id: &str,
    slug: &str,
    name: &str,
    plan: Plan,
    now: i64,
) -> Result<Org, StoreError> {
    tx.execute(
        "INSERT INTO orgs(id, slug, name, plan, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![org_id, slug, name, plan.as_str(), now],
    )
    .map_err(|err| map_unique_err(err, "org_slug_exists", "an organization with that slug already exists"))?;

    let limits = plan.limits();
    if limits.included_credits_microdollars > 0 {
        let grant_id = generate_id("grt")?;
        let desc = format!("Included credits for '{}' plan", plan.as_str());
        tx.execute(
            "INSERT INTO credit_ledger(id, org_id, delta_microdollars, kind, description, reference_id, created_at)
             VALUES (?1, ?2, ?3, 'plan_grant', ?4, NULL, ?5)",
            params![grant_id, org_id, limits.included_credits_microdollars, desc, now],
        )?;
    }

    Ok(Org {
        id: org_id.to_owned(),
        slug: slug.to_owned(),
        name: name.to_owned(),
        plan,
        limits,
        created_at: format_rfc3339(now),
    })
}

fn insert_api_key_tx(
    tx: &Transaction<'_>,
    org_id: &str,
    user_id: Option<&str>,
    name: &str,
    scopes: &[String],
    expires_at: Option<i64>,
    now: i64,
) -> Result<CreatedApiKey, StoreError> {
    let key_id = generate_id("key")?;
    let raw_key = generate_api_key()?;
    let prefix = api_key_prefix(&raw_key);
    let key_hash = sha256_hex(raw_key.as_bytes());
    let scopes_json = to_json(scopes)?;

    tx.execute(
        "INSERT INTO api_keys(id, org_id, user_id, name, prefix, key_hash, scopes, created_at, expires_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            key_id,
            org_id,
            user_id,
            name,
            prefix,
            key_hash,
            scopes_json,
            now,
            expires_at,
        ],
    )?;

    Ok(CreatedApiKey {
        api_key: raw_key,
        key: ApiKeyInfo {
            id: key_id,
            org_id: org_id.to_owned(),
            workspace_id: org_id.to_owned(),
            user_id: user_id.map(str::to_owned),
            name: name.to_owned(),
            prefix,
            scopes: scopes.to_vec(),
            created_at: format_rfc3339(now),
            expires_at: expires_at.map(format_rfc3339),
            revoked_at: None,
            last_used_at: None,
        },
    })
}

fn get_org_by_id_or_slug(conn: &Connection, id_or_slug: &str) -> Result<Org, StoreError> {
    let found: Option<Org> = conn
        .query_row(
            "SELECT id, slug, name, plan, created_at
             FROM orgs
             WHERE id = ?1 OR slug = ?1",
            params![id_or_slug],
            row_to_org,
        )
        .optional()?;
    found.ok_or_else(|| StoreError::NotFound(format!("organization '{id_or_slug}' not found")))
}

fn credit_balance_tx(conn: &Connection, org_id: &str) -> Result<i64, StoreError> {
    let balance: i64 = conn.query_row(
        "SELECT COALESCE(SUM(delta_microdollars), 0) FROM credit_ledger WHERE org_id = ?1",
        params![org_id],
        |r| r.get(0),
    )?;
    Ok(balance)
}

fn sandbox_counts_tx(conn: &Connection, org_id: &str) -> Result<(u32, u32), StoreError> {
    let (total, running): (i64, i64) = conn.query_row(
        "SELECT
            COUNT(*) FILTER (WHERE state != 'deleted'),
            COUNT(*) FILTER (WHERE state IN ('starting', 'running'))
         FROM sandboxes_index
         WHERE org_id = ?1",
        params![org_id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    Ok((
        u32::try_from(total).unwrap_or(u32::MAX),
        u32::try_from(running).unwrap_or(u32::MAX),
    ))
}

fn get_node_by_id(conn: &Connection, node_id: &str) -> Result<FleetNode, StoreError> {
    let found: Option<FleetNode> = conn
        .query_row(
            "SELECT id, region, url, total_cpus, used_cpus, total_memory_mb, used_memory_mb,
                    total_disk_gb, used_disk_gb, gpu_type, gpu_count, used_gpus, gpu_available,
                    tags, snapshots, status, last_heartbeat
             FROM nodes
             WHERE id = ?1",
            params![node_id],
            row_to_fleet_node,
        )
        .optional()?;
    found.ok_or_else(|| StoreError::NotFound(format!("node '{node_id}' not found")))
}

fn load_all_nodes(conn: &Connection) -> Result<Vec<FleetNode>, StoreError> {
    let mut stmt = conn.prepare(
        "SELECT id, region, url, total_cpus, used_cpus, total_memory_mb, used_memory_mb,
                total_disk_gb, used_disk_gb, gpu_type, gpu_count, used_gpus, gpu_available,
                tags, snapshots, status, last_heartbeat
         FROM nodes
         ORDER BY id ASC",
    )?;
    let rows = stmt.query_map([], row_to_fleet_node)?;
    let mut out = Vec::new();
    for item in rows {
        out.push(item?);
    }
    Ok(out)
}

fn row_to_org(row: &Row<'_>) -> rusqlite::Result<Org> {
    let plan_str: String = row.get(3)?;
    let plan = Plan::from_str(&plan_str)
        .map_err(|err| rusqlite::Error::FromSqlConversionFailure(3, Type::Text, err.into()))?;
    let created_at: i64 = row.get(4)?;
    Ok(Org {
        id: row.get(0)?,
        slug: row.get(1)?,
        name: row.get(2)?,
        plan,
        limits: plan.limits(),
        created_at: format_rfc3339(created_at),
    })
}

fn row_to_org_summary(row: &Row<'_>) -> rusqlite::Result<OrgSummary> {
    let org = row_to_org(row)?;
    let role_str: String = row.get(5)?;
    let role = MemberRole::from_str(&role_str)
        .map_err(|err| rusqlite::Error::FromSqlConversionFailure(5, Type::Text, err.into()))?;
    Ok(OrgSummary { org, role })
}

fn row_to_api_key_info(row: &Row<'_>) -> rusqlite::Result<ApiKeyInfo> {
    let org_id: String = row.get(1)?;
    let scopes: Vec<String> = from_json(row, 5)?;
    let created_at: i64 = row.get(6)?;
    let expires_at: Option<i64> = row.get(7)?;
    let revoked_at: Option<i64> = row.get(8)?;
    let last_used_at: Option<i64> = row.get(9)?;
    Ok(ApiKeyInfo {
        id: row.get(0)?,
        workspace_id: org_id.clone(),
        org_id,
        user_id: row.get(2)?,
        name: row.get(3)?,
        prefix: row.get(4)?,
        scopes,
        created_at: format_rfc3339(created_at),
        expires_at: expires_at.map(format_rfc3339),
        revoked_at: revoked_at.map(format_rfc3339),
        last_used_at: last_used_at.map(format_rfc3339),
    })
}

fn row_to_org_secret_meta(row: &Row<'_>) -> rusqlite::Result<OrgSecretMeta> {
    let allowed_hosts: Vec<String> = from_json(row, 3)?;
    let created_at: i64 = row.get(5)?;
    let updated_at: i64 = row.get(6)?;
    Ok(OrgSecretMeta {
        id: row.get(0)?,
        org_id: row.get(1)?,
        name: row.get(2)?,
        allowed_hosts,
        placeholder: row.get(4)?,
        created_at: format_rfc3339(created_at),
        updated_at: format_rfc3339(updated_at),
    })
}

fn row_to_fleet_node(row: &Row<'_>) -> rusqlite::Result<FleetNode> {
    let gpu_available_flag: i64 = row.get(12)?;
    let tags: serde_json::Value = from_json(row, 13)?;
    let snapshots: Vec<String> = from_json(row, 14)?;
    let status_str: String = row.get(15)?;
    let status = NodeStatus::from_str(&status_str)
        .map_err(|err| rusqlite::Error::FromSqlConversionFailure(15, Type::Text, err.into()))?;
    Ok(FleetNode {
        id: row.get(0)?,
        region: row.get(1)?,
        url: row.get(2)?,
        total_cpus: row.get(3)?,
        used_cpus: row.get(4)?,
        total_memory_mb: row.get(5)?,
        used_memory_mb: row.get(6)?,
        total_disk_gb: row.get(7)?,
        used_disk_gb: row.get(8)?,
        gpu_type: row.get(9)?,
        gpu_count: row.get(10)?,
        used_gpus: row.get(11)?,
        gpu_available: gpu_available_flag != 0,
        tags,
        snapshots,
        status,
        last_heartbeat: row.get(16)?,
    })
}

fn get_template_by_id_conn(
    conn: &Connection,
    org_id: &str,
    template_id: &str,
) -> Result<SandboxTemplate, StoreError> {
    let found: Option<SandboxTemplate> = conn
        .query_row(
            "SELECT id, org_id, name, description, image, cpus, memory_mb, disk_mb,
                    timeout_minutes, auto_suspend_seconds, internet, allow_hosts_json,
                    blood_browser, env_json, default_ports_json, created_at, updated_at
             FROM sandbox_templates
             WHERE id = ?1 AND org_id = ?2",
            params![template_id, org_id],
            row_to_sandbox_template,
        )
        .optional()?;
    found.ok_or_else(|| StoreError::NotFound(format!("sandbox template '{template_id}' not found")))
}

fn row_to_sandbox_template(row: &Row<'_>) -> rusqlite::Result<SandboxTemplate> {
    let auto_suspend_raw: Option<i64> = row.get(9)?;
    let internet_flag: i64 = row.get(10)?;
    let allow_hosts: Vec<String> = from_json(row, 11)?;
    let blood_browser_flag: i64 = row.get(12)?;
    let env: BTreeMap<String, String> = from_json(row, 13)?;
    let default_ports: Vec<u16> = from_json(row, 14)?;
    let created_at: i64 = row.get(15)?;
    let updated_at: i64 = row.get(16)?;
    Ok(SandboxTemplate {
        id: row.get(0)?,
        org_id: row.get(1)?,
        name: row.get(2)?,
        description: row.get(3)?,
        image: row.get(4)?,
        cpus: row.get(5)?,
        memory_mb: row.get(6)?,
        disk_mb: row.get(7)?,
        timeout_minutes: row.get(8)?,
        auto_suspend_seconds: auto_suspend_raw.and_then(|v| u64::try_from(v).ok()),
        internet: internet_flag != 0,
        allow_hosts,
        blood_browser: blood_browser_flag != 0,
        env,
        default_ports,
        created_at: format_rfc3339(created_at),
        updated_at: format_rfc3339(updated_at),
    })
}

fn validate_template_name(raw: &str) -> Result<&str, StoreError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 128 {
        return Err(StoreError::Invalid {
            code: "invalid_template_name",
            message: "template name must be between 1 and 128 characters".into(),
        });
    }
    Ok(trimmed)
}

fn validate_template_resources(
    cpus: u32,
    memory_mb: u32,
    disk_mb: u32,
    timeout_minutes: Option<u32>,
) -> Result<(), StoreError> {
    if cpus == 0 || memory_mb == 0 || disk_mb == 0 {
        return Err(StoreError::Invalid {
            code: "invalid_template_resources",
            message: "template cpus, memory_mb, and disk_mb must all be positive".into(),
        });
    }
    if timeout_minutes == Some(0) {
        return Err(StoreError::Invalid {
            code: "invalid_template_resources",
            message: "template timeout_minutes must be positive when specified".into(),
        });
    }
    Ok(())
}

fn normalize_optional_str(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn validate_node_tags(tags: &serde_json::Value) -> Result<(), StoreError> {
    match tags {
        serde_json::Value::Array(items) => {
            if items.iter().all(|v| v.as_str().is_some()) {
                Ok(())
            } else {
                Err(StoreError::Invalid {
                    code: "invalid_tags",
                    message: "tags array must contain only strings".into(),
                })
            }
        }
        serde_json::Value::Object(_) => Ok(()),
        _ => Err(StoreError::Invalid {
            code: "invalid_tags",
            message: "tags must be a JSON array of strings or a JSON object".into(),
        }),
    }
}

fn row_to_usage_event(row: &Row<'_>) -> rusqlite::Result<UsageEvent> {
    let egress_i64: i64 = row.get(8)?;
    let duration_i64: i64 = row.get(9)?;
    let cost: i64 = row.get(10)?;
    let recorded_at: i64 = row.get(11)?;
    Ok(UsageEvent {
        id: row.get(0)?,
        org_id: row.get(1)?,
        sandbox_id: row.get(2)?,
        cpus: row.get(3)?,
        memory_mb: row.get(4)?,
        disk_gb: row.get(5)?,
        gpu_type: row.get(6)?,
        gpu_count: row.get(7)?,
        egress_mb: u64::try_from(egress_i64).unwrap_or(0),
        duration_secs: u64::try_from(duration_i64).unwrap_or(0),
        cost_microdollars: cost,
        cost_usd: microdollars_to_usd(cost),
        recorded_at: format_rfc3339(recorded_at),
    })
}

fn row_to_ledger_entry(row: &Row<'_>) -> rusqlite::Result<CreditLedgerEntry> {
    let delta: i64 = row.get(2)?;
    let created_at: i64 = row.get(6)?;
    Ok(CreditLedgerEntry {
        id: row.get(0)?,
        org_id: row.get(1)?,
        delta_microdollars: delta,
        delta_usd: microdollars_to_usd(delta),
        kind: row.get(3)?,
        description: row.get(4)?,
        reference_id: row.get(5)?,
        created_at: format_rfc3339(created_at),
    })
}

fn row_to_webhook_info(row: &Row<'_>) -> rusqlite::Result<WebhookInfo> {
    let events: Vec<String> = from_json(row, 3)?;
    let created_at: i64 = row.get(4)?;
    Ok(WebhookInfo {
        id: row.get(0)?,
        org_id: row.get(1)?,
        url: row.get(2)?,
        events,
        created_at: format_rfc3339(created_at),
    })
}

fn from_json<T: DeserializeOwned>(row: &Row<'_>, idx: usize) -> rusqlite::Result<T> {
    let raw: String = row.get(idx)?;
    serde_json::from_str(&raw)
        .map_err(|err| rusqlite::Error::FromSqlConversionFailure(idx, Type::Text, err.into()))
}

fn to_json<T: Serialize + ?Sized>(value: &T) -> Result<String, StoreError> {
    serde_json::to_string(value).map_err(|err| StoreError::Invalid {
        code: "json_encode_error",
        message: err.to_string(),
    })
}

fn resolve_slug(requested: Option<&str>, fallback_name: &str, org_id: &str) -> Result<String, StoreError> {
    if let Some(raw) = requested {
        let trimmed = raw.trim().to_ascii_lowercase();
        let valid = !trimmed.is_empty()
            && trimmed
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            && !trimmed.starts_with('-')
            && !trimmed.ends_with('-');
        if !valid {
            return Err(StoreError::Invalid {
                code: "invalid_slug",
                message: "org slug must contain lowercase letters, digits, and interior hyphens"
                    .into(),
            });
        }
        return Ok(trimmed);
    }

    let mut slug = String::new();
    let mut prev_dash = true;
    for ch in fallback_name.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash {
            slug.push('-');
            prev_dash = true;
        }
    }
    while slug.ends_with('-') {
        slug.pop();
    }
    let suffix = org_id
        .rsplit_once('_')
        .map_or(org_id, |(_, hex)| &hex[..hex.len().min(6)]);
    if slug.is_empty() {
        Ok(format!("org-{suffix}"))
    } else {
        Ok(format!("{slug}-{suffix}"))
    }
}

fn map_unique_err(err: rusqlite::Error, code: &'static str, message: &str) -> StoreError {
    if let rusqlite::Error::SqliteFailure(sqlite_err, _) = &err
        && sqlite_err.code == ErrorCode::ConstraintViolation
    {
        return StoreError::Conflict {
            code,
            message: message.to_owned(),
        };
    }
    StoreError::Sqlite(err)
}

fn secret_aad(org_id: &str, name: &str) -> String {
    format!("smortbox-cloud:org_secret:{org_id}:{name}")
}

fn claim_aad(claim_id: &str) -> String {
    format!("smortbox-cloud:agent_claim:{claim_id}")
}

fn webhook_aad(org_id: &str, webhook_id: &str) -> String {
    format!("smortbox-cloud:webhook:{org_id}:{webhook_id}")
}

fn node_api_key_aad(node_id: &str) -> String {
    format!("smortbox-cloud:node_api_key:{node_id}")
}

fn ensure_column(
    conn: &Connection,
    table: &str,
    column: &str,
    definition: &str,
) -> Result<(), StoreError> {
    let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let existing: String = row.get(1)?;
        if existing == column {
            return Ok(());
        }
    }
    conn.execute(
        &format!("ALTER TABLE {table} ADD COLUMN {column} {definition}"),
        [],
    )?;
    Ok(())
}

const fn effective_gpu_count(gpu_type: Option<&str>, gpu_count: u32) -> u32 {
    if gpu_type.is_some() && gpu_count == 0 {
        1
    } else {
        gpu_count
    }
}

const fn is_node_healthy(node: &FleetNode, now: i64, ttl_secs: i64) -> bool {
    matches!(node.status, NodeStatus::Online) && !node.is_stale(now, ttl_secs)
}

fn is_active_state(state: &str) -> bool {
    matches!(state, "starting" | "running" | "pausing")
}

fn webhook_matches_event(subscribed: &[String], event: &str) -> bool {
    let event_prefix = event.split_once('.').map(|(ns, _)| ns);
    subscribed.iter().any(|pattern| {
        if pattern == "*" || pattern == event {
            return true;
        }
        if let (Some(pat_ns), Some(ev_ns)) = (pattern.strip_suffix(".*"), event_prefix) {
            return pat_ns == ev_ns;
        }
        false
    })
}

fn decrypt_node_api_key(
    conn: &Connection,
    master_key: &MasterKey,
    node_id: &str,
) -> Result<Option<String>, StoreError> {
    struct EncKeyRow {
        ciphertext: Option<Vec<u8>>,
        nonce: Option<Vec<u8>>,
    }
    let row = conn
        .query_row(
            "SELECT api_key_enc, api_key_nonce FROM nodes WHERE id = ?1",
            params![node_id],
            |r| {
                Ok(EncKeyRow {
                    ciphertext: r.get(0)?,
                    nonce: r.get(1)?,
                })
            },
        )
        .optional()?;
    let Some(EncKeyRow {
        ciphertext: Some(ciphertext),
        nonce: Some(nonce),
    }) = row
    else {
        return Ok(None);
    };
    let aad = node_api_key_aad(node_id);
    let plaintext = decrypt_with_aad(
        master_key,
        &EncryptedBlob { ciphertext, nonce },
        aad.as_bytes(),
    )?;
    let token = String::from_utf8(plaintext).map_err(|_| CryptoError::DecryptFailed)?;
    Ok(Some(token))
}

fn insert_usage_meter_tx(
    tx: &Transaction<'_>,
    org_id: &str,
    sandbox_id: Option<&str>,
    input: &UsageMeterInput,
    now: i64,
) -> Result<MeterRecordResult, StoreError> {
    let breakdown = calculate_usage_cost(input);
    let event_id = generate_id("usg")?;
    let ledger_id = generate_id("chg")?;
    let duration_i64 = i64::try_from(input.duration_secs).unwrap_or(i64::MAX);
    let egress_i64 = i64::try_from(input.egress_mb).unwrap_or(i64::MAX);

    tx.execute(
        "INSERT INTO usage_events(
            id, org_id, sandbox_id, cpus, memory_mb, disk_gb, gpu_type, gpu_count,
            egress_mb, duration_secs, cost_microdollars, recorded_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
        params![
            event_id,
            org_id,
            sandbox_id,
            input.cpus,
            input.memory_mb,
            input.disk_gb,
            input.gpu_type,
            input.gpu_count,
            egress_i64,
            duration_i64,
            breakdown.total_microdollars,
            now,
        ],
    )?;

    if breakdown.total_microdollars > 0 {
        let desc = sandbox_id.map_or_else(
            || format!("Metered usage ({}s)", input.duration_secs),
            |sbx| format!("Metered usage for {sbx} ({}s)", input.duration_secs),
        );
        tx.execute(
            "INSERT INTO credit_ledger(id, org_id, delta_microdollars, kind, description, reference_id, created_at)
             VALUES (?1, ?2, ?3, 'usage_charge', ?4, ?5, ?6)",
            params![
                ledger_id,
                org_id,
                -breakdown.total_microdollars,
                desc,
                event_id,
                now,
            ],
        )?;
    }

    let balance = credit_balance_tx(tx, org_id)?;
    Ok(MeterRecordResult {
        event: UsageEvent {
            id: event_id,
            org_id: org_id.to_owned(),
            sandbox_id: sandbox_id.map(str::to_owned),
            cpus: input.cpus,
            memory_mb: input.memory_mb,
            disk_gb: input.disk_gb,
            gpu_type: input.gpu_type.clone(),
            gpu_count: input.gpu_count,
            egress_mb: input.egress_mb,
            duration_secs: input.duration_secs,
            cost_microdollars: breakdown.total_microdollars,
            cost_usd: breakdown.total_usd,
            recorded_at: format_rfc3339(now),
        },
        breakdown,
        balance_microdollars: balance,
        balance_usd: microdollars_to_usd(balance),
    })
}

fn resolve_or_create_member_user_tx(
    tx: &Transaction<'_>,
    user_id: Option<&str>,
    email: Option<&str>,
    name: Option<&str>,
    now: i64,
) -> Result<(String, String, String), StoreError> {
    if let Some(uid) = user_id.map(str::trim).filter(|s| !s.is_empty()) {
        let found: Option<(String, String, String)> = tx
            .query_row(
                "SELECT id, email, name FROM users WHERE id = ?1",
                params![uid],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        return found.ok_or_else(|| StoreError::NotFound(format!("user '{uid}' not found")));
    }

    let Some(raw_email) = email.map(str::trim).filter(|s| !s.is_empty()) else {
        return Err(StoreError::Invalid {
            code: "invalid_member",
            message: "provide either user_id or email".into(),
        });
    };
    let normalized = raw_email.to_ascii_lowercase();
    if !normalized.contains('@') || normalized.len() < 3 {
        return Err(StoreError::Invalid {
            code: "invalid_email",
            message: "a valid email address is required".into(),
        });
    }

    if let Some(existing) = tx
        .query_row(
            "SELECT id, email, name FROM users WHERE email = ?1",
            params![normalized],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?
    {
        return Ok(existing);
    }

    let new_uid = generate_id("usr")?;
    let resolved_name = name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map_or_else(
            || {
                normalized
                    .split_once('@')
                    .map_or_else(|| normalized.clone(), |(local, _)| local.to_owned())
            },
            str::to_owned,
        );
    tx.execute(
        "INSERT INTO users(id, email, name, created_at) VALUES (?1, ?2, ?3, ?4)",
        params![new_uid, normalized, resolved_name, now],
    )?;
    Ok((new_uid, normalized, resolved_name))
}

fn row_to_indexed_sandbox(row: &Row<'_>) -> rusqlite::Result<IndexedSandbox> {
    let sandbox_id: String = row.get(0)?;
    let created_at: i64 = row.get(11)?;
    Ok(IndexedSandbox {
        id: sandbox_id.clone(),
        sandbox_id,
        org_id: row.get(1)?,
        node_id: row.get(2)?,
        region: row.get(3)?,
        name: row.get(4)?,
        state: row.get(5)?,
        cpus: row.get(6)?,
        memory_mb: row.get(7)?,
        disk_gb: row.get(8)?,
        gpu_type: row.get(9)?,
        gpu_count: row.get(10)?,
        created_at: format_rfc3339(created_at),
    })
}

fn row_to_org_member(row: &Row<'_>) -> rusqlite::Result<OrgMember> {
    let role_str: String = row.get(4)?;
    let role = MemberRole::from_str(&role_str)
        .map_err(|err| rusqlite::Error::FromSqlConversionFailure(4, Type::Text, err.into()))?;
    let created_at: i64 = row.get(5)?;
    Ok(OrgMember {
        user_id: row.get(0)?,
        email: row.get(1)?,
        name: row.get(2)?,
        org_id: row.get(3)?,
        role,
        created_at: format_rfc3339(created_at),
    })
}

fn row_to_audit_log(row: &Row<'_>) -> rusqlite::Result<AuditLogEntry> {
    let metadata: serde_json::Value = from_json(row, 5)?;
    let created_at: i64 = row.get(6)?;
    Ok(AuditLogEntry {
        id: row.get(0)?,
        org_id: row.get(1)?,
        actor: row.get(2)?,
        action: row.get(3)?,
        target_id: row.get(4)?,
        metadata,
        created_at: format_rfc3339(created_at),
    })
}

fn row_to_webhook_delivery(row: &Row<'_>) -> rusqlite::Result<WebhookDelivery> {
    let status_i64: Option<i64> = row.get(3)?;
    let status_code = status_i64.and_then(|v| u16::try_from(v).ok());
    let ok_flag: i64 = row.get(5)?;
    let created_at: i64 = row.get(7)?;
    Ok(WebhookDelivery {
        id: row.get(0)?,
        webhook_id: row.get(1)?,
        event: row.get(2)?,
        status_code,
        attempts: row.get(4)?,
        ok: ok_flag != 0,
        error: row.get(6)?,
        created_at: format_rfc3339(created_at),
    })
}

fn resolve_fork_source_node_conn(
    conn: &Connection,
    org_id: &str,
    fork_from_sandbox_id: Option<&str>,
) -> Result<Option<String>, StoreError> {
    let Some(src_id) = fork_from_sandbox_id else {
        return Ok(None);
    };
    let node: Option<String> = conn
        .query_row(
            "SELECT node_id FROM sandboxes_index WHERE sandbox_id = ?1 AND org_id = ?2 AND state != 'deleted'",
            params![src_id, org_id],
            |r| r.get(0),
        )
        .optional()?;
    let Some(found_node) = node else {
        return Err(StoreError::NotFound(format!(
            "fork source sandbox '{src_id}' not found in organization"
        )));
    };
    Ok(Some(found_node))
}

struct PendingClaim {
    claim_id: String,
    agent_name: String,
    requested_scopes: Vec<String>,
}

fn load_pending_claim_tx(
    tx: &Transaction<'_>,
    code: &str,
    now: i64,
) -> Result<PendingClaim, StoreError> {
    let row: Option<(String, String, String, String, i64)> = tx
        .query_row(
            "SELECT id, agent_name, requested_scopes, status, expires_at
             FROM agent_claims
             WHERE code = ?1",
            params![code],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .optional()?;

    let Some((claim_id, agent_name, req_scopes_json, status_str, expires_at)) = row else {
        return Err(StoreError::NotFound(format!(
            "agent claim code '{code}' not found"
        )));
    };

    let status = ClaimStatus::from_str(&status_str).map_err(|_| StoreError::Conflict {
        code: "invalid_claim_state",
        message: "claim is in an invalid state".into(),
    })?;
    if status != ClaimStatus::Pending {
        return Err(StoreError::Conflict {
            code: "claim_already_resolved",
            message: format!("claim '{code}' has already been {status_str}"),
        });
    }
    if now >= expires_at {
        return Err(StoreError::Conflict {
            code: "claim_expired",
            message: format!("claim '{code}' has expired"),
        });
    }

    let requested_scopes: Vec<String> = serde_json::from_str(&req_scopes_json)
        .map_err(|err| rusqlite::Error::FromSqlConversionFailure(2, Type::Text, err.into()))?;

    Ok(PendingClaim {
        claim_id,
        agent_name,
        requested_scopes,
    })
}

fn approve_claim_tx(
    tx: &Transaction<'_>,
    master_key: &MasterKey,
    pending: &PendingClaim,
    org_id: &str,
    approver_user_id: Option<&str>,
    granted: &[String],
    now: i64,
) -> Result<(), StoreError> {
    let key_name = format!("agent:{}", pending.agent_name);
    let created = insert_api_key_tx(tx, org_id, approver_user_id, &key_name, granted, None, now)?;
    let aad = claim_aad(&pending.claim_id);
    let encrypted = encrypt_with_aad(master_key, created.api_key.as_bytes(), aad.as_bytes())?;
    let granted_json = to_json(granted)?;

    tx.execute(
        "UPDATE agent_claims
         SET status = ?1,
             org_id = ?2,
             approved_by_user_id = ?3,
             granted_scopes = ?4,
             issued_key_encrypted = ?5,
             issued_key_nonce = ?6,
             resolved_at = ?7
         WHERE id = ?8",
        params![
            ClaimStatus::Approved.as_str(),
            org_id,
            approver_user_id,
            granted_json,
            encrypted.ciphertext,
            encrypted.nonce,
            now,
            pending.claim_id,
        ],
    )?;
    Ok(())
}

fn resolve_fork_source_node_tx(
    tx: &Transaction<'_>,
    org_id: &str,
    fork_from_sandbox_id: Option<&str>,
) -> Result<Option<String>, StoreError> {
    let Some(src_id) = fork_from_sandbox_id else {
        return Ok(None);
    };
    let node: Option<String> = tx
        .query_row(
            "SELECT node_id FROM sandboxes_index WHERE sandbox_id = ?1 AND org_id = ?2",
            params![src_id, org_id],
            |r| r.get(0),
        )
        .optional()?;
    let Some(found_node) = node else {
        return Err(StoreError::NotFound(format!(
            "fork source sandbox '{src_id}' not found in organization"
        )));
    };
    Ok(Some(found_node))
}

fn reserve_sandbox_tx(
    tx: &Transaction<'_>,
    sandbox_id: &str,
    org_id: &str,
    node_id: &str,
    sandbox_name: &str,
    input: &ScheduleSandboxInput,
    now: i64,
) -> Result<(), StoreError> {
    let required_gpus = if input.gpu_type.is_some() && input.gpu_count == 0 {
        1
    } else {
        input.gpu_count
    };
    tx.execute(
        "UPDATE nodes
         SET used_cpus = used_cpus + ?1,
             used_memory_mb = used_memory_mb + ?2,
             used_disk_gb = used_disk_gb + ?3,
             used_gpus = used_gpus + ?4
         WHERE id = ?5",
        params![
            input.cpus,
            input.memory_mb,
            input.disk_gb,
            required_gpus,
            node_id,
        ],
    )?;

    tx.execute(
        "INSERT INTO sandboxes_index(
            sandbox_id, org_id, node_id, name, state, cpus, memory_mb, disk_gb,
            gpu_type, gpu_count, created_at, last_metered_at
         ) VALUES (?1, ?2, ?3, ?4, 'running', ?5, ?6, ?7, ?8, ?9, ?10, ?10)",
        params![
            sandbox_id,
            org_id,
            node_id,
            sandbox_name,
            input.cpus,
            input.memory_mb,
            input.disk_gb,
            input.gpu_type,
            required_gpus,
            now,
        ],
    )?;
    Ok(())
}
