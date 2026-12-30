/**
 * Zero-dependency TypeScript clients for `smortbox-cloud` (multi-tenant control plane)
 * and `smortbox-runner` (multi-harness AI coding agent runtime & Live Teleport engine).
 *
 * Uses only `node:http` and `node:https`. Never follows redirects and requires `https://`
 * for all non-localhost URLs so API keys and tokens cannot cross the network in plaintext.
 */

import http, { type IncomingMessage } from "node:http";
import https from "node:https";

import { SmortboxError } from "./errors.js";
import type {
  ArchiveDownloadJson,
  ArchiveDownloadOptions,
  ArchiveFileEntry,
  ArchiveFormat,
  ArchiveUploadFile,
  ArchiveUploadInput,
  ArchiveUploadOptions,
  ArchiveUploadResult,
  BrowserAction,
  BrowserFormat,
  BrowserJobOptions,
  BrowserOutputKind,
  BrowserStartOptions,
  BrowserStatus,
  BrowserWaitUntil,
  GuestTelemetry,
  SandboxStats,
} from "./index.js";

export type {
  ArchiveDownloadJson,
  ArchiveDownloadOptions,
  ArchiveFileEntry,
  ArchiveFormat,
  ArchiveUploadFile,
  ArchiveUploadInput,
  ArchiveUploadOptions,
  ArchiveUploadResult,
  BrowserAction,
  BrowserFormat,
  BrowserJobOptions,
  BrowserOutputKind,
  BrowserStartOptions,
  BrowserStatus,
  BrowserWaitUntil,
  GuestTelemetry,
  SandboxStats,
};

const CLOUD_TIMEOUT_MS = 60_000;
const RUNNER_TIMEOUT_MS = 660_000;
const LOCAL_HOSTS = new Set(["127.0.0.1", "localhost", "[::1]"]);

export type AuthHeaderMode = "both" | "bearer" | "x-api-key";
export type Plan = "free" | "pro" | "builder" | "team" | "enterprise";
export type NodeStatus = "online" | "healthy" | "draining" | "offline";
export type ClaimStatus = "pending" | "approved" | "denied";
export type ClaimDecision = "approve" | "deny";
export type MemberRole = "owner" | "admin" | "member";

export type HarnessKind =
  | "claude_code"
  | "codex"
  | "opencode"
  | "pi"
  | "gemini"
  | "cursor"
  | "hermes"
  | "mock";
export type ExecutionMode = "local" | "worktree" | "cloud";
export type EffortLevel = "low" | "medium" | "high" | "max";
export type ThreadState = "idle" | "running" | "paused" | "teleported" | "closed";
export type ComputerAccess = "off" | "read" | "ask" | "full";
export type GuardVerdict = "allow" | "ask" | "block";

/** Structured error returned by `smortbox-cloud`. */
export class CloudError extends SmortboxError {
  readonly retryable: boolean;
  readonly docsUrl: string | undefined;
  readonly details: unknown;

  constructor(
    status: number,
    code: string,
    message: string,
    options: { retryable?: boolean; docsUrl?: string | undefined; details?: unknown } = {},
  ) {
    super(status, code, message);
    this.name = "CloudError";
    this.retryable = options.retryable ?? false;
    this.docsUrl = options.docsUrl;
    this.details = options.details;
  }
}

/** Error returned by `smortbox-runner`. */
export class RunnerError extends SmortboxError {
  constructor(status: number, code: string, message: string) {
    super(status, code, message);
    this.name = "RunnerError";
  }
}

// ---------------------------------------------------------------------------
// Cloud Types
// ---------------------------------------------------------------------------

export interface CloudConnection {
  url?: string | undefined;
  apiKey?: string | undefined;
  nodeToken?: string | undefined;
  authHeader?: AuthHeaderMode | undefined;
  timeoutMs?: number | undefined;
}

export interface PlanLimits {
  plan: Plan;
  monthly_price_cents: number;
  included_credits_microdollars: number;
  max_machines: number;
  max_running: number;
  max_vcpus_per_machine: number;
  max_memory_mb_per_machine: number;
  max_disk_gb_per_machine: number;
  max_snapshots: number;
  monthly_egress_gb: number;
  gpu_allowed: boolean;
}

export interface CloudUser {
  id: string;
  email: string;
  name: string;
  created_at: string;
}

export interface CloudOrg {
  id: string;
  slug: string;
  name: string;
  plan: Plan;
  limits?: PlanLimits;
  created_at: string;
}

export interface OrgSummary extends CloudOrg {
  role: MemberRole;
}

export interface OrgMember {
  user_id: string;
  email: string;
  name: string;
  org_id: string;
  role: MemberRole;
  created_at?: string;
}

export interface UpsertMemberOptions {
  role: MemberRole;
  user_id?: string | undefined;
  email?: string | undefined;
  name?: string | undefined;
}

export interface ApiKeyInfo {
  id: string;
  org_id: string;
  user_id?: string | null;
  name: string;
  prefix?: string;
  scopes: string[];
  created_at?: string;
  expires_at?: string | null;
  revoked_at?: string | null;
  last_used_at?: string | null;
}

export interface SignupOptions {
  email: string;
  name: string;
  org_name?: string | undefined;
  org_slug?: string | undefined;
  plan?: Plan | undefined;
}

export interface SignupResult {
  user: CloudUser;
  org: CloudOrg;
  api_key: string;
  key: ApiKeyInfo;
}

export interface CreateOrgOptions {
  name: string;
  slug?: string | undefined;
  plan?: Plan | undefined;
}

export interface CreateOrgResult {
  org: CloudOrg;
  api_key: string;
  key: ApiKeyInfo;
}

export interface CreateKeyOptions {
  name: string;
  scopes: string[];
  expires_in_seconds?: number | undefined;
}

export interface CreatedApiKey {
  api_key: string;
  key: ApiKeyInfo;
}

export interface RevokedApiKey {
  revoked: boolean;
  key: ApiKeyInfo;
}

export interface RotatedApiKey {
  rotated_from: string;
  key: ApiKeyInfo;
  plaintext: string;
  api_key: string;
}

export interface SandboxTemplate {
  id: string;
  org_id: string;
  name: string;
  description: string;
  image: string | null;
  cpus: number;
  memory_mb: number;
  disk_mb: number;
  timeout_minutes: number | null;
  auto_suspend_seconds: number | null;
  internet: boolean;
  allow_hosts: string[];
  blood_browser: boolean;
  env: Record<string, string>;
  default_ports: number[];
  created_at: string;
  updated_at: string;
  [key: string]: unknown;
}

export interface CreateTemplateOptions {
  name: string;
  description?: string | undefined;
  image?: string | null | undefined;
  cpus?: number | undefined;
  memory_mb?: number | undefined;
  disk_mb?: number | undefined;
  timeout_minutes?: number | null | undefined;
  auto_suspend_seconds?: number | null | undefined;
  internet?: boolean | undefined;
  allow_hosts?: string[] | undefined;
  blood_browser?: boolean | undefined;
  env?: Record<string, string> | undefined;
  default_ports?: number[] | undefined;
}

export interface UpdateTemplateOptions {
  name?: string | undefined;
  description?: string | undefined;
  image?: string | null | undefined;
  cpus?: number | undefined;
  memory_mb?: number | undefined;
  disk_mb?: number | undefined;
  timeout_minutes?: number | null | undefined;
  auto_suspend_seconds?: number | null | undefined;
  internet?: boolean | undefined;
  allow_hosts?: string[] | undefined;
  blood_browser?: boolean | undefined;
  env?: Record<string, string> | undefined;
  default_ports?: number[] | undefined;
}

export interface DeleteTemplateResult {
  id: string;
  deleted: boolean;
}

export interface RegisteredAgentClaim {
  claim_id: string;
  code: string;
  poll_token: string;
  agent_name: string;
  requested_scopes: string[];
  status: ClaimStatus;
  claim_url: string;
  expires_at: string;
}

export interface AgentClaimOptions {
  code: string;
  decision?: ClaimDecision | undefined;
  scopes?: string[] | undefined;
}

export interface ResolvedAgentClaim {
  claim_id: string;
  code: string;
  agent_name?: string;
  status: ClaimStatus;
  org_id: string;
  granted_scopes: string[];
  resolved_at?: string;
}

export interface AgentClaimPollResult {
  claim_id: string;
  status: ClaimStatus;
  org_id?: string;
  granted_scopes?: string[];
  api_key?: string;
  key_already_delivered: boolean;
  expires_at: string;
}

export interface OrgSecretMeta {
  id: string;
  org_id: string;
  name: string;
  allowed_hosts: string[];
  placeholder: string;
  created_at?: string;
  updated_at?: string;
}

export interface ResolvedOrgSecret {
  name: string;
  placeholder: string;
  allowed_hosts: string[];
  value: string;
}

export interface RegisterNodeOptions {
  id: string;
  region: string;
  url: string;
  total_cpus: number;
  total_memory_mb: number;
  total_disk_gb: number;
  used_cpus?: number | undefined;
  used_memory_mb?: number | undefined;
  used_disk_gb?: number | undefined;
  gpu_type?: string | undefined;
  gpu_count?: number | undefined;
  used_gpus?: number | undefined;
  snapshots?: string[] | undefined;
}

export interface HeartbeatNodeOptions {
  used_cpus?: number | undefined;
  used_memory_mb?: number | undefined;
  used_disk_gb?: number | undefined;
  used_gpus?: number | undefined;
  snapshots?: string[] | undefined;
  status?: NodeStatus | undefined;
}

export interface FleetNode {
  id: string;
  region: string;
  url: string;
  total_cpus: number;
  used_cpus: number;
  total_memory_mb: number;
  used_memory_mb: number;
  total_disk_gb: number;
  used_disk_gb: number;
  gpu_type?: string | null;
  gpu_count?: number;
  used_gpus?: number;
  gpu_available?: boolean;
  tags?: unknown;
  snapshots?: string[];
  status: NodeStatus;
  effective_status?: string;
  stale?: boolean;
  last_heartbeat?: number;
  last_heartbeat_at?: string;
}

export interface UpdateNodeOptions {
  status?: NodeStatus | undefined;
  region?: string | undefined;
  gpu_available?: boolean | undefined;
  tags?: unknown;
  nodeToken?: string | undefined;
  node_token?: string | undefined;
}

export interface ScheduleSandboxOptions {
  name?: string | undefined;
  region?: string | undefined;
  strict_region?: boolean | undefined;
  cpus?: number | undefined;
  memory_mb?: number | undefined;
  disk_gb?: number | undefined;
  gpu_type?: string | undefined;
  gpu_count?: number | undefined;
  snapshot_id?: string | undefined;
  fork_from_sandbox_id?: string | undefined;
  dry_run?: boolean | undefined;
}

export interface ScheduledSandbox {
  sandbox_id: string;
  org_id: string;
  name: string;
  node_id: string;
  node_url: string;
  region: string;
  score: number;
  reasons: string[];
  reserved: boolean;
  created_at?: string;
}

export interface UsageTotals {
  cpu_seconds: number;
  memory_mb_seconds: number;
  disk_gb_seconds: number;
  gpu_seconds: number;
  egress_mb: number;
  total_cost_microdollars: number;
  total_cost_usd: number;
}

export interface UsageEvent {
  id: string;
  org_id: string;
  sandbox_id?: string | null;
  cpus: number;
  memory_mb: number;
  disk_gb: number;
  gpu_type?: string | null;
  gpu_count: number;
  egress_mb: number;
  duration_secs: number;
  cost_microdollars: number;
  cost_usd: number;
  recorded_at: string;
}

export interface CreditLedgerEntry {
  id: string;
  org_id: string;
  delta_microdollars: number;
  delta_usd: number;
  kind: string;
  description: string;
  reference_id?: string | null;
  created_at: string;
}

export interface OrgUsageSummary {
  org_id: string;
  plan: Plan;
  limits?: PlanLimits;
  credit_balance_microdollars: number;
  credit_balance_usd: number;
  total_machines: number;
  running_machines: number;
  totals?: UsageTotals;
  recent_usage_events?: UsageEvent[];
  recent_ledger?: CreditLedgerEntry[];
}

export type UsageExportFormat = "csv" | "json";

export interface UsageExportEntry {
  id: string;
  sandbox_id: string | null;
  metric: string;
  quantity: number;
  unit_microdollars: number;
  cost_microdollars: number;
  created_at: string;
}

export interface UsageExportJson {
  org_id: string;
  count: number;
  total_cost_microdollars: number;
  entries: UsageExportEntry[];
}

export interface AddCreditsOptions {
  amount_usd?: number | undefined;
  amount_microdollars?: number | undefined;
  description?: string | undefined;
  reference_id?: string | undefined;
}

export interface CreditGrantResult {
  entry: CreditLedgerEntry;
  balance_microdollars: number;
  balance_usd: number;
}

export interface MeterUsageOptions {
  org_id?: string | undefined;
  sandbox_id?: string | undefined;
  cpus?: number | undefined;
  memory_mb?: number | undefined;
  disk_gb?: number | undefined;
  gpu_type?: string | undefined;
  gpu_count?: number | undefined;
  egress_mb?: number | undefined;
  duration_secs: number;
}

export interface UsageCostBreakdown {
  cpu_microdollars: number;
  memory_microdollars: number;
  disk_microdollars: number;
  gpu_microdollars: number;
  egress_microdollars: number;
  total_microdollars: number;
  total_usd: number;
}

export interface MeterRecordResult {
  event: UsageEvent;
  breakdown: UsageCostBreakdown;
  balance_microdollars: number;
  balance_usd: number;
}

export interface WebhookInfo {
  id: string;
  org_id: string;
  url: string;
  events: string[];
  created_at?: string;
}

export interface CreatedWebhook {
  webhook: WebhookInfo;
  signing_secret: string;
}

export interface WebhookDelivery {
  id: string;
  webhook_id: string;
  event: string;
  status_code?: number | null;
  attempts: number;
  ok: boolean;
  error?: string | null;
  created_at: string;
}

export interface CloudSnapshot {
  id: string;
  name?: string;
  image?: string;
  region?: string;
  node_id?: string;
  cpus?: number;
  memory_mb?: number;
  internet?: boolean;
  allow_hosts?: string[];
  created_at?: string;
  [key: string]: unknown;
}

export interface ImportSnapshotOptions {
  name?: string | undefined;
  region?: string | undefined;
  node_id?: string | undefined;
}

export interface CloudSandbox {
  id: string;
  sandbox_id?: string;
  org_id?: string;
  node_id?: string;
  region?: string;
  name?: string;
  state?: string;
  image?: string;
  cpus?: number;
  memory_mb?: number;
  disk_gb?: number;
  expires_at?: string;
  created_at?: string;
  [key: string]: unknown;
}

export interface CreateCloudSandboxOptions {
  name?: string | undefined;
  image?: string | undefined;
  cpus?: number | undefined;
  memory_mb?: number | undefined;
  disk_gb?: number | undefined;
  region?: string | undefined;
  strict_region?: boolean | undefined;
  timeout_minutes?: number | undefined;
  pause_on_timeout?: boolean | undefined;
  internet?: boolean | undefined;
  allow_hosts?: string[] | undefined;
  secrets?: { host: string; header: string; value: string }[] | undefined;
  snapshot?: string | undefined;
  template_id?: string | undefined;
  template?: string | undefined;
  gpu_type?: string | undefined;
  gpu_count?: number | undefined;
  idempotencyKey?: string | undefined;
}

export interface ExecCloudSandboxOptions {
  argv?: string[] | undefined;
  cwd?: string | undefined;
  env?: Record<string, string> | undefined;
  timeout_seconds?: number | undefined;
  auto_wake?: boolean | undefined;
}

export interface CloudExecResult {
  stdout: string;
  stderr: string;
  exit_code: number | null;
  timed_out: boolean;
  truncated: boolean;
}

export interface ForkCloudSandboxOptions {
  count?: number | undefined;
  name?: string | undefined;
  timeout_minutes?: number | undefined;
}

export interface SshTokenOptions {
  ttl_seconds?: number | undefined;
  principal?: string | undefined;
}

export interface SshToken {
  token: string;
  expires_at: string;
  ssh_command: string;
  connect_url: string;
  ca_public_key: string;
  signature: string;
  org_id: string;
  sandbox_id: string;
  node_id: string;
  principal: string;
}

export interface AuditLogsOptions {
  action?: string | undefined;
  limit?: number | undefined;
}

export interface AuditLogEntry {
  id: string;
  org_id: string;
  actor: string;
  action: string;
  target_id?: string | null;
  details?: Record<string, unknown>;
  created_at: string;
}

export interface JsonRpcResponse {
  jsonrpc: "2.0";
  id?: string | number | null;
  result?: Record<string, unknown>;
  error?: { code: number; message: string; data?: unknown };
}

export interface BrowserHealth {
  status?: string | undefined;
  ok?: boolean | undefined;
  healthy?: boolean | undefined;
  pool_configured?: boolean | undefined;
  pool_healthy?: boolean | undefined;
  version?: string | undefined;
  [key: string]: unknown;
}

export interface BrowserLink {
  url: string;
  text?: string | undefined;
  rel?: string | undefined;
  internal?: boolean | undefined;
  [key: string]: unknown;
}

export interface CdpTokenOptions {
  ttl_seconds?: number | undefined;
}

export interface CdpToken {
  token: string;
  expires_at: string;
  cdp_url?: string | undefined;
  ws_url?: string | undefined;
  http_url?: string | undefined;
  org_id?: string | undefined;
  sandbox_id: string;
  node_id?: string | undefined;
  signature?: string | undefined;
  [key: string]: unknown;
}

export interface VerifyCdpTokenOptions {
  token: string;
  expected_org_id?: string | undefined;
  expected_sandbox_id?: string | undefined;
  expected_node_id?: string | undefined;
}

export interface CdpTokenVerifyResult {
  valid: boolean;
  claims?: Record<string, unknown> | undefined;
  reason?: string | undefined;
  [key: string]: unknown;
}

export interface CdpDiscoveryOptions {
  listTargets?: boolean | undefined;
  list_targets?: boolean | undefined;
  cdpToken?: string | undefined;
  cdp_token?: string | undefined;
}

export interface CdpVersionInfo {
  Browser?: string | undefined;
  "Protocol-Version"?: string | undefined;
  "User-Agent"?: string | undefined;
  "V8-Version"?: string | undefined;
  "WebKit-Version"?: string | undefined;
  webSocketDebuggerUrl?: string | undefined;
  [key: string]: unknown;
}

export interface CdpTargetInfo {
  id?: string | undefined;
  title?: string | undefined;
  type?: string | undefined;
  url?: string | undefined;
  webSocketDebuggerUrl?: string | undefined;
  devtoolsFrontendUrl?: string | undefined;
  [key: string]: unknown;
}

export interface TerminalWsUrlOptions {
  includeToken?: boolean | undefined;
  include_token?: boolean | undefined;
}

export interface CdpWsUrlOptions {
  token?: string | undefined;
}

// ---------------------------------------------------------------------------
// Runner Types
// ---------------------------------------------------------------------------

export interface RunnerConnection {
  url?: string | undefined;
  apiKey?: string | undefined;
  authHeader?: AuthHeaderMode | undefined;
  timeoutMs?: number | undefined;
}

export interface HarnessDescriptor {
  kind: HarnessKind;
  display_name: string;
  binary: string;
  default_model: string;
  supports_resume: boolean;
  supports_streaming_json: boolean;
  auth_paths: string[];
  available: boolean;
}

export interface ThreadRecord {
  id: string;
  title: string;
  harness: HarnessKind;
  mode: ExecutionMode;
  model: string;
  effort: EffortLevel;
  workspace_path: string;
  repo_root?: string | null;
  git_branch?: string | null;
  sandbox_id?: string | null;
  environment_name?: string | null;
  computer_access: ComputerAccess;
  parent_thread_id?: string | null;
  is_side_chat: boolean;
  archived?: boolean;
  state: ThreadState;
  native_session_id?: string | null;
  created_at?: string;
  updated_at?: string;
}

export interface ListThreadsOptions {
  includeSideChats?: boolean | undefined;
  include_side_chats?: boolean | undefined;
  includeArchived?: boolean | undefined;
  include_archived?: boolean | undefined;
}

export interface UpdateThreadOptions {
  title?: string | undefined;
  model?: string | undefined;
  effort?: EffortLevel | undefined;
  computer_access?: ComputerAccess | undefined;
  archived?: boolean | undefined;
}

export interface SearchThreadsOptions {
  includeArchived?: boolean | undefined;
  include_archived?: boolean | undefined;
  limit?: number | undefined;
}

export interface ThreadSearchHit {
  thread: ThreadRecord;
  matched_fields: string[];
  matching_events_count: number;
  snippet?: string | null;
}

export type ThreadExportFormat = "markdown" | "json";

export interface ThreadExportJson {
  thread: ThreadRecord;
  events: EventRecord[];
  approvals: ApprovalRecord[];
  exported_at: string;
}

export type ThreadBrowseOp =
  | "markdown"
  | "html"
  | "text"
  | "links"
  | "metadata"
  | "tables"
  | "extract"
  | "evaluate"
  | "screenshot"
  | "pdf"
  | "render";

export interface ThreadBrowseRequest {
  op: ThreadBrowseOp | string;
  url?: string | undefined;
  html?: string | undefined;
  spec?: unknown;
  script?: string | undefined;
  selector?: string | undefined;
  text?: string | undefined;
  expression?: string | undefined;
  full_page?: boolean | undefined;
  smortbox_url?: string | undefined;
  smortbox_api_key?: string | undefined;
  [key: string]: unknown;
}

export interface ThreadBrowseResponse {
  ok: boolean;
  op: string;
  content_type: string;
  content: unknown;
  base64: string | null;
  bytes_len: number;
}

export type CheckpointKind = "git_ref" | "workspace_bundle" | "vm_snapshot";

export interface CheckpointRecord {
  id: string;
  thread_id: string;
  label: string;
  kind: CheckpointKind | string;
  ref_value: string;
  files_count: number;
  created_at: string;
}

export interface CreateCheckpointOptions {
  label?: string | undefined;
  smortbox_url?: string | undefined;
  smortbox_api_key?: string | undefined;
}

export interface RestoreCheckpointOptions {
  smortbox_url?: string | undefined;
  smortbox_api_key?: string | undefined;
}

export interface RestoreCheckpointResponse {
  restored: boolean;
  checkpoint: CheckpointRecord;
  files_restored: number;
}

export interface ForkThreadOptions {
  title?: string | undefined;
  harness?: HarnessKind | undefined;
  model?: string | undefined;
  effort?: EffortLevel | undefined;
  up_to_event_id?: number | undefined;
  smortbox_url?: string | undefined;
  smortbox_api_key?: string | undefined;
}

export interface ForkThreadResponse {
  thread: ThreadRecord;
  copied_events: number;
  forked_from: string;
}

export interface WorkspaceFileEntry {
  name: string;
  path: string;
  is_dir: boolean;
  size: number;
}

export interface ThreadFilesOptions {
  path?: string | undefined;
  smortbox_url?: string | undefined;
  smortbox_api_key?: string | undefined;
}

export interface ThreadFilesResponse {
  path: string;
  entries: WorkspaceFileEntry[];
}

export interface ThreadFileContentOptions {
  smortbox_url?: string | undefined;
  smortbox_api_key?: string | undefined;
}

export interface ThreadFileContentResponse {
  path: string;
  content: string | null;
  base64: string | null;
  is_binary: boolean;
  bytes_len: number;
}

export interface CreateThreadOptions {
  title?: string | undefined;
  harness?: HarnessKind | undefined;
  mode?: ExecutionMode | undefined;
  model?: string | undefined;
  effort?: EffortLevel | undefined;
  workspace_path?: string | undefined;
  git_branch?: string | undefined;
  sandbox_id?: string | undefined;
  environment_name?: string | undefined;
  computer_access?: ComputerAccess | undefined;
}

export interface EventRecord {
  seq: number;
  thread_id: string;
  kind: string;
  payload_json: string;
  created_at?: string;
}

export interface GuardDecision {
  verdict: GuardVerdict;
  reason: string;
  matched_rule: string | null;
  computer_access: ComputerAccess;
}

export interface SendPromptOptions {
  command_preview?: string | undefined;
  model?: string | undefined;
  effort?: EffortLevel | undefined;
  smortbox_url?: string | undefined;
  smortbox_api_key?: string | undefined;
}

export interface ThreadExecOptions {
  workdir?: string | undefined;
  smortbox_url?: string | undefined;
  smortbox_api_key?: string | undefined;
}

export interface ThreadExecResult {
  command?: string;
  stdout: string;
  stderr: string;
  exit_code: number | null;
  timed_out?: boolean;
  truncated?: boolean;
  guard_blocked?: boolean;
  guard_decision?: GuardDecision | null;
  approval_id?: string | null;
  [key: string]: unknown;
}

export type ApprovalDecision = "approve" | "deny";

export interface ApprovalRecord {
  id: string;
  thread_id: string;
  command: string;
  reason?: string;
  matched_rule?: string | null;
  status: "pending" | "approved" | "denied" | string;
  created_at?: string;
  resolved_at?: string | null;
  [key: string]: unknown;
}

export interface ApprovalResolveResult {
  approval?: ApprovalRecord;
  id?: string;
  status?: string;
  decision?: ApprovalDecision;
  exec_result?: ThreadExecResult | null;
  [key: string]: unknown;
}

export interface CredentialMeta {
  provider: string;
  label?: string | null;
  configured?: boolean;
  keys?: string[];
  created_at?: string;
  updated_at?: string;
  [key: string]: unknown;
}

export interface PromptResponse {
  thread: ThreadRecord;
  events: EventRecord[];
  guard_blocked: boolean;
  guard_decision: GuardDecision | null;
  interrupted: boolean;
}

export interface UntrackedFile {
  path: string;
  content_base64: string;
  executable: boolean;
}

export interface WorkspacePatch {
  branch: string;
  base_commit: string;
  staged_diff: string;
  unstaged_diff: string;
  untracked_files: UntrackedFile[];
}

export interface TeleportBundle {
  version: number;
  thread: ThreadRecord;
  events: EventRecord[];
  workspace_patch?: WorkspacePatch | null;
  native_session_id?: string | null;
  exported_at?: string;
}

export interface TeleportOptions {
  target_mode?: ExecutionMode | undefined;
  target_workspace_path?: string | undefined;
  target_url?: string | undefined;
  target_sandbox_id?: string | undefined;
  target_environment_name?: string | undefined;
  export_only?: boolean | undefined;
}

export interface TeleportResponse {
  bundle: TeleportBundle;
  target_thread: ThreadRecord | null;
}

export interface ImportBundleOptions {
  target_mode?: ExecutionMode | undefined;
  target_workspace_path?: string | undefined;
  target_sandbox_id?: string | undefined;
  target_environment_name?: string | undefined;
}

export interface SideChatOptions {
  title?: string | undefined;
  prompt?: string | undefined;
  model?: string | undefined;
  effort?: EffortLevel | undefined;
  up_to_seq?: number | undefined;
}

export interface SideChatResponse {
  thread: ThreadRecord;
  forked_events_count: number;
  prompt_result: PromptResponse | null;
}

export interface SwarmTarget {
  harness: HarnessKind;
  mode?: ExecutionMode | undefined;
  model?: string | undefined;
  effort?: EffortLevel | undefined;
  title?: string | undefined;
}

export interface SpawnSwarmOptions {
  name?: string | undefined;
  prompt: string;
  workspace_path?: string | undefined;
  environment_name?: string | undefined;
  computer_access?: ComputerAccess | undefined;
  mode?: ExecutionMode | undefined;
  source_sandbox_id?: string | undefined;
  smortbox_url?: string | undefined;
  smortbox_api_key?: string | undefined;
  sandbox_image?: string | undefined;
  sandbox_cpus?: number | undefined;
  sandbox_memory_mb?: number | undefined;
  targets: SwarmTarget[];
}

export interface SwarmWorkerResult {
  harness: HarnessKind;
  mode: ExecutionMode;
  thread: ThreadRecord;
  events_count: number;
  guard_blocked: boolean;
}

export interface SwarmResponse {
  swarm_id: string;
  name: string;
  prompt: string;
  source_sandbox_id?: string | null;
  forked_sandbox_ids?: string[];
  results: SwarmWorkerResult[];
}

export interface DiffFileEntry {
  path: string;
  status: string;
  additions: number;
  deletions: number;
}

export interface ThreadDiff {
  branch: string;
  head: string;
  clean: boolean;
  files: DiffFileEntry[];
  unified_diff: string;
}

export interface CommitOptions {
  message: string;
  paths?: string[] | undefined;
  author_name?: string | undefined;
  author_email?: string | undefined;
  allow_empty?: boolean | undefined;
}

export interface ThreadCommitResult {
  commit_sha: string;
  branch: string;
  message: string;
  public_key_fingerprint: string;
}

export interface SleepPrepReport {
  thread_id: string;
  state: ThreadState;
  wiped_files: string[];
  wiped_count: number;
  paused_at: string;
}

export interface EnvironmentRecord {
  name: string;
  description: string;
  default_computer_access: ComputerAccess;
  default_mode: ExecutionMode;
  env_vars: Record<string, string>;
  created_at?: string;
  updated_at?: string;
}

export interface UpsertEnvironmentOptions {
  name: string;
  description?: string | undefined;
  default_computer_access?: ComputerAccess | undefined;
  default_mode?: ExecutionMode | undefined;
  env_vars?: Record<string, string> | undefined;
}

export interface AutomationRecord {
  id: string;
  name: string;
  harness: HarnessKind;
  mode: ExecutionMode;
  model: string;
  effort: EffortLevel;
  prompt: string;
  workspace_path: string;
  environment_name?: string | null;
  computer_access: ComputerAccess;
  interval_seconds: number;
  enabled: boolean;
  last_run_at?: string | null;
  run_count: number;
  created_at?: string;
  updated_at?: string;
}

export interface CreateAutomationOptions {
  name: string;
  prompt: string;
  harness?: HarnessKind | undefined;
  mode?: ExecutionMode | undefined;
  model?: string | undefined;
  effort?: EffortLevel | undefined;
  workspace_path?: string | undefined;
  environment_name?: string | undefined;
  computer_access?: ComputerAccess | undefined;
  interval_seconds?: number | undefined;
  enabled?: boolean | undefined;
}

export interface AutomationRunResponse {
  automation: AutomationRecord;
  thread: ThreadRecord;
  events: EventRecord[];
}

export type AutomationTrigger = "manual" | "scheduled";
export type AutomationRunStatus = "ok" | "failed";

export interface AutomationRunRecord {
  id: string;
  automation_id: string;
  thread_id?: string | null;
  trigger: AutomationTrigger;
  status: AutomationRunStatus;
  error?: string | null;
  started_at: string;
  finished_at: string;
}

export interface PublicKeyInfo {
  algorithm: string;
  public_key: string;
  fingerprint: string;
}

export interface SignedCommitPayload {
  signature: string;
  raw_signature_base64: string;
  public_key: string;
  fingerprint: string;
  namespace: string;
}

export interface GitVerifyResponse {
  valid: boolean;
  fingerprint: string;
}

// ---------------------------------------------------------------------------
// Internal Transport Helpers
// ---------------------------------------------------------------------------

function validateUrl(raw: string): string {
  const cleaned = raw.replace(/\/+$/, "");
  const { protocol, hostname } = new URL(cleaned);
  const local = protocol === "http:" && LOCAL_HOSTS.has(hostname);
  if (protocol !== "https:" && !local) {
    throw new Error("the URL must start with https://, or credentials could be read on the way");
  }
  return cleaned;
}

function stripUndefined(obj: Record<string, unknown>): Record<string, unknown> {
  const out: Record<string, unknown> = {};
  for (const [k, v] of Object.entries(obj)) {
    if (v !== undefined) out[k] = v;
  }
  return out;
}

const BINARY_BROWSER_OPS = new Set(["screenshot", "pdf"]);
const BROWSER_JOB_KEYS = new Set([
  "url",
  "html",
  "sandbox_id",
  "session",
  "width",
  "height",
  "full_page",
  "selector",
  "script",
  "spec",
  "actions",
  "outputs",
  "wait_until",
  "wait_for",
  "timeout_ms",
  "format",
  "dark",
  "paper",
  "landscape",
  "main_only",
  "json",
  "json_envelope",
  "extra",
]);

function buildBrowserPayload(
  options: BrowserJobOptions = {},
): { payload: Record<string, unknown>; wantJson: boolean } {
  const { extra, json_envelope, json, ...rest } = options;
  const payload: Record<string, unknown> = extra ? { ...extra } : {};
  for (const [key, value] of Object.entries(rest)) {
    if (value !== undefined) payload[key] = value;
  }
  const effectiveJson = json_envelope ?? json;
  if (effectiveJson !== undefined) {
    payload["json"] = effectiveJson;
  }
  const wantJson = Boolean(effectiveJson || payload["json"]);
  return { payload, wantJson };
}

function decodeBrowserPayload(
  op: string,
  raw: Uint8Array,
  contentType: string,
  wantJson: boolean,
): unknown {
  if (BINARY_BROWSER_OPS.has(op) && !wantJson) {
    return raw;
  }
  if (raw.byteLength === 0) return {};
  const mediaType = (contentType.split(";", 1)[0] ?? "").trim().toLowerCase();
  const text = new TextDecoder().decode(raw);
  if (mediaType === "application/json" || mediaType.endsWith("+json")) {
    return JSON.parse(text) as unknown;
  }
  if (mediaType.startsWith("text/")) {
    return text;
  }
  try {
    return JSON.parse(text) as unknown;
  } catch {
    return text;
  }
}

function isBrowserOptionsEnvelope(obj: Record<string, unknown>): boolean {
  if (!("spec" in obj)) return false;
  if ("url" in obj || "html" in obj || "sandbox_id" in obj || "session" in obj) return true;
  const keys = Object.keys(obj);
  return keys.length > 0 && keys.every((k) => BROWSER_JOB_KEYS.has(k));
}

function encodeArchiveUpload(
  input: ArchiveUploadInput,
): { body: Uint8Array | string; contentType: string } {
  if (input instanceof Uint8Array) {
    return { body: input, contentType: "application/x-tar" };
  }
  let entries: ArchiveUploadFile[];
  if (Array.isArray(input)) {
    entries = input;
  } else if (
    typeof input === "object" &&
    input !== null &&
    "files" in input &&
    Array.isArray((input as { files: unknown }).files) &&
    Object.keys(input).length === 1
  ) {
    entries = (input as { files: ArchiveUploadFile[] }).files;
  } else if (typeof input === "object" && input !== null) {
    const files = Object.entries(input as Record<string, string | Uint8Array>).map(([filePath, val]) => ({
      path: filePath,
      content_base64:
        typeof val === "string" ? Buffer.from(val, "utf8").toString("base64") : Buffer.from(val).toString("base64"),
    }));
    return { body: JSON.stringify({ files }), contentType: "application/json" };
  } else {
    throw new TypeError("tarOrFiles must be a Uint8Array, array of file entries, or record");
  }
  const normalized = entries.map((entry) => {
    if (typeof entry.content_base64 === "string") {
      return { path: entry.path, content_base64: entry.content_base64 };
    }
    if (entry.content !== undefined) {
      const b64 =
        typeof entry.content === "string"
          ? Buffer.from(entry.content, "utf8").toString("base64")
          : Buffer.from(entry.content).toString("base64");
      return { path: entry.path, content_base64: b64 };
    }
    throw new Error(`archive file entry for "${entry.path}" must provide content_base64 or content`);
  });
  return { body: JSON.stringify({ files: normalized }), contentType: "application/json" };
}

function sendHttp(
  baseUrl: string,
  method: string,
  path: string,
  headers: Record<string, string | number>,
  body: string | Uint8Array | undefined,
  timeoutMs: number,
): Promise<{ status: number; content: Uint8Array; contentType: string }> {
  const url = new URL(`${baseUrl}${path}`);
  const finalHeaders: Record<string, string | number> = { Accept: "application/json", ...headers };
  if (body !== undefined) {
    if (!("Content-Type" in finalHeaders)) finalHeaders["Content-Type"] = "application/json";
    finalHeaders["Content-Length"] = Buffer.byteLength(body);
  }
  return new Promise((resolve, reject) => {
    const answered = (response: IncomingMessage) => {
      const parts: Buffer[] = [];
      response.on("data", (part: Buffer) => parts.push(part));
      response.on("error", reject);
      response.on("end", () => {
        const rawCt = response.headers["content-type"];
        const contentType = Array.isArray(rawCt) ? (rawCt[0] ?? "") : (rawCt ?? "");
        resolve({
          status: response.statusCode ?? 0,
          content: new Uint8Array(Buffer.concat(parts)),
          contentType,
        });
      });
    };
    const options = { method, headers: finalHeaders, timeout: timeoutMs };
    const req =
      url.protocol === "https:"
        ? https.request(url, options, answered)
        : // Dedicated agent prevents an env proxy from intercepting local credentials.
          http.request(url, { ...options, agent: new http.Agent() }, answered);
    req.on("timeout", () => req.destroy(new Error("the server did not answer in time")));
    req.on("error", reject);
    req.end(body);
  });
}

function parseCloudError(status: number, content: Uint8Array): CloudError {
  try {
    const parsed = JSON.parse(new TextDecoder().decode(content)) as Record<string, unknown>;
    if (parsed && typeof parsed === "object") {
      const nested = parsed["error"];
      if (nested && typeof nested === "object") {
        const err = nested as Record<string, unknown>;
        return new CloudError(
          status,
          typeof err["code"] === "string" ? err["code"] : "unknown",
          typeof err["message"] === "string" ? err["message"] : `the server answered ${status}`,
          {
            retryable: Boolean(err["retryable"]),
            docsUrl: typeof err["docs_url"] === "string" ? err["docs_url"] : undefined,
            details: err["details"],
          },
        );
      }
      if (typeof nested === "string") {
        return new CloudError(
          status,
          typeof parsed["code"] === "string" ? parsed["code"] : "error",
          nested,
        );
      }
      if (typeof parsed["code"] === "string" || typeof parsed["message"] === "string") {
        return new CloudError(
          status,
          typeof parsed["code"] === "string" ? parsed["code"] : "unknown",
          typeof parsed["message"] === "string" ? parsed["message"] : `the server answered ${status}`,
        );
      }
    }
  } catch {
    // Non-JSON proxy or redirect body.
  }
  return new CloudError(status, "unknown", `the server answered ${status}`);
}

function parseRunnerError(status: number, content: Uint8Array): RunnerError {
  try {
    const parsed = JSON.parse(new TextDecoder().decode(content)) as Record<string, unknown>;
    if (parsed && typeof parsed === "object") {
      const nested = parsed["error"];
      if (nested && typeof nested === "object") {
        const err = nested as Record<string, unknown>;
        return new RunnerError(
          status,
          typeof err["code"] === "string" ? err["code"] : "unknown",
          typeof err["message"] === "string" ? err["message"] : `the server answered ${status}`,
        );
      }
      if (typeof nested === "string") {
        return new RunnerError(
          status,
          typeof parsed["code"] === "string" ? parsed["code"] : "runner_error",
          nested,
        );
      }
      if (typeof parsed["code"] === "string" || typeof parsed["message"] === "string") {
        return new RunnerError(
          status,
          typeof parsed["code"] === "string" ? parsed["code"] : "unknown",
          typeof parsed["message"] === "string" ? parsed["message"] : `the server answered ${status}`,
        );
      }
    }
  } catch {
    // Non-JSON proxy or redirect body.
  }
  return new RunnerError(status, "unknown", `the server answered ${status}`);
}

// ---------------------------------------------------------------------------
// CloudClient
// ---------------------------------------------------------------------------

/** Client for `smortbox-cloud` (orgs, keys, agent claim, vault, fleet, billing, MCP). */
export class CloudClient {
  readonly #url: string;
  #key: string | undefined;
  readonly #nodeToken: string | undefined;
  readonly #authHeader: AuthHeaderMode;
  readonly #timeoutMs: number;

  constructor({ url, apiKey, nodeToken, authHeader, timeoutMs }: CloudConnection = {}) {
    this.#url = validateUrl(url ?? process.env["SMORTBOX_CLOUD_URL"] ?? "http://127.0.0.1:8090");
    this.#key = apiKey !== undefined ? (apiKey || undefined) : process.env["SMORTBOX_API_KEY"];
    this.#nodeToken =
      nodeToken !== undefined ? (nodeToken || undefined) : process.env["SMORTBOX_CLOUD_NODE_TOKEN"];
    this.#authHeader = authHeader ?? "both";
    this.#timeoutMs = timeoutMs ?? CLOUD_TIMEOUT_MS;
  }

  setApiKey(apiKey: string | undefined): this {
    this.#key = apiKey || undefined;
    return this;
  }

  withApiKey(apiKey: string | undefined): CloudClient {
    return new CloudClient({
      url: this.#url,
      apiKey,
      nodeToken: this.#nodeToken,
      authHeader: this.#authHeader,
      timeoutMs: this.#timeoutMs,
    });
  }

  async #requestWithMeta(
    method: string,
    path: string,
    body?: string | Uint8Array,
    options: { headers?: Record<string, string>; auth?: boolean; useNodeToken?: boolean } = {},
  ): Promise<{ content: Uint8Array; contentType: string }> {
    const headers: Record<string, string | number> = {};
    const auth = options.auth ?? true;
    if (auth) {
      if (options.useNodeToken && this.#nodeToken) {
        headers["X-Node-Token"] = this.#nodeToken;
      }
      if (this.#key) {
        if (this.#authHeader === "both" || this.#authHeader === "x-api-key") {
          headers["X-API-Key"] = this.#key;
        }
        if (this.#authHeader === "both" || this.#authHeader === "bearer") {
          headers["Authorization"] = `Bearer ${this.#key}`;
        }
      } else if (this.#nodeToken && !options.useNodeToken) {
        headers["X-Node-Token"] = this.#nodeToken;
      }
    }
    if (options.headers) {
      Object.assign(headers, options.headers);
    }
    const { status, content, contentType } = await sendHttp(
      this.#url,
      method,
      path,
      headers,
      body,
      this.#timeoutMs,
    );
    if (status >= 200 && status < 300) return { content, contentType };
    throw parseCloudError(status, content);
  }

  async request(
    method: string,
    path: string,
    body?: string | Uint8Array,
    options: { headers?: Record<string, string>; auth?: boolean; useNodeToken?: boolean } = {},
  ): Promise<Uint8Array> {
    return (await this.#requestWithMeta(method, path, body, options)).content;
  }

  async json<T>(
    method: string,
    path: string,
    body?: Record<string, unknown>,
    options: { headers?: Record<string, string>; auth?: boolean; useNodeToken?: boolean; strip?: boolean } = {},
  ): Promise<T> {
    const payload =
      body === undefined
        ? undefined
        : JSON.stringify(options.strip === false ? body : stripUndefined(body));
    const raw = await this.request(method, path, payload, options);
    if (raw.byteLength === 0) return {} as T;
    return JSON.parse(new TextDecoder().decode(raw)) as T;
  }

  healthz(): Promise<{ status: string; service: string; version?: string }> {
    return this.json("GET", "/healthz", undefined, { auth: false });
  }

  async metrics(nodeToken?: string): Promise<string> {
    const accept = "text/plain; version=0.0.4, text/plain, */*";
    const { content } = nodeToken
      ? await this.#requestWithMeta("GET", "/metrics", undefined, {
          auth: false,
          headers: { "X-Node-Token": nodeToken, Accept: accept },
        })
      : await this.#requestWithMeta("GET", "/metrics", undefined, {
          auth: true,
          headers: { Accept: accept },
        });
    return new TextDecoder().decode(content);
  }

  #wsBaseUrl(): string {
    if (this.#url.startsWith("https://")) return `wss://${this.#url.slice("https://".length)}`;
    if (this.#url.startsWith("http://")) return `ws://${this.#url.slice("http://".length)}`;
    return this.#url;
  }

  terminalWsUrl(sandboxId: string, options: TerminalWsUrlOptions = {}): string {
    const includeToken = Boolean(options.includeToken ?? options.include_token);
    const base = `${this.#wsBaseUrl()}/v1/sandboxes/${encodeURIComponent(sandboxId)}/terminal`;
    if (includeToken && this.#key) {
      return `${base}?token=${encodeURIComponent(this.#key)}`;
    }
    return base;
  }

  cdpWsUrl(sandboxId: string, tokenOrOptions?: string | CdpWsUrlOptions): string {
    const token = typeof tokenOrOptions === "string" ? tokenOrOptions : tokenOrOptions?.token;
    const base = `${this.#wsBaseUrl()}/v1/sandboxes/${encodeURIComponent(sandboxId)}/browser/cdp`;
    if (token) {
      return `${base}?token=${encodeURIComponent(token)}`;
    }
    return base;
  }

  signup(options: SignupOptions): Promise<SignupResult> {
    return this.json("POST", "/v1/auth/signup", { ...options }, { auth: false });
  }

  async orgs(): Promise<OrgSummary[]> {
    const res = await this.json<{ orgs?: OrgSummary[] } | OrgSummary[]>("GET", "/v1/orgs");
    return Array.isArray(res) ? res : (res.orgs ?? []);
  }

  createOrg(options: CreateOrgOptions): Promise<CreateOrgResult> {
    return this.json("POST", "/v1/orgs", { ...options });
  }

  async members(org: string): Promise<OrgMember[]> {
    const res = await this.json<{ members?: OrgMember[] } | OrgMember[]>(
      "GET",
      `/v1/orgs/${encodeURIComponent(org)}/members`,
    );
    return Array.isArray(res) ? res : (res.members ?? []);
  }

  upsertMember(org: string, options: UpsertMemberOptions): Promise<OrgMember> {
    return this.json("POST", `/v1/orgs/${encodeURIComponent(org)}/members`, { ...options });
  }

  createKey(options: CreateKeyOptions): Promise<CreatedApiKey> {
    return this.json("POST", "/v1/keys", { ...options });
  }

  async keys(): Promise<ApiKeyInfo[]> {
    const res = await this.json<{ keys?: ApiKeyInfo[] } | ApiKeyInfo[]>("GET", "/v1/keys");
    return Array.isArray(res) ? res : (res.keys ?? []);
  }

  revokeKey(keyId: string): Promise<RevokedApiKey> {
    return this.json("DELETE", `/v1/keys/${encodeURIComponent(keyId)}`);
  }

  rotateKey(keyId: string): Promise<RotatedApiKey> {
    return this.json("POST", `/v1/keys/${encodeURIComponent(keyId)}/rotate`);
  }

  // ---------- Reusable Sandbox Templates ----------

  async templates(): Promise<SandboxTemplate[]> {
    const res = await this.json<{ templates?: SandboxTemplate[] } | SandboxTemplate[]>("GET", "/v1/templates");
    return Array.isArray(res) ? res : (res.templates ?? []);
  }

  createTemplate(options: CreateTemplateOptions): Promise<SandboxTemplate> {
    return this.json("POST", "/v1/templates", { ...options });
  }

  getTemplate(templateId: string): Promise<SandboxTemplate> {
    return this.json("GET", `/v1/templates/${encodeURIComponent(templateId)}`);
  }

  updateTemplate(templateId: string, patch: UpdateTemplateOptions): Promise<SandboxTemplate> {
    return this.json("PATCH", `/v1/templates/${encodeURIComponent(templateId)}`, { ...patch });
  }

  deleteTemplate(templateId: string): Promise<DeleteTemplateResult> {
    return this.json("DELETE", `/v1/templates/${encodeURIComponent(templateId)}`);
  }

  agentRegister(agentName: string, requestedScopes: string[]): Promise<RegisteredAgentClaim> {
    return this.json(
      "POST",
      "/v1/agent-auth/register",
      { agent_name: agentName, requested_scopes: requestedScopes },
      { auth: false },
    );
  }

  agentClaim(options: AgentClaimOptions): Promise<ResolvedAgentClaim> {
    return this.json("POST", "/v1/agent-auth/claim", {
      code: options.code,
      decision: options.decision ?? "approve",
      scopes: options.scopes,
    });
  }

  agentPoll(pollToken: string): Promise<AgentClaimPollResult> {
    const query = new URLSearchParams({ poll_token: pollToken }).toString();
    return this.json("GET", `/v1/agent-auth/poll?${query}`, undefined, {
      auth: false,
      headers: { "X-Poll-Token": pollToken },
    });
  }

  setSecret(org: string, options: { name: string; value: string; allowed_hosts: string[] }): Promise<OrgSecretMeta> {
    return this.json("POST", `/v1/orgs/${encodeURIComponent(org)}/secrets`, { ...options });
  }

  async secrets(org: string): Promise<OrgSecretMeta[]> {
    const res = await this.json<{ secrets?: OrgSecretMeta[] } | OrgSecretMeta[]>(
      "GET",
      `/v1/orgs/${encodeURIComponent(org)}/secrets`,
    );
    return Array.isArray(res) ? res : (res.secrets ?? []);
  }

  deleteSecret(org: string, idOrName: string): Promise<{ id: string; deleted: boolean }> {
    return this.json(
      "DELETE",
      `/v1/orgs/${encodeURIComponent(org)}/secrets/${encodeURIComponent(idOrName)}`,
    );
  }

  resolveSecrets(
    org: string,
    options: { placeholders?: string[] | undefined; names?: string[] | undefined } = {},
  ): Promise<{ org_id: string; secrets: ResolvedOrgSecret[]; by_placeholder: Record<string, unknown> }> {
    return this.json("POST", `/v1/orgs/${encodeURIComponent(org)}/secrets/resolve`, { ...options }, { useNodeToken: true });
  }

  registerNode(options: RegisterNodeOptions): Promise<FleetNode> {
    return this.json("POST", "/v1/nodes/register", { ...options }, { useNodeToken: true });
  }

  heartbeat(nodeId: string, options: HeartbeatNodeOptions = {}): Promise<FleetNode> {
    return this.json("POST", `/v1/nodes/${encodeURIComponent(nodeId)}/heartbeat`, { ...options }, { useNodeToken: true });
  }

  async nodes(filter: { region?: string | undefined; status?: NodeStatus | undefined } = {}): Promise<FleetNode[]> {
    const params = new URLSearchParams();
    if (filter.region) params.set("region", filter.region);
    if (filter.status) params.set("status", filter.status);
    const suffix = params.size > 0 ? `?${params.toString()}` : "";
    const res = await this.json<{ nodes?: FleetNode[] } | FleetNode[]>("GET", `/v1/nodes${suffix}`, undefined, {
      useNodeToken: true,
    });
    return Array.isArray(res) ? res : (res.nodes ?? []);
  }

  updateNode(nodeId: string, options: UpdateNodeOptions = {}): Promise<FleetNode> {
    const { nodeToken, node_token, ...body } = options;
    const effectiveToken = nodeToken ?? node_token;
    const path = `/v1/nodes/${encodeURIComponent(nodeId)}`;
    if (effectiveToken) {
      return this.json("PATCH", path, { ...body }, {
        auth: false,
        headers: { "X-Node-Token": effectiveToken },
      });
    }
    return this.json("PATCH", path, { ...body }, { useNodeToken: true });
  }

  schedule(options: ScheduleSandboxOptions = {}): Promise<ScheduledSandbox> {
    return this.json("POST", "/v1/schedule", { ...options });
  }

  async sandboxes(): Promise<CloudSandbox[]> {
    const res = await this.json<{ sandboxes?: CloudSandbox[] } | CloudSandbox[]>("GET", "/v1/sandboxes");
    return Array.isArray(res) ? res : (res.sandboxes ?? []);
  }

  createSandbox(options: CreateCloudSandboxOptions = {}): Promise<CloudSandbox> {
    const { idempotencyKey, ...body } = options;
    const reqOpts = idempotencyKey ? { headers: { "Idempotency-Key": idempotencyKey } } : {};
    return this.json("POST", "/v1/sandboxes", { ...body }, reqOpts);
  }

  getSandbox(sandboxId: string): Promise<CloudSandbox> {
    return this.json("GET", `/v1/sandboxes/${encodeURIComponent(sandboxId)}`);
  }

  sandboxStats(sandboxId: string): Promise<SandboxStats> {
    return this.json("GET", `/v1/sandboxes/${encodeURIComponent(sandboxId)}/stats`);
  }

  async sandboxArchiveUpload(
    sandboxId: string,
    tarOrFiles: ArchiveUploadInput,
    options: ArchiveUploadOptions = {},
  ): Promise<ArchiveUploadResult> {
    const targetPath = options.path ?? "/workspace";
    const { body, contentType } = encodeArchiveUpload(tarOrFiles);
    const query = new URLSearchParams({ path: targetPath }).toString();
    const { content } = await this.#requestWithMeta(
      "POST",
      `/v1/sandboxes/${encodeURIComponent(sandboxId)}/archive?${query}`,
      body,
      { headers: { "Content-Type": contentType, Accept: "application/json" } },
    );
    if (content.byteLength === 0) return {} as ArchiveUploadResult;
    return JSON.parse(new TextDecoder().decode(content)) as ArchiveUploadResult;
  }

  sandboxArchiveDownload(
    sandboxId: string,
    options: ArchiveDownloadOptions & { format: "json" },
  ): Promise<ArchiveDownloadJson>;
  sandboxArchiveDownload(
    sandboxId: string,
    options?: ArchiveDownloadOptions & { format?: "tar" | undefined },
  ): Promise<Uint8Array>;
  sandboxArchiveDownload(
    sandboxId: string,
    options?: ArchiveDownloadOptions,
  ): Promise<Uint8Array | ArchiveDownloadJson>;
  async sandboxArchiveDownload(
    sandboxId: string,
    options: ArchiveDownloadOptions = {},
  ): Promise<Uint8Array | ArchiveDownloadJson> {
    const targetPath = options.path ?? "/workspace";
    const format = (options.format ?? "tar").trim().toLowerCase();
    if (format !== "tar" && format !== "json") {
      throw new Error(`format must be 'tar' or 'json', got "${options.format}"`);
    }
    const query = new URLSearchParams({ path: targetPath, format }).toString();
    const accept = format === "json" ? "application/json" : "application/x-tar";
    const { content } = await this.#requestWithMeta(
      "GET",
      `/v1/sandboxes/${encodeURIComponent(sandboxId)}/archive?${query}`,
      undefined,
      { headers: { Accept: accept } },
    );
    if (format === "json") {
      return (content.byteLength === 0 ? {} : JSON.parse(new TextDecoder().decode(content))) as ArchiveDownloadJson;
    }
    return content;
  }

  deleteSandbox(
    sandboxId: string,
    options: { confirm?: string | undefined } = {},
  ): Promise<Record<string, unknown>> {
    return this.json("DELETE", `/v1/sandboxes/${encodeURIComponent(sandboxId)}`, undefined, {
      headers: { "X-Confirm-Delete": options.confirm ?? sandboxId },
    });
  }

  execSandbox(
    sandboxId: string,
    command: string,
    options: ExecCloudSandboxOptions = {},
  ): Promise<CloudExecResult> {
    return this.json("POST", `/v1/sandboxes/${encodeURIComponent(sandboxId)}/exec`, {
      command: options.argv ? undefined : command,
      ...options,
    });
  }

  async forkSandbox(
    sandboxId: string,
    options: ForkCloudSandboxOptions | number = {},
  ): Promise<CloudSandbox[]> {
    const body = typeof options === "number" ? { count: options } : { count: 1, ...options };
    const res = await this.json<
      CloudSandbox[] | { forks?: CloudSandbox[]; sandboxes?: CloudSandbox[] } | CloudSandbox
    >("POST", `/v1/sandboxes/${encodeURIComponent(sandboxId)}/fork`, body);
    if (Array.isArray(res)) return res;
    if (res && typeof res === "object") {
      if (Array.isArray(res.forks)) return res.forks;
      if (Array.isArray(res.sandboxes)) return res.sandboxes;
      if ("id" in res || "sandbox_id" in res) return [res as CloudSandbox];
    }
    return [];
  }

  async snapshots(): Promise<CloudSnapshot[]> {
    const res = await this.json<{ snapshots?: CloudSnapshot[] } | CloudSnapshot[]>("GET", "/v1/snapshots");
    return Array.isArray(res) ? res : (res.snapshots ?? []);
  }

  importSnapshot(image: string, options: ImportSnapshotOptions = {}): Promise<CloudSnapshot> {
    return this.json("POST", "/v1/snapshots/import", { image, ...options });
  }

  deleteSnapshot(
    snapshotId: string,
    options: { confirm?: string | undefined } = {},
  ): Promise<Record<string, unknown>> {
    return this.json("DELETE", `/v1/snapshots/${encodeURIComponent(snapshotId)}`, undefined, {
      headers: { "X-Confirm-Delete": options.confirm ?? snapshotId },
    });
  }

  usage(): Promise<OrgUsageSummary> {
    return this.json("GET", "/v1/usage");
  }

  usageExport(format: "json"): Promise<UsageExportJson>;
  usageExport(format?: "csv"): Promise<string>;
  usageExport(format?: UsageExportFormat): Promise<string | UsageExportJson>;
  async usageExport(format: UsageExportFormat = "csv"): Promise<string | UsageExportJson> {
    const fmt = format.trim().toLowerCase();
    if (fmt !== "csv" && fmt !== "json") {
      throw new Error(`format must be 'csv' or 'json', got "${format}"`);
    }
    const query = new URLSearchParams({ format: fmt }).toString();
    const accept = fmt === "json" ? "application/json" : "text/csv, text/plain, */*";
    const { content } = await this.#requestWithMeta("GET", `/v1/usage/export?${query}`, undefined, {
      headers: { Accept: accept },
    });
    const text = new TextDecoder().decode(content);
    if (fmt === "json") {
      return (text.trim() ? JSON.parse(text) : {}) as UsageExportJson;
    }
    return text;
  }

  addCredits(options: AddCreditsOptions): Promise<CreditGrantResult> {
    return this.json("POST", "/v1/billing/credits", { ...options });
  }

  meter(options: MeterUsageOptions): Promise<MeterRecordResult> {
    return this.json(
      "POST",
      "/v1/billing/meter",
      {
        org_id: options.org_id,
        sandbox_id: options.sandbox_id,
        cpus: options.cpus ?? 0,
        memory_mb: options.memory_mb ?? 0,
        disk_gb: options.disk_gb ?? 0,
        gpu_type: options.gpu_type,
        gpu_count: options.gpu_count ?? 0,
        egress_mb: options.egress_mb ?? 0,
        duration_secs: options.duration_secs,
      },
      { useNodeToken: true },
    );
  }

  createWebhook(org: string, url: string, events: string[]): Promise<CreatedWebhook> {
    return this.json("POST", `/v1/orgs/${encodeURIComponent(org)}/webhooks`, { url, events });
  }

  async webhooks(org: string): Promise<WebhookInfo[]> {
    const res = await this.json<{ webhooks?: WebhookInfo[] } | WebhookInfo[]>(
      "GET",
      `/v1/orgs/${encodeURIComponent(org)}/webhooks`,
    );
    return Array.isArray(res) ? res : (res.webhooks ?? []);
  }

  deleteWebhook(org: string, webhookId: string): Promise<{ id: string; deleted: boolean }> {
    return this.json(
      "DELETE",
      `/v1/orgs/${encodeURIComponent(org)}/webhooks/${encodeURIComponent(webhookId)}`,
    );
  }

  async webhookDeliveries(
    org: string,
    webhookId: string,
    options: { limit?: number | undefined } = {},
  ): Promise<WebhookDelivery[]> {
    const params = new URLSearchParams();
    if (options.limit !== undefined) params.set("limit", String(options.limit));
    const suffix = params.size > 0 ? `?${params.toString()}` : "";
    const res = await this.json<{ deliveries?: WebhookDelivery[] } | WebhookDelivery[]>(
      "GET",
      `/v1/orgs/${encodeURIComponent(org)}/webhooks/${encodeURIComponent(webhookId)}/deliveries${suffix}`,
    );
    return Array.isArray(res) ? res : (res.deliveries ?? []);
  }

  sshToken(sandboxId: string, options: SshTokenOptions = {}): Promise<SshToken> {
    return this.json("POST", `/v1/sandboxes/${encodeURIComponent(sandboxId)}/ssh-token`, { ...options });
  }

  verifySshToken(options: {
    token: string;
    expected_org_id?: string | undefined;
    expected_sandbox_id?: string | undefined;
    expected_node_id?: string | undefined;
  }): Promise<{ valid: boolean; claims?: Record<string, unknown> }> {
    return this.json("POST", "/v1/ssh-token/verify", { ...options }, { auth: false });
  }

  async auditLogs(org: string, options: AuditLogsOptions = {}): Promise<AuditLogEntry[]> {
    const params = new URLSearchParams();
    if (options.action) params.set("action", options.action);
    if (options.limit !== undefined) params.set("limit", String(options.limit));
    const suffix = params.size > 0 ? `?${params.toString()}` : "";
    const res = await this.json<
      { audit_logs?: AuditLogEntry[]; logs?: AuditLogEntry[]; events?: AuditLogEntry[] } | AuditLogEntry[]
    >("GET", `/v1/orgs/${encodeURIComponent(org)}/audit-logs${suffix}`);
    if (Array.isArray(res)) return res;
    return res.audit_logs ?? res.logs ?? res.events ?? [];
  }

  // ---------- Blood Browser (Serverless Pool & Per-Sandbox Isolated) ----------

  browserHealth(): Promise<BrowserHealth> {
    return this.json("GET", "/v1/browser/health");
  }

  async browserOp<T = unknown>(op: string, options: BrowserJobOptions = {}): Promise<T> {
    const cleanOp = op.trim().replace(/^\/+/, "");
    if (!cleanOp) throw new Error("browser op must be a non-empty operation name");
    const { payload, wantJson } = buildBrowserPayload(options);
    const { content, contentType } = await this.#requestWithMeta(
      "POST",
      `/v1/browser/${encodeURIComponent(cleanOp)}`,
      JSON.stringify(payload),
      { headers: { Accept: "*/*" } },
    );
    return decodeBrowserPayload(cleanOp, content, contentType, wantJson) as T;
  }

  browserRender(
    outputsOrOptions: string[] | BrowserJobOptions,
    options: BrowserJobOptions = {},
  ): Promise<Record<string, unknown>> {
    const job = Array.isArray(outputsOrOptions) ? { ...options, outputs: outputsOrOptions } : outputsOrOptions;
    return this.browserOp("render", job);
  }

  browserMarkdown(
    urlOrOptions: string | BrowserJobOptions,
    options: BrowserJobOptions = {},
  ): Promise<string | Record<string, unknown>> {
    const job = typeof urlOrOptions === "string" ? { ...options, url: urlOrOptions } : urlOrOptions;
    return this.browserOp("markdown", job);
  }

  browserScreenshot(
    url: string,
    options?: BrowserJobOptions & { json_envelope?: false | undefined; json?: false | undefined },
  ): Promise<Uint8Array>;
  browserScreenshot(
    options: BrowserJobOptions & { json_envelope?: false | undefined; json?: false | undefined },
  ): Promise<Uint8Array>;
  browserScreenshot(
    urlOrOptions: string | BrowserJobOptions,
    options?: BrowserJobOptions,
  ): Promise<Uint8Array | Record<string, unknown>>;
  browserScreenshot(
    urlOrOptions: string | BrowserJobOptions,
    options: BrowserJobOptions = {},
  ): Promise<Uint8Array | Record<string, unknown>> {
    const job = typeof urlOrOptions === "string" ? { ...options, url: urlOrOptions } : urlOrOptions;
    return this.browserOp("screenshot", job);
  }

  browserHtml(
    urlOrOptions: string | BrowserJobOptions,
    options: BrowserJobOptions = {},
  ): Promise<string | Record<string, unknown>> {
    const job = typeof urlOrOptions === "string" ? { ...options, url: urlOrOptions } : urlOrOptions;
    return this.browserOp("html", job);
  }

  browserText(
    urlOrOptions: string | BrowserJobOptions,
    options: BrowserJobOptions = {},
  ): Promise<string | Record<string, unknown>> {
    const job = typeof urlOrOptions === "string" ? { ...options, url: urlOrOptions } : urlOrOptions;
    return this.browserOp("text", job);
  }

  browserLinks(
    urlOrOptions: string | BrowserJobOptions,
    options: BrowserJobOptions = {},
  ): Promise<BrowserLink[] | Record<string, unknown>> {
    const job = typeof urlOrOptions === "string" ? { ...options, url: urlOrOptions } : urlOrOptions;
    return this.browserOp("links", job);
  }

  browserMetadata(
    urlOrOptions: string | BrowserJobOptions,
    options: BrowserJobOptions = {},
  ): Promise<Record<string, unknown>> {
    const job = typeof urlOrOptions === "string" ? { ...options, url: urlOrOptions } : urlOrOptions;
    return this.browserOp("metadata", job);
  }

  browserTables(
    urlOrOptions: string | BrowserJobOptions,
    options: BrowserJobOptions = {},
  ): Promise<unknown> {
    const job = typeof urlOrOptions === "string" ? { ...options, url: urlOrOptions } : urlOrOptions;
    return this.browserOp("tables", job);
  }

  browserExtract(
    specOrOptions: Record<string, unknown> | BrowserJobOptions,
    options?: BrowserJobOptions,
  ): Promise<Record<string, unknown>> {
    const job: BrowserJobOptions =
      options !== undefined
        ? { ...options, spec: specOrOptions }
        : isBrowserOptionsEnvelope(specOrOptions as Record<string, unknown>)
          ? (specOrOptions as BrowserJobOptions)
          : { spec: specOrOptions };
    return this.browserOp("extract", job);
  }

  browserEvaluate(
    scriptOrOptions: string | BrowserJobOptions,
    options: BrowserJobOptions = {},
  ): Promise<unknown> {
    const job = typeof scriptOrOptions === "string" ? { ...options, script: scriptOrOptions } : scriptOrOptions;
    return this.browserOp("evaluate", job);
  }

  browserPdf(
    url: string,
    options?: BrowserJobOptions & { json_envelope?: false | undefined; json?: false | undefined },
  ): Promise<Uint8Array>;
  browserPdf(
    options: BrowserJobOptions & { json_envelope?: false | undefined; json?: false | undefined },
  ): Promise<Uint8Array>;
  browserPdf(
    urlOrOptions: string | BrowserJobOptions,
    options?: BrowserJobOptions,
  ): Promise<Uint8Array | Record<string, unknown>>;
  browserPdf(
    urlOrOptions: string | BrowserJobOptions,
    options: BrowserJobOptions = {},
  ): Promise<Uint8Array | Record<string, unknown>> {
    const job = typeof urlOrOptions === "string" ? { ...options, url: urlOrOptions } : urlOrOptions;
    return this.browserOp("pdf", job);
  }

  sandboxBrowserStart(sandboxId: string, options: BrowserStartOptions = {}): Promise<BrowserStatus> {
    return this.json("POST", `/v1/sandboxes/${encodeURIComponent(sandboxId)}/browser/start`, {
      modes: options.modes,
    });
  }

  sandboxBrowserStop(sandboxId: string): Promise<BrowserStatus> {
    return this.json("POST", `/v1/sandboxes/${encodeURIComponent(sandboxId)}/browser/stop`);
  }

  sandboxBrowserStatus(sandboxId: string): Promise<BrowserStatus> {
    return this.json("GET", `/v1/sandboxes/${encodeURIComponent(sandboxId)}/browser/status`);
  }

  async sandboxBrowserOp<T = unknown>(
    sandboxId: string,
    op: string,
    options: BrowserJobOptions = {},
  ): Promise<T> {
    const cleanOp = op.trim().replace(/^\/+/, "");
    if (!cleanOp) throw new Error("browser op must be a non-empty operation name");
    const { payload, wantJson } = buildBrowserPayload(options);
    const { content, contentType } = await this.#requestWithMeta(
      "POST",
      `/v1/sandboxes/${encodeURIComponent(sandboxId)}/browser/${encodeURIComponent(cleanOp)}`,
      JSON.stringify(payload),
      { headers: { Accept: "*/*" } },
    );
    return decodeBrowserPayload(cleanOp, content, contentType, wantJson) as T;
  }

  sandboxCdpToken(sandboxId: string, options: CdpTokenOptions = {}): Promise<CdpToken> {
    return this.json("POST", `/v1/sandboxes/${encodeURIComponent(sandboxId)}/browser/cdp-token`, { ...options });
  }

  cdpDiscovery(
    sandboxId: string,
    options: CdpDiscoveryOptions & ({ listTargets: true } | { list_targets: true }),
  ): Promise<CdpTargetInfo[]>;
  cdpDiscovery(
    sandboxId: string,
    options?: CdpDiscoveryOptions & { listTargets?: false | undefined; list_targets?: false | undefined },
  ): Promise<CdpVersionInfo>;
  cdpDiscovery(
    sandboxId: string,
    options?: CdpDiscoveryOptions,
  ): Promise<CdpVersionInfo | CdpTargetInfo[]>;
  cdpDiscovery(
    sandboxId: string,
    options: CdpDiscoveryOptions = {},
  ): Promise<CdpVersionInfo | CdpTargetInfo[]> {
    const listTargets = Boolean(options.listTargets ?? options.list_targets);
    const cdpToken = options.cdpToken ?? options.cdp_token;
    const endpoint = listTargets ? "list" : "version";
    const path = `/v1/sandboxes/${encodeURIComponent(sandboxId)}/browser/cdp/json/${endpoint}`;
    if (cdpToken) {
      return this.json("GET", path, undefined, {
        auth: false,
        headers: { "X-CDP-Token": cdpToken },
      });
    }
    return this.json("GET", path);
  }

  verifyCdpToken(
    tokenOrOptions: string | VerifyCdpTokenOptions,
    options?: Omit<VerifyCdpTokenOptions, "token">,
  ): Promise<CdpTokenVerifyResult> {
    const body: Record<string, unknown> =
      typeof tokenOrOptions === "string"
        ? { token: tokenOrOptions, ...(options ?? {}) }
        : { ...tokenOrOptions };
    return this.json("POST", "/v1/browser/cdp-token/verify", body, { auth: false });
  }

  mcpCall(
    method: string,
    params?: Record<string, unknown>,
    requestId: string | number | null = 1,
  ): Promise<JsonRpcResponse> {
    const envelope: Record<string, unknown> = { jsonrpc: "2.0", method };
    if (requestId !== null) envelope["id"] = requestId;
    if (params !== undefined) envelope["params"] = params;
    return this.json("POST", "/mcp", envelope, { strip: false });
  }

  mcpTool(
    name: string,
    args: Record<string, unknown> = {},
    requestId: string | number = 1,
  ): Promise<JsonRpcResponse> {
    return this.mcpCall("tools/call", { name, arguments: args }, requestId);
  }
}

// ---------------------------------------------------------------------------
// RunnerClient
// ---------------------------------------------------------------------------

/** Client for `smortbox-runner` (threads, Live Teleport, swarms, guard, Ed25519 commit signing). */
export class RunnerClient {
  readonly #url: string;
  readonly #key: string | undefined;
  readonly #authHeader: AuthHeaderMode;
  readonly #timeoutMs: number;

  constructor({ url, apiKey, authHeader, timeoutMs }: RunnerConnection = {}) {
    this.#url = validateUrl(url ?? process.env["SMORTBOX_RUNNER_URL"] ?? "http://127.0.0.1:8095");
    this.#key =
      apiKey !== undefined
        ? (apiKey || undefined)
        : (process.env["SMORTBOX_RUNNER_TOKEN"] ?? process.env["SMORTBOX_API_KEY"]);
    this.#authHeader = authHeader ?? "both";
    this.#timeoutMs = timeoutMs ?? RUNNER_TIMEOUT_MS;
  }

  async request(
    method: string,
    path: string,
    body?: string | Uint8Array,
    extraHeaders?: Record<string, string>,
    options: { auth?: boolean } = {},
  ): Promise<Uint8Array> {
    const headers: Record<string, string | number> = {};
    const auth = options.auth ?? true;
    if (auth && this.#key) {
      if (this.#authHeader === "both" || this.#authHeader === "x-api-key") {
        headers["X-API-Key"] = this.#key;
      }
      if (this.#authHeader === "both" || this.#authHeader === "bearer") {
        headers["Authorization"] = `Bearer ${this.#key}`;
      }
    }
    if (extraHeaders) Object.assign(headers, extraHeaders);
    const { status, content } = await sendHttp(this.#url, method, path, headers, body, this.#timeoutMs);
    if (status >= 200 && status < 300) return content;
    throw parseRunnerError(status, content);
  }

  async json<T>(method: string, path: string, body?: Record<string, unknown>): Promise<T> {
    const payload = body === undefined ? undefined : JSON.stringify(stripUndefined(body));
    const raw = await this.request(method, path, payload);
    if (raw.byteLength === 0) return {} as T;
    return JSON.parse(new TextDecoder().decode(raw)) as T;
  }

  healthz(): Promise<{ status: string; service: string; version?: string }> {
    return this.json("GET", "/healthz");
  }

  async metrics(token?: string): Promise<string> {
    const accept = "text/plain; version=0.0.4, text/plain, */*";
    const raw = token
      ? await this.request(
          "GET",
          "/metrics",
          undefined,
          { Authorization: `Bearer ${token}`, "X-Runner-Token": token, Accept: accept },
          { auth: false },
        )
      : await this.request("GET", "/metrics", undefined, { Accept: accept });
    return new TextDecoder().decode(raw);
  }

  harnesses(): Promise<HarnessDescriptor[]> {
    return this.json("GET", "/v1/harnesses");
  }

  createThread(options: CreateThreadOptions = {}): Promise<ThreadRecord> {
    return this.json("POST", "/v1/threads", { harness: "mock", ...options });
  }

  threads(options: ListThreadsOptions = {}): Promise<ThreadRecord[]> {
    const params = new URLSearchParams();
    if (options.includeSideChats ?? options.include_side_chats) {
      params.set("include_side_chats", "true");
    }
    if (options.includeArchived ?? options.include_archived) {
      params.set("include_archived", "true");
    }
    const suffix = params.size > 0 ? `?${params.toString()}` : "";
    return this.json("GET", `/v1/threads${suffix}`);
  }

  listThreads(options: ListThreadsOptions = {}): Promise<ThreadRecord[]> {
    return this.threads(options);
  }

  getThread(threadId: string): Promise<ThreadRecord> {
    return this.json("GET", `/v1/threads/${encodeURIComponent(threadId)}`);
  }

  updateThread(threadId: string, patch: UpdateThreadOptions): Promise<ThreadRecord> {
    return this.json("PATCH", `/v1/threads/${encodeURIComponent(threadId)}`, { ...patch });
  }

  async searchThreads(query: string, options: SearchThreadsOptions = {}): Promise<ThreadSearchHit[]> {
    const params = new URLSearchParams({
      q: query,
      include_archived: options.includeArchived ?? options.include_archived ? "true" : "false",
      limit: String(options.limit ?? 25),
    });
    const res = await this.json<
      ThreadSearchHit[] | { hits?: ThreadSearchHit[]; results?: ThreadSearchHit[] }
    >("GET", `/v1/threads/search?${params.toString()}`);
    return Array.isArray(res) ? res : (res.hits ?? res.results ?? []);
  }

  exportThread(threadId: string, format: "json"): Promise<ThreadExportJson>;
  exportThread(threadId: string, format?: "markdown"): Promise<string>;
  exportThread(threadId: string, format?: ThreadExportFormat): Promise<string | ThreadExportJson>;
  async exportThread(
    threadId: string,
    format: ThreadExportFormat = "markdown",
  ): Promise<string | ThreadExportJson> {
    const params = new URLSearchParams({ format });
    const accept = format === "json" ? "application/json" : "text/markdown, text/plain, */*";
    const raw = await this.request(
      "GET",
      `/v1/threads/${encodeURIComponent(threadId)}/export?${params.toString()}`,
      undefined,
      { Accept: accept },
    );
    const text = new TextDecoder().decode(raw);
    if (format === "json") {
      return JSON.parse(text) as ThreadExportJson;
    }
    return text;
  }

  browse(threadId: string, req: ThreadBrowseRequest): Promise<ThreadBrowseResponse> {
    return this.json("POST", `/v1/threads/${encodeURIComponent(threadId)}/browse`, { ...req });
  }

  async checkpoints(threadId: string, limit = 50): Promise<CheckpointRecord[]> {
    const params = new URLSearchParams({ limit: String(limit) });
    const res = await this.json<{ checkpoints?: CheckpointRecord[] } | CheckpointRecord[]>(
      "GET",
      `/v1/threads/${encodeURIComponent(threadId)}/checkpoints?${params.toString()}`,
    );
    return Array.isArray(res) ? res : (res.checkpoints ?? []);
  }

  createCheckpoint(threadId: string, options: CreateCheckpointOptions = {}): Promise<CheckpointRecord> {
    return this.json("POST", `/v1/threads/${encodeURIComponent(threadId)}/checkpoints`, { ...options });
  }

  restoreCheckpoint(
    threadId: string,
    checkpointId: string,
    options: RestoreCheckpointOptions = {},
  ): Promise<RestoreCheckpointResponse> {
    return this.json(
      "POST",
      `/v1/threads/${encodeURIComponent(threadId)}/checkpoints/${encodeURIComponent(checkpointId)}/restore`,
      { ...options },
    );
  }

  forkThread(threadId: string, options: ForkThreadOptions = {}): Promise<ForkThreadResponse> {
    return this.json("POST", `/v1/threads/${encodeURIComponent(threadId)}/fork`, { ...options });
  }

  files(threadId: string, options: ThreadFilesOptions = {}): Promise<ThreadFilesResponse> {
    const params = new URLSearchParams({ path: options.path ?? "." });
    if (options.smortbox_url) params.set("smortbox_url", options.smortbox_url);
    if (options.smortbox_api_key) params.set("smortbox_api_key", options.smortbox_api_key);
    return this.json("GET", `/v1/threads/${encodeURIComponent(threadId)}/files?${params.toString()}`);
  }

  fileContent(
    threadId: string,
    path: string,
    options: ThreadFileContentOptions = {},
  ): Promise<ThreadFileContentResponse> {
    const params = new URLSearchParams({ path });
    if (options.smortbox_url) params.set("smortbox_url", options.smortbox_url);
    if (options.smortbox_api_key) params.set("smortbox_api_key", options.smortbox_api_key);
    return this.json("GET", `/v1/threads/${encodeURIComponent(threadId)}/files/content?${params.toString()}`);
  }

  deleteThread(threadId: string): Promise<{ deleted: boolean; id: string }> {
    return this.json("DELETE", `/v1/threads/${encodeURIComponent(threadId)}`);
  }

  sendPrompt(threadId: string, prompt: string, options: SendPromptOptions = {}): Promise<PromptResponse> {
    return this.json("POST", `/v1/threads/${encodeURIComponent(threadId)}/prompts`, {
      prompt,
      ...options,
    });
  }

  exec(threadId: string, command: string, options: ThreadExecOptions = {}): Promise<ThreadExecResult> {
    return this.json("POST", `/v1/threads/${encodeURIComponent(threadId)}/exec`, {
      command,
      ...options,
    });
  }

  async approvals(threadId: string): Promise<ApprovalRecord[]> {
    const res = await this.json<{ approvals?: ApprovalRecord[] } | ApprovalRecord[]>(
      "GET",
      `/v1/threads/${encodeURIComponent(threadId)}/approvals`,
    );
    return Array.isArray(res) ? res : (res.approvals ?? []);
  }

  resolveApproval(
    threadId: string,
    approvalId: string,
    decision: ApprovalDecision,
  ): Promise<ApprovalResolveResult> {
    return this.json(
      "POST",
      `/v1/threads/${encodeURIComponent(threadId)}/approvals/${encodeURIComponent(approvalId)}`,
      { decision },
    );
  }

  async events(
    threadId: string,
    options: { afterSeq?: number | undefined; follow?: boolean | undefined } = {},
  ): Promise<EventRecord[]> {
    const params = new URLSearchParams();
    if (options.afterSeq !== undefined) params.set("after_seq", String(options.afterSeq));
    if (options.follow !== undefined) params.set("follow", options.follow ? "true" : "false");
    const suffix = params.size > 0 ? `?${params.toString()}` : "";
    const res = await this.json<{ events?: EventRecord[] } | EventRecord[]>(
      "GET",
      `/v1/threads/${encodeURIComponent(threadId)}/events${suffix}`,
    );
    return Array.isArray(res) ? res : (res.events ?? []);
  }

  interrupt(threadId: string): Promise<ThreadRecord> {
    return this.json("POST", `/v1/threads/${encodeURIComponent(threadId)}/interrupt`);
  }

  closeThread(threadId: string, options: { keepWorktree?: boolean | undefined } = {}): Promise<ThreadRecord> {
    return this.json("POST", `/v1/threads/${encodeURIComponent(threadId)}/close`, {
      keep_worktree: options.keepWorktree ?? false,
    });
  }

  teleport(threadId: string, options: TeleportOptions = {}): Promise<TeleportResponse> {
    return this.json("POST", `/v1/threads/${encodeURIComponent(threadId)}/teleport`, { ...options });
  }

  importBundle(bundle: TeleportBundle, options: ImportBundleOptions = {}): Promise<ThreadRecord> {
    return this.json("POST", "/v1/threads/import", {
      bundle,
      target_mode: options.target_mode ?? "local",
      target_workspace_path: options.target_workspace_path,
      target_sandbox_id: options.target_sandbox_id,
      target_environment_name: options.target_environment_name,
    });
  }

  sideChat(threadId: string, options: SideChatOptions = {}): Promise<SideChatResponse> {
    return this.json("POST", `/v1/threads/${encodeURIComponent(threadId)}/side-chat`, { ...options });
  }

  spawnSwarm(options: SpawnSwarmOptions): Promise<SwarmResponse> {
    return this.json("POST", "/v1/swarms", { ...options });
  }

  diff(threadId: string): Promise<ThreadDiff> {
    return this.json("GET", `/v1/threads/${encodeURIComponent(threadId)}/diff`);
  }

  commit(threadId: string, options: CommitOptions): Promise<ThreadCommitResult> {
    return this.json("POST", `/v1/threads/${encodeURIComponent(threadId)}/commit`, {
      allow_empty: false,
      ...options,
    });
  }

  prepareSleep(
    threadId: string,
    options: {
      authDir?: string | undefined;
      smortboxUrl?: string | undefined;
      smortboxApiKey?: string | undefined;
    } = {},
  ): Promise<SleepPrepReport> {
    return this.json("POST", `/v1/threads/${encodeURIComponent(threadId)}/prepare-sleep`, {
      auth_dir: options.authDir,
      smortbox_url: options.smortboxUrl,
      smortbox_api_key: options.smortboxApiKey,
    });
  }

  async credentials(): Promise<CredentialMeta[]> {
    const res = await this.json<{ credentials?: CredentialMeta[] } | CredentialMeta[]>(
      "GET",
      "/v1/credentials",
    );
    return Array.isArray(res) ? res : (res.credentials ?? []);
  }

  setCredential(
    provider: string,
    credentials: Record<string, unknown> | string,
    options: { label?: string | undefined } = {},
  ): Promise<CredentialMeta> {
    return this.json("POST", "/v1/credentials", {
      provider,
      credentials,
      label: options.label,
    });
  }

  deleteCredential(provider: string): Promise<{ deleted: boolean; provider?: string }> {
    return this.json("DELETE", `/v1/credentials/${encodeURIComponent(provider)}`);
  }

  environments(): Promise<EnvironmentRecord[]> {
    return this.json("GET", "/v1/environments");
  }

  upsertEnvironment(options: UpsertEnvironmentOptions): Promise<EnvironmentRecord> {
    return this.json("POST", "/v1/environments", { ...options });
  }

  automations(): Promise<AutomationRecord[]> {
    return this.json("GET", "/v1/automations");
  }

  createAutomation(options: CreateAutomationOptions): Promise<AutomationRecord> {
    return this.json("POST", "/v1/automations", { harness: "mock", ...options });
  }

  deleteAutomation(automationId: string): Promise<{ deleted: boolean; id: string }> {
    return this.json("DELETE", `/v1/automations/${encodeURIComponent(automationId)}`);
  }

  runAutomation(automationId: string): Promise<AutomationRunResponse> {
    return this.json("POST", `/v1/automations/${encodeURIComponent(automationId)}/run`);
  }

  async automationRuns(automationId: string, limit = 50): Promise<AutomationRunRecord[]> {
    const params = new URLSearchParams({ limit: String(limit) });
    const res = await this.json<AutomationRunRecord[] | { runs?: AutomationRunRecord[] }>(
      "GET",
      `/v1/automations/${encodeURIComponent(automationId)}/runs?${params.toString()}`,
    );
    return Array.isArray(res) ? res : (res.runs ?? []);
  }

  guardCheck(command: string, computerAccess: ComputerAccess = "ask"): Promise<GuardDecision> {
    return this.json("POST", "/v1/guard/check", { command, computer_access: computerAccess });
  }

  gitPublicKey(): Promise<PublicKeyInfo> {
    return this.json("GET", "/v1/git/public-key");
  }

  gitSign(payload: string, namespace?: string): Promise<SignedCommitPayload> {
    return this.json("POST", "/v1/git/sign", { payload, namespace });
  }

  gitVerify(
    payload: string,
    signature: string,
    options: { namespace?: string | undefined; publicKey?: string | undefined } = {},
  ): Promise<GitVerifyResponse> {
    return this.json("POST", "/v1/git/verify", {
      payload,
      signature,
      namespace: options.namespace,
      public_key: options.publicKey,
    });
  }
}

export { CloudClient as SmortboxCloud, RunnerClient as SmortboxRunner };
