import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { DEFAULT_API_URL } from "./mcp-init.mjs";
import { detectSkillTargets } from "./skills.mjs";

export const DEFAULT_NODE_URL = "http://127.0.0.1:8080";
export const DEFAULT_CLOUD_URL = DEFAULT_API_URL;
export const DEFAULT_LOCAL_CLOUD_URL = "http://127.0.0.1:8090";
export const DEFAULT_RUNNER_URL = "http://127.0.0.1:8095";

const LOCAL_HOSTS = new Set(["127.0.0.1", "localhost", "::1", "[::1]"]);
const VALID_TELEPORT_MODES = new Set(["cloud", "local", "worktree"]);
const VALID_MEMBER_ROLES = new Set(["owner", "admin", "member"]);
const VALID_EFFORT_LEVELS = new Set(["low", "medium", "high", "max"]);
const VALID_COMPUTER_ACCESS = new Set(["off", "read", "ask", "full"]);
const VALID_EXPORT_FORMATS = new Set(["markdown", "md", "json"]);
const VALID_USAGE_EXPORT_FORMATS = new Set(["csv", "json"]);
const VALID_NODE_STATUSES = new Set(["draining", "healthy", "online", "offline"]);
const BROWSER_OP_MAP = new Map([
  ["render", "render"],
  ["markdown", "markdown"],
  ["md", "markdown"],
  ["html", "html"],
  ["text", "text"],
  ["links", "links"],
  ["metadata", "metadata"],
  ["meta", "metadata"],
  ["tables", "tables"],
  ["extract", "extract"],
  ["eval", "evaluate"],
  ["evaluate", "evaluate"],
  ["screenshot", "screenshot"],
  ["shot", "screenshot"],
  ["pdf", "pdf"],
]);
const BINARY_BROWSER_OPS = new Set(["screenshot", "pdf"]);

function credentialsFilePath(homeDir) {
  return path.join(path.resolve(homeDir), ".config", "smortbox", "credentials.json");
}

function readSavedCredentials(homeDir) {
  const filePath = credentialsFilePath(homeDir);
  if (!fs.existsSync(filePath)) return null;
  try {
    const parsed = JSON.parse(fs.readFileSync(filePath, "utf8"));
    return parsed && typeof parsed === "object" ? parsed : null;
  } catch {
    return null;
  }
}

function validateUrl(rawUrl, label = "URL") {
  let parsed;
  try {
    parsed = new URL(rawUrl);
  } catch {
    throw new Error(`invalid ${label}: ${rawUrl}`);
  }
  const local = parsed.protocol === "http:" && LOCAL_HOSTS.has(parsed.hostname);
  if (parsed.protocol !== "https:" && !local) {
    throw new Error(
      `${label} must start with https:// (or http://localhost / http://127.0.0.1), got ${rawUrl}`,
    );
  }
  return rawUrl.replace(/\/+$/, "");
}

function parseFlagValue(args, index, flag) {
  const arg = args[index];
  const eq = arg.indexOf("=");
  if (eq !== -1) {
    const value = arg.slice(eq + 1);
    if (!value) throw new Error(`${flag} requires a value`);
    return { value, consumed: 0 };
  }
  const next = args[index + 1];
  if (next === undefined || next.startsWith("-")) {
    throw new Error(`${flag} requires a value`);
  }
  return { value: next, consumed: 1 };
}

function matchFlag(arg, ...names) {
  for (const name of names) {
    if (arg === name || arg.startsWith(`${name}=`)) return name;
  }
  return null;
}

function parsePositiveInt(raw, flag) {
  const parsed = Number.parseInt(raw, 10);
  if (!Number.isFinite(parsed) || parsed <= 0 || String(parsed) !== raw.trim()) {
    throw new Error(`${flag} must be a positive integer, got "${raw}"`);
  }
  return parsed;
}

function parsePositiveFloat(raw, flag) {
  const parsed = Number(raw);
  if (!Number.isFinite(parsed) || parsed <= 0) {
    throw new Error(`${flag} must be a positive number, got "${raw}"`);
  }
  return parsed;
}

function parseCsvList(raw) {
  return String(raw)
    .split(",")
    .map((item) => item.trim())
    .filter(Boolean);
}

function parseBoolFlag(raw, flag) {
  const normalized = String(raw).trim().toLowerCase();
  if (normalized === "true" || normalized === "1") return true;
  if (normalized === "false" || normalized === "0") return false;
  throw new Error(`${flag} must be true or false, got "${raw}"`);
}

function toWsBaseUrl(httpBaseUrl) {
  if (httpBaseUrl.startsWith("https://")) {
    return `wss://${httpBaseUrl.slice("https://".length)}`;
  }
  if (httpBaseUrl.startsWith("http://")) {
    return `ws://${httpBaseUrl.slice("http://".length)}`;
  }
  return httpBaseUrl;
}

function parsePrometheusSamples(text) {
  const samples = [];
  for (const rawLine of String(text).split(/\r?\n/)) {
    const line = rawLine.trim();
    if (!line || line.startsWith("#")) continue;
    const match = line.match(/^([a-zA-Z_:][a-zA-Z0-9_:]*)(\{[^}]*\})?\s+([^\s]+)(?:\s+.*)?$/);
    if (!match) continue;
    const [, name, rawLabels, rawValue] = match;
    const value = Number(rawValue);
    samples.push({
      name,
      labels: rawLabels || null,
      value: Number.isFinite(value) ? value : rawValue,
    });
  }
  return samples;
}

function resolveCloudAuth({ apiKey, cloudUrl, homeDir, env }) {
  const saved = readSavedCredentials(homeDir);
  const resolvedKey = apiKey ?? env.SMORTBOX_API_KEY ?? saved?.api_key ?? "";
  const rawUrl = cloudUrl || env.SMORTBOX_CLOUD_URL || env.SMORTBOX_URL || saved?.url || DEFAULT_CLOUD_URL;
  return {
    baseUrl: validateUrl(rawUrl, "cloud URL"),
    apiKey: resolvedKey,
  };
}

function resolveRunnerAuth({ apiKey, runnerUrl, homeDir, env }) {
  const saved = readSavedCredentials(homeDir);
  const resolvedKey = apiKey ?? env.SMORTBOX_RUNNER_TOKEN ?? env.SMORTBOX_API_KEY ?? saved?.api_key ?? "";
  const rawUrl = runnerUrl || env.SMORTBOX_RUNNER_URL || DEFAULT_RUNNER_URL;
  return {
    baseUrl: validateUrl(rawUrl, "runner URL"),
    apiKey: resolvedKey,
  };
}

function extractErrorMessage(data, fallback) {
  if (!data || typeof data !== "object") return fallback;
  if (data.error && typeof data.error === "object") {
    const code = data.error.code ? `[${data.error.code}] ` : "";
    return `${code}${data.error.message || fallback}`;
  }
  if (typeof data.error === "string") return data.error;
  if (typeof data.message === "string") {
    const code = data.code ? `[${data.code}] ` : "";
    return `${code}${data.message}`;
  }
  return fallback;
}

async function apiJson({ baseUrl, method, apiPath, apiKey, body, requireAuth = false, headers = {} }) {
  if (requireAuth && !apiKey) {
    throw new Error(
      "missing API key: set SMORTBOX_API_KEY, pass --api-key, or run `smortbox login`",
    );
  }
  const reqHeaders = {
    Accept: "application/json",
    ...headers,
  };
  if (apiKey) {
    reqHeaders.Authorization = `Bearer ${apiKey}`;
    reqHeaders["X-API-Key"] = apiKey;
  }
  let payload;
  if (body !== undefined) {
    reqHeaders["Content-Type"] = "application/json";
    const cleaned = {};
    for (const [k, v] of Object.entries(body)) {
      if (v !== undefined) cleaned[k] = v;
    }
    payload = JSON.stringify(cleaned);
  }

  const response = await fetch(`${baseUrl}${apiPath}`, {
    method,
    headers: reqHeaders,
    body: payload,
    redirect: "manual",
  });

  if (response.status >= 300 && response.status < 400) {
    throw new Error(`refused unexpected HTTP ${response.status} redirect from ${baseUrl}${apiPath}`);
  }

  const text = await response.text();
  let data = {};
  if (text.trim()) {
    try {
      data = JSON.parse(text);
    } catch {
      data = { message: text.trim() };
    }
  }

  if (!response.ok) {
    throw new Error(
      `request ${method} ${apiPath} failed (${response.status}): ${extractErrorMessage(data, response.statusText)}`,
    );
  }
  return data;
}

async function apiRaw({
  baseUrl,
  method,
  apiPath,
  apiKey,
  body,
  requireAuth = false,
  headers = {},
  accept = "*/*",
}) {
  if (requireAuth && !apiKey) {
    throw new Error(
      "missing API key: set SMORTBOX_API_KEY, pass --api-key, or run `smortbox login`",
    );
  }
  const reqHeaders = {
    Accept: accept,
    ...headers,
  };
  if (apiKey) {
    reqHeaders.Authorization = `Bearer ${apiKey}`;
    reqHeaders["X-API-Key"] = apiKey;
  }
  let payload;
  if (body !== undefined) {
    reqHeaders["Content-Type"] = "application/json";
    const cleaned = {};
    for (const [k, v] of Object.entries(body)) {
      if (v !== undefined) cleaned[k] = v;
    }
    payload = JSON.stringify(cleaned);
  }

  const response = await fetch(`${baseUrl}${apiPath}`, {
    method,
    headers: reqHeaders,
    body: payload,
    redirect: "manual",
  });

  if (response.status >= 300 && response.status < 400) {
    throw new Error(`refused unexpected HTTP ${response.status} redirect from ${baseUrl}${apiPath}`);
  }

  const buffer = Buffer.from(await response.arrayBuffer());
  const contentType = response.headers.get("content-type") || "";

  if (!response.ok) {
    const text = buffer.toString("utf8");
    let data = {};
    if (text.trim()) {
      try {
        data = JSON.parse(text);
      } catch {
        data = { message: text.trim() };
      }
    }
    throw new Error(
      `request ${method} ${apiPath} failed (${response.status}): ${extractErrorMessage(data, response.statusText)}`,
    );
  }

  return { buffer, contentType };
}

async function resolveDefaultOrgId({ baseUrl, apiKey, explicitOrg }) {
  if (explicitOrg) return explicitOrg;
  try {
    const usage = await apiJson({
      baseUrl,
      method: "GET",
      apiPath: "/v1/usage",
      apiKey,
      requireAuth: true,
    });
    if (usage && typeof usage.org_id === "string" && usage.org_id) {
      return usage.org_id;
    }
  } catch {
    // Fall back to /v1/orgs lookup below.
  }
  const orgsRes = await apiJson({
    baseUrl,
    method: "GET",
    apiPath: "/v1/orgs",
    apiKey,
    requireAuth: true,
  });
  const list = Array.isArray(orgsRes) ? orgsRes : (orgsRes.orgs ?? []);
  const first = list[0];
  if (first && (first.id || first.slug)) {
    return first.id || first.slug;
  }
  throw new Error("could not determine organization ID; pass --org <id>");
}

// ---------------------------------------------------------------------------
// 1. smortbox ssh <sandbox-id>
// ---------------------------------------------------------------------------

export function sshHelpText() {
  return `Usage: smortbox ssh <sandbox-id> [options]

Mint a short-lived Ed25519-signed SSH / Connect token via smortbox-cloud.

Options:
  --cloud-url <url>     Cloud API base URL (default: SMORTBOX_CLOUD_URL or ${DEFAULT_CLOUD_URL})
  --ttl <seconds>       Token TTL in seconds (default: 900, max: 3600)
  --principal <user>    SSH principal username (default: root)
  --print-only          Print token, expiry, and ready-to-run ssh command only
  --api-key <key>       Override SMORTBOX_API_KEY
  --home <path>         Override home directory for saved credentials
  --json                Output raw JSON response
  -h, --help            Show this help
`;
}

export async function runSshCommand(args, io = {}) {
  const stdout = io.stdout ?? process.stdout;
  const env = io.env ?? process.env;

  if (args.length === 0 || args[0] === "-h" || args[0] === "--help" || args[0] === "help") {
    stdout.write(sshHelpText());
    return 0;
  }

  let sandboxId;
  let cloudUrl;
  let ttl = 900;
  let principal = "root";
  let printOnly = false;
  let apiKey;
  let homeDir = os.homedir();
  let jsonOut = false;

  for (let i = 0; i < args.length; i += 1) {
    const arg = args[i];
    if (arg === "-h" || arg === "--help") {
      stdout.write(sshHelpText());
      return 0;
    }
    if (arg === "--print-only") {
      printOnly = true;
    } else if (arg === "--json") {
      jsonOut = true;
    } else if (matchFlag(arg, "--cloud-url", "--url")) {
      const parsed = parseFlagValue(args, i, "--cloud-url");
      cloudUrl = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--ttl", "--ttl-seconds")) {
      const parsed = parseFlagValue(args, i, "--ttl");
      ttl = parsePositiveInt(parsed.value, "--ttl");
      i += parsed.consumed;
    } else if (matchFlag(arg, "--principal")) {
      const parsed = parseFlagValue(args, i, "--principal");
      principal = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--api-key")) {
      const parsed = parseFlagValue(args, i, "--api-key");
      apiKey = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--home")) {
      const parsed = parseFlagValue(args, i, "--home");
      homeDir = parsed.value;
      i += parsed.consumed;
    } else if (arg.startsWith("-")) {
      throw new Error(`unknown option for ssh: ${arg}`);
    } else if (!sandboxId) {
      sandboxId = arg;
    } else {
      throw new Error(`unexpected argument for ssh: ${arg}`);
    }
  }

  if (!sandboxId) {
    throw new Error("missing <sandbox-id> (usage: smortbox ssh <sandbox-id>)");
  }

  const { baseUrl, apiKey: key } = resolveCloudAuth({ apiKey, cloudUrl, homeDir, env });
  const data = await apiJson({
    baseUrl,
    method: "POST",
    apiPath: `/v1/sandboxes/${encodeURIComponent(sandboxId)}/ssh-token`,
    apiKey: key,
    requireAuth: true,
    body: {
      ttl_seconds: ttl,
      principal,
    },
  });

  if (jsonOut) {
    stdout.write(`${JSON.stringify(data, null, 2)}\n`);
    return 0;
  }

  const effectivePrincipal = data.principal || principal;
  const sshCommand = data.ssh_command || `ssh ${effectivePrincipal}@${sandboxId}`;
  stdout.write(`Sandbox:     ${data.sandbox_id || sandboxId}\n`);
  stdout.write(`Principal:   ${effectivePrincipal}\n`);
  stdout.write(`Token:       ${data.token}\n`);
  stdout.write(`Expires:     ${data.expires_at}\n`);
  if (data.connect_url) {
    stdout.write(`Connect URL: ${data.connect_url}\n`);
  }
  stdout.write(`SSH Command: ${sshCommand}\n`);
  if (printOnly) {
    stdout.write(`(print-only mode: copy and run the SSH command above)\n`);
  }
  return 0;
}

// ---------------------------------------------------------------------------
// 2. smortbox claim <code>
// ---------------------------------------------------------------------------

export function claimHelpText() {
  return `Usage: smortbox claim <code> [options]

Approve or deny an autonomous agent self-signup claim code on smortbox-cloud.

Options:
  --approve             Approve the agent claim request (default)
  --deny                Deny the agent claim request
  --scopes <a,b>        Comma-separated scopes to grant (narrows requested scopes)
  --cloud-url <url>     Cloud API base URL (default: SMORTBOX_CLOUD_URL or ${DEFAULT_CLOUD_URL})
  --api-key <key>       Override SMORTBOX_API_KEY
  --home <path>         Override home directory for saved credentials
  --json                Output raw JSON response
  -h, --help            Show this help
`;
}

export async function runClaimCommand(args, io = {}) {
  const stdout = io.stdout ?? process.stdout;
  const env = io.env ?? process.env;

  if (args.length === 0 || args[0] === "-h" || args[0] === "--help" || args[0] === "help") {
    stdout.write(claimHelpText());
    return 0;
  }

  let code;
  let approveFlag = false;
  let denyFlag = false;
  let scopes;
  let cloudUrl;
  let apiKey;
  let homeDir = os.homedir();
  let jsonOut = false;

  for (let i = 0; i < args.length; i += 1) {
    const arg = args[i];
    if (arg === "-h" || arg === "--help") {
      stdout.write(claimHelpText());
      return 0;
    }
    if (arg === "--approve") {
      approveFlag = true;
    } else if (arg === "--deny") {
      denyFlag = true;
    } else if (arg === "--json") {
      jsonOut = true;
    } else if (matchFlag(arg, "--scopes", "--scope")) {
      const parsed = parseFlagValue(args, i, "--scopes");
      const items = parseCsvList(parsed.value);
      scopes = scopes ? [...scopes, ...items] : items;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--cloud-url", "--url")) {
      const parsed = parseFlagValue(args, i, "--cloud-url");
      cloudUrl = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--api-key")) {
      const parsed = parseFlagValue(args, i, "--api-key");
      apiKey = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--home")) {
      const parsed = parseFlagValue(args, i, "--home");
      homeDir = parsed.value;
      i += parsed.consumed;
    } else if (arg.startsWith("-")) {
      throw new Error(`unknown option for claim: ${arg}`);
    } else if (!code) {
      code = arg;
    } else {
      throw new Error(`unexpected argument for claim: ${arg}`);
    }
  }

  if (approveFlag && denyFlag) {
    throw new Error("cannot specify both --approve and --deny");
  }
  if (!code) {
    throw new Error("missing <code> (usage: smortbox claim <code> [--approve | --deny])");
  }

  const decision = denyFlag ? "deny" : "approve";
  const { baseUrl, apiKey: key } = resolveCloudAuth({ apiKey, cloudUrl, homeDir, env });
  const data = await apiJson({
    baseUrl,
    method: "POST",
    apiPath: "/v1/agent-auth/claim",
    apiKey: key,
    requireAuth: true,
    body: {
      code,
      decision,
      scopes,
    },
  });

  if (jsonOut) {
    stdout.write(`${JSON.stringify(data, null, 2)}\n`);
    return 0;
  }

  const granted = Array.isArray(data.granted_scopes) && data.granted_scopes.length > 0
    ? data.granted_scopes.join(", ")
    : "none";
  stdout.write(`Claim Code:     ${data.code || code}\n`);
  stdout.write(`Status:         ${data.status || (decision === "deny" ? "denied" : "approved")}\n`);
  if (data.org_id) {
    stdout.write(`Organization:   ${data.org_id}\n`);
  }
  stdout.write(`Granted Scopes: ${granted}\n`);
  return 0;
}

// ---------------------------------------------------------------------------
// 3. smortbox org <usage|credits|audit|keys|members>
// ---------------------------------------------------------------------------

export function orgHelpText() {
  return `Usage: smortbox org <subcommand> [options]

Manage your Smortbox Cloud organization, billing credits, keys, members, and audit logs.

Subcommands:
  usage                 Show plan limits, credit balance, and active machines
  credits               Show balance or add prepaid credits with --amount-usd <n>
  audit                 Inspect immutable organization audit logs
  keys [list|create|revoke]
                        List, mint, or revoke scoped sbk_... API keys
  members [list|add]    List or upsert organization team members and roles

Common options:
  --org <id>            Organization ID or slug (auto-detected if omitted)
  --cloud-url <url>     Cloud API base URL (default: SMORTBOX_CLOUD_URL or ${DEFAULT_CLOUD_URL})
  --api-key <key>       Override SMORTBOX_API_KEY
  --home <path>         Override home directory for saved credentials
  --json                Output raw JSON response
  -h, --help            Show this help

Subcommand options:
  credits:  --amount-usd <n> [--description <text>] [--reference-id <id>]
  audit:    [--action <event>] [--limit <n>]
  keys:     create --name <name> [--scopes a,b] [--expires-in <seconds>]
            revoke <key-id>
  members:  add --role <owner|admin|member> [--email <addr>] [--user-id <id>] [--name <name>]
`;
}

export async function runOrgCommand(args, io = {}) {
  const stdout = io.stdout ?? process.stdout;
  const env = io.env ?? process.env;

  if (args.length === 0 || args[0] === "-h" || args[0] === "--help" || args[0] === "help") {
    stdout.write(orgHelpText());
    return 0;
  }

  const subcommand = args[0];
  const rest = args.slice(1);

  if (rest.includes("-h") || rest.includes("--help")) {
    stdout.write(orgHelpText());
    return 0;
  }

  let org;
  let cloudUrl;
  let apiKey;
  let homeDir = os.homedir();
  let jsonOut = false;

  // Subcommand-specific options
  let amountUsd;
  let description;
  let referenceId;
  let actionFilter;
  let limit;
  let keyName;
  let scopes;
  let expiresIn;
  let role;
  let email;
  let userId;
  let memberName;
  const positional = [];

  for (let i = 0; i < rest.length; i += 1) {
    const arg = rest[i];
    if (arg === "--json") {
      jsonOut = true;
    } else if (matchFlag(arg, "--org")) {
      const parsed = parseFlagValue(rest, i, "--org");
      org = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--cloud-url", "--url")) {
      const parsed = parseFlagValue(rest, i, "--cloud-url");
      cloudUrl = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--api-key")) {
      const parsed = parseFlagValue(rest, i, "--api-key");
      apiKey = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--home")) {
      const parsed = parseFlagValue(rest, i, "--home");
      homeDir = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--amount-usd", "--amount")) {
      const parsed = parseFlagValue(rest, i, "--amount-usd");
      amountUsd = parsePositiveFloat(parsed.value, "--amount-usd");
      i += parsed.consumed;
    } else if (matchFlag(arg, "--description")) {
      const parsed = parseFlagValue(rest, i, "--description");
      description = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--reference-id")) {
      const parsed = parseFlagValue(rest, i, "--reference-id");
      referenceId = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--action")) {
      const parsed = parseFlagValue(rest, i, "--action");
      actionFilter = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--limit")) {
      const parsed = parseFlagValue(rest, i, "--limit");
      limit = parsePositiveInt(parsed.value, "--limit");
      i += parsed.consumed;
    } else if (matchFlag(arg, "--name")) {
      const parsed = parseFlagValue(rest, i, "--name");
      keyName = parsed.value;
      memberName = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--scopes", "--scope")) {
      const parsed = parseFlagValue(rest, i, "--scopes");
      const items = parseCsvList(parsed.value);
      scopes = scopes ? [...scopes, ...items] : items;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--expires-in", "--expires-in-seconds")) {
      const parsed = parseFlagValue(rest, i, "--expires-in");
      expiresIn = parsePositiveInt(parsed.value, "--expires-in");
      i += parsed.consumed;
    } else if (matchFlag(arg, "--role")) {
      const parsed = parseFlagValue(rest, i, "--role");
      role = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--email")) {
      const parsed = parseFlagValue(rest, i, "--email");
      email = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--user-id")) {
      const parsed = parseFlagValue(rest, i, "--user-id");
      userId = parsed.value;
      i += parsed.consumed;
    } else if (arg.startsWith("-")) {
      throw new Error(`unknown option for org ${subcommand}: ${arg}`);
    } else {
      positional.push(arg);
    }
  }

  const { baseUrl, apiKey: key } = resolveCloudAuth({ apiKey, cloudUrl, homeDir, env });

  if (subcommand === "usage") {
    const data = await apiJson({
      baseUrl,
      method: "GET",
      apiPath: "/v1/usage",
      apiKey: key,
      requireAuth: true,
    });
    if (jsonOut) {
      stdout.write(`${JSON.stringify(data, null, 2)}\n`);
      return 0;
    }
    const balance = typeof data.credit_balance_usd === "number"
      ? `$${data.credit_balance_usd.toFixed(2)}`
      : "$0.00";
    stdout.write(`Organization: ${data.org_id}\n`);
    stdout.write(`Plan:         ${data.plan}\n`);
    stdout.write(`Credits:      ${balance}\n`);
    stdout.write(`Machines:     ${data.running_machines ?? 0} running / ${data.total_machines ?? 0} total\n`);
    if (data.totals && typeof data.totals.total_cost_usd === "number") {
      stdout.write(`Metered Spend: $${data.totals.total_cost_usd.toFixed(4)}\n`);
    }
    return 0;
  }

  if (subcommand === "credits") {
    if (amountUsd !== undefined) {
      const data = await apiJson({
        baseUrl,
        method: "POST",
        apiPath: "/v1/billing/credits",
        apiKey: key,
        requireAuth: true,
        body: {
          amount_usd: amountUsd,
          description,
          reference_id: referenceId,
        },
      });
      if (jsonOut) {
        stdout.write(`${JSON.stringify(data, null, 2)}\n`);
        return 0;
      }
      const newBalance = typeof data.balance_usd === "number"
        ? `$${data.balance_usd.toFixed(2)}`
        : "updated";
      stdout.write(`Added Credits: $${amountUsd.toFixed(2)}\n`);
      stdout.write(`New Balance:   ${newBalance}\n`);
      return 0;
    }

    const usage = await apiJson({
      baseUrl,
      method: "GET",
      apiPath: "/v1/usage",
      apiKey: key,
      requireAuth: true,
    });
    if (jsonOut) {
      stdout.write(`${JSON.stringify(usage, null, 2)}\n`);
      return 0;
    }
    const balance = typeof usage.credit_balance_usd === "number"
      ? `$${usage.credit_balance_usd.toFixed(2)}`
      : "$0.00";
    stdout.write(`Organization: ${usage.org_id}\n`);
    stdout.write(`Plan:         ${usage.plan}\n`);
    stdout.write(`Balance:      ${balance}\n`);
    const ledger = Array.isArray(usage.recent_ledger) ? usage.recent_ledger : [];
    for (const entry of ledger) {
      const delta = typeof entry.delta_usd === "number" ? entry.delta_usd.toFixed(2) : String(entry.delta_usd ?? "");
      stdout.write(`  ${entry.created_at ?? ""}  ${entry.kind ?? "ledger"}  $${delta}  ${entry.description ?? ""}\n`);
    }
    return 0;
  }

  if (subcommand === "audit") {
    const orgId = await resolveDefaultOrgId({ baseUrl, apiKey: key, explicitOrg: org });
    const params = new URLSearchParams();
    if (actionFilter) params.set("action", actionFilter);
    if (limit !== undefined) params.set("limit", String(limit));
    const suffix = params.size > 0 ? `?${params.toString()}` : "";
    const data = await apiJson({
      baseUrl,
      method: "GET",
      apiPath: `/v1/orgs/${encodeURIComponent(orgId)}/audit-logs${suffix}`,
      apiKey: key,
      requireAuth: true,
    });
    if (jsonOut) {
      stdout.write(`${JSON.stringify(data, null, 2)}\n`);
      return 0;
    }
    const entries = Array.isArray(data)
      ? data
      : (data.audit_logs ?? data.logs ?? data.events ?? []);
    stdout.write(`Audit Logs (${orgId}): ${entries.length} entries\n`);
    for (const entry of entries) {
      const target = entry.target_id ? ` target=${entry.target_id}` : "";
      stdout.write(`  ${entry.created_at ?? ""}  ${entry.action}  actor=${entry.actor ?? "unknown"}${target}\n`);
    }
    return 0;
  }

  if (subcommand === "keys") {
    const action = positional[0] || "list";
    if (action === "list" || action === "ls") {
      const data = await apiJson({
        baseUrl,
        method: "GET",
        apiPath: "/v1/keys",
        apiKey: key,
        requireAuth: true,
      });
      if (jsonOut) {
        stdout.write(`${JSON.stringify(data, null, 2)}\n`);
        return 0;
      }
      const list = Array.isArray(data) ? data : (data.keys ?? []);
      stdout.write(`API Keys: ${list.length}\n`);
      for (const item of list) {
        const keyScopes = Array.isArray(item.scopes) ? item.scopes.join(",") : "";
        const status = item.revoked_at ? "revoked" : "active";
        stdout.write(`  ${item.id}  ${item.name}  [${status}]  scopes=${keyScopes}\n`);
      }
      return 0;
    }
    if (action === "create") {
      if (!keyName) {
        throw new Error("org keys create requires --name <name>");
      }
      const data = await apiJson({
        baseUrl,
        method: "POST",
        apiPath: "/v1/keys",
        apiKey: key,
        requireAuth: true,
        body: {
          name: keyName,
          scopes: scopes && scopes.length > 0 ? scopes : ["*"],
          expires_in_seconds: expiresIn,
        },
      });
      if (jsonOut) {
        stdout.write(`${JSON.stringify(data, null, 2)}\n`);
        return 0;
      }
      stdout.write(`Key ID:  ${data.key?.id ?? ""}\n`);
      stdout.write(`Name:    ${data.key?.name ?? keyName}\n`);
      stdout.write(`API Key: ${data.api_key}\n`);
      return 0;
    }
    if (action === "revoke" || action === "rm" || action === "delete") {
      const keyId = positional[1];
      if (!keyId) {
        throw new Error("org keys revoke requires <key-id>");
      }
      const data = await apiJson({
        baseUrl,
        method: "DELETE",
        apiPath: `/v1/keys/${encodeURIComponent(keyId)}`,
        apiKey: key,
        requireAuth: true,
      });
      if (jsonOut) {
        stdout.write(`${JSON.stringify(data, null, 2)}\n`);
        return 0;
      }
      stdout.write(`Revoked key ${keyId}\n`);
      return 0;
    }
    throw new Error(`unknown org keys action: ${action} (expected list, create, or revoke)`);
  }

  if (subcommand === "members") {
    const orgId = await resolveDefaultOrgId({ baseUrl, apiKey: key, explicitOrg: org });
    const action = positional[0] || (role ? "add" : "list");
    if (action === "list" || action === "ls") {
      const data = await apiJson({
        baseUrl,
        method: "GET",
        apiPath: `/v1/orgs/${encodeURIComponent(orgId)}/members`,
        apiKey: key,
        requireAuth: true,
      });
      if (jsonOut) {
        stdout.write(`${JSON.stringify(data, null, 2)}\n`);
        return 0;
      }
      const members = Array.isArray(data) ? data : (data.members ?? []);
      stdout.write(`Members (${orgId}): ${members.length}\n`);
      for (const m of members) {
        stdout.write(`  ${m.user_id ?? ""}  ${m.email ?? ""}  ${m.name ?? ""}  role=${m.role}\n`);
      }
      return 0;
    }
    if (action === "add" || action === "upsert" || action === "set") {
      if (!role || !VALID_MEMBER_ROLES.has(role)) {
        throw new Error("org members add requires --role <owner|admin|member>");
      }
      if (!userId && !email) {
        throw new Error("org members add requires --email <email> or --user-id <id>");
      }
      const data = await apiJson({
        baseUrl,
        method: "POST",
        apiPath: `/v1/orgs/${encodeURIComponent(orgId)}/members`,
        apiKey: key,
        requireAuth: true,
        body: {
          user_id: userId,
          email,
          name: memberName,
          role,
        },
      });
      if (jsonOut) {
        stdout.write(`${JSON.stringify(data, null, 2)}\n`);
        return 0;
      }
      stdout.write(`Updated member ${data.email || data.user_id} in ${orgId}: role=${data.role}\n`);
      return 0;
    }
    throw new Error(`unknown org members action: ${action} (expected list or add)`);
  }

  throw new Error(
    `unknown org subcommand: ${subcommand} (expected usage, credits, audit, keys, or members)`,
  );
}

// ---------------------------------------------------------------------------
// 4. smortbox teleport <thread-id> --to <cloud|local|worktree>
// ---------------------------------------------------------------------------

export function teleportHelpText() {
  return `Usage: smortbox teleport <thread-id> --to <cloud|local|worktree> [options]

Freeze a runner thread, bundle its transcript + uncommitted Git patch, and teleport it live.

Options:
  --to <mode>           Destination mode: cloud, local, or worktree
  --runner-url <url>    Runner base URL (default: SMORTBOX_RUNNER_URL or ${DEFAULT_RUNNER_URL})
  --workspace <path>    Target workspace path
  --sandbox-id <id>     Existing target sandbox ID for cloud mode
  --target-url <url>    Remote runner URL for cross-host teleport
  --env <name>          Named cloud environment to attach
  --export-only         Export Teleport bundle without importing into a target thread
  --api-key <key>       Override SMORTBOX_RUNNER_TOKEN / SMORTBOX_API_KEY
  --home <path>         Override home directory for saved credentials
  --json                Output raw JSON response
  -h, --help            Show this help
`;
}

export async function runTeleportCommand(args, io = {}) {
  const stdout = io.stdout ?? process.stdout;
  const env = io.env ?? process.env;

  if (args.length === 0 || args[0] === "-h" || args[0] === "--help" || args[0] === "help") {
    stdout.write(teleportHelpText());
    return 0;
  }

  let threadId;
  let targetMode;
  let runnerUrl;
  let targetWorkspacePath;
  let targetSandboxId;
  let targetUrl;
  let targetEnvironmentName;
  let exportOnly = false;
  let apiKey;
  let homeDir = os.homedir();
  let jsonOut = false;

  for (let i = 0; i < args.length; i += 1) {
    const arg = args[i];
    if (arg === "-h" || arg === "--help") {
      stdout.write(teleportHelpText());
      return 0;
    }
    if (arg === "--export-only") {
      exportOnly = true;
    } else if (arg === "--json") {
      jsonOut = true;
    } else if (matchFlag(arg, "--to", "--mode")) {
      const parsed = parseFlagValue(args, i, "--to");
      targetMode = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--runner-url")) {
      const parsed = parseFlagValue(args, i, "--runner-url");
      runnerUrl = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--workspace", "--target-workspace")) {
      const parsed = parseFlagValue(args, i, "--workspace");
      targetWorkspacePath = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--sandbox-id", "--target-sandbox")) {
      const parsed = parseFlagValue(args, i, "--sandbox-id");
      targetSandboxId = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--target-url")) {
      const parsed = parseFlagValue(args, i, "--target-url");
      targetUrl = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--env", "--environment")) {
      const parsed = parseFlagValue(args, i, "--env");
      targetEnvironmentName = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--api-key")) {
      const parsed = parseFlagValue(args, i, "--api-key");
      apiKey = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--home")) {
      const parsed = parseFlagValue(args, i, "--home");
      homeDir = parsed.value;
      i += parsed.consumed;
    } else if (arg.startsWith("-")) {
      throw new Error(`unknown option for teleport: ${arg}`);
    } else if (!threadId) {
      threadId = arg;
    } else {
      throw new Error(`unexpected argument for teleport: ${arg}`);
    }
  }

  if (!threadId) {
    throw new Error("missing <thread-id> (usage: smortbox teleport <thread-id> --to <cloud|local|worktree>)");
  }
  if (!exportOnly) {
    if (!targetMode) {
      throw new Error("teleport requires --to <cloud|local|worktree> (or --export-only)");
    }
    if (!VALID_TELEPORT_MODES.has(targetMode)) {
      throw new Error(`invalid --to mode "${targetMode}" (expected cloud, local, or worktree)`);
    }
  } else if (targetMode && !VALID_TELEPORT_MODES.has(targetMode)) {
    throw new Error(`invalid --to mode "${targetMode}" (expected cloud, local, or worktree)`);
  }

  const { baseUrl, apiKey: key } = resolveRunnerAuth({ apiKey, runnerUrl, homeDir, env });
  const data = await apiJson({
    baseUrl,
    method: "POST",
    apiPath: `/v1/threads/${encodeURIComponent(threadId)}/teleport`,
    apiKey: key,
    body: {
      target_mode: targetMode,
      target_workspace_path: targetWorkspacePath,
      target_url: targetUrl,
      target_sandbox_id: targetSandboxId,
      target_environment_name: targetEnvironmentName,
      export_only: exportOnly,
    },
  });

  if (jsonOut) {
    stdout.write(`${JSON.stringify(data, null, 2)}\n`);
    return 0;
  }

  const srcId = data.bundle?.thread?.id || threadId;
  const target = data.target_thread;
  stdout.write(`Source Thread: ${srcId} (state=${data.bundle?.thread?.state ?? "teleported"})\n`);
  if (target) {
    stdout.write(`Target Thread: ${target.id} (mode=${target.mode}, state=${target.state})\n`);
    if (target.sandbox_id) {
      stdout.write(`Sandbox:       ${target.sandbox_id}\n`);
    }
  } else {
    stdout.write(`Exported Teleport bundle v${data.bundle?.version ?? 1} (export-only)\n`);
  }
  return 0;
}

// ---------------------------------------------------------------------------
// 5. smortbox swarm "<prompt>" --harnesses claude_code,codex
// ---------------------------------------------------------------------------

export function swarmHelpText() {
  return `Usage: smortbox swarm "<prompt>" --harnesses claude_code,codex [options]

Spawn a parallel Zerg multi-harness swarm (optionally VM-forked from a warm sandbox).

Options:
  --harnesses <a,b>     Comma-separated harnesses (e.g. claude_code,codex,opencode,pi,gemini,cursor,hermes)
  --mode <mode>         Execution mode: cloud, worktree, or local
  --fork-from <sbx-id>  Warm sandbox ID to live CoW-fork for parallel workers
  --name <name>         Optional swarm display name
  --workspace <path>    Workspace repository path
  --model <model>       Optional model override for workers
  --effort <level>      Reasoning effort: low, medium, high, or max
  --image <name>        Sandbox template image when running in cloud mode
  --cpus <n>            vCPUs per cloud swarm sandbox
  --memory-mb <mb>      Memory in MB per cloud swarm sandbox
  --runner-url <url>    Runner base URL (default: SMORTBOX_RUNNER_URL or ${DEFAULT_RUNNER_URL})
  --api-key <key>       Override SMORTBOX_RUNNER_TOKEN / SMORTBOX_API_KEY
  --home <path>         Override home directory for saved credentials
  --json                Output raw JSON response
  -h, --help            Show this help
`;
}

export async function runSwarmCommand(args, io = {}) {
  const stdout = io.stdout ?? process.stdout;
  const env = io.env ?? process.env;

  if (args.length === 0 || args[0] === "-h" || args[0] === "--help" || args[0] === "help") {
    stdout.write(swarmHelpText());
    return 0;
  }

  const promptParts = [];
  let harnesses = [];
  let mode;
  let forkFrom;
  let name;
  let workspacePath;
  let model;
  let effort;
  let sandboxImage;
  let sandboxCpus;
  let sandboxMemoryMb;
  let runnerUrl;
  let apiKey;
  let homeDir = os.homedir();
  let jsonOut = false;

  for (let i = 0; i < args.length; i += 1) {
    const arg = args[i];
    if (arg === "-h" || arg === "--help") {
      stdout.write(swarmHelpText());
      return 0;
    }
    if (arg === "--json") {
      jsonOut = true;
    } else if (matchFlag(arg, "--harnesses", "--harness")) {
      const parsed = parseFlagValue(args, i, "--harnesses");
      harnesses.push(...parseCsvList(parsed.value));
      i += parsed.consumed;
    } else if (matchFlag(arg, "--mode")) {
      const parsed = parseFlagValue(args, i, "--mode");
      if (!VALID_TELEPORT_MODES.has(parsed.value)) {
        throw new Error(`invalid --mode "${parsed.value}" (expected cloud, worktree, or local)`);
      }
      mode = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--fork-from", "--source-sandbox-id")) {
      const parsed = parseFlagValue(args, i, "--fork-from");
      forkFrom = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--name")) {
      const parsed = parseFlagValue(args, i, "--name");
      name = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--workspace")) {
      const parsed = parseFlagValue(args, i, "--workspace");
      workspacePath = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--model")) {
      const parsed = parseFlagValue(args, i, "--model");
      model = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--effort")) {
      const parsed = parseFlagValue(args, i, "--effort");
      effort = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--image", "--template")) {
      const parsed = parseFlagValue(args, i, "--image");
      sandboxImage = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--cpus")) {
      const parsed = parseFlagValue(args, i, "--cpus");
      sandboxCpus = parsePositiveInt(parsed.value, "--cpus");
      i += parsed.consumed;
    } else if (matchFlag(arg, "--memory-mb", "--memory")) {
      const parsed = parseFlagValue(args, i, "--memory-mb");
      sandboxMemoryMb = parsePositiveInt(parsed.value, "--memory-mb");
      i += parsed.consumed;
    } else if (matchFlag(arg, "--runner-url")) {
      const parsed = parseFlagValue(args, i, "--runner-url");
      runnerUrl = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--api-key")) {
      const parsed = parseFlagValue(args, i, "--api-key");
      apiKey = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--home")) {
      const parsed = parseFlagValue(args, i, "--home");
      homeDir = parsed.value;
      i += parsed.consumed;
    } else if (arg.startsWith("-")) {
      throw new Error(`unknown option for swarm: ${arg}`);
    } else {
      promptParts.push(arg);
    }
  }

  const prompt = promptParts.join(" ").trim();
  if (!prompt) {
    throw new Error("missing <prompt> (usage: smortbox swarm \"<prompt>\" --harnesses claude_code,codex)");
  }
  if (harnesses.length === 0) {
    harnesses = ["claude_code", "codex"];
  }

  const targets = harnesses.map((harness) => {
    const target = { harness };
    if (mode) target.mode = mode;
    if (model) target.model = model;
    if (effort) target.effort = effort;
    return target;
  });

  const { baseUrl, apiKey: key } = resolveRunnerAuth({ apiKey, runnerUrl, homeDir, env });
  const data = await apiJson({
    baseUrl,
    method: "POST",
    apiPath: "/v1/swarms",
    apiKey: key,
    body: {
      name,
      prompt,
      mode,
      source_sandbox_id: forkFrom,
      workspace_path: workspacePath,
      sandbox_image: sandboxImage,
      sandbox_cpus: sandboxCpus,
      sandbox_memory_mb: sandboxMemoryMb,
      targets,
    },
  });

  if (jsonOut) {
    stdout.write(`${JSON.stringify(data, null, 2)}\n`);
    return 0;
  }

  stdout.write(`Swarm ID: ${data.swarm_id}\n`);
  if (data.name) {
    stdout.write(`Name:     ${data.name}\n`);
  }
  if (data.source_sandbox_id || forkFrom) {
    stdout.write(`Forked:   ${data.source_sandbox_id || forkFrom}\n`);
  }
  if (Array.isArray(data.forked_sandbox_ids) && data.forked_sandbox_ids.length > 0) {
    stdout.write(`VMs:      ${data.forked_sandbox_ids.join(", ")}\n`);
  }
  const results = Array.isArray(data.results) ? data.results : [];
  stdout.write(`Workers:  ${results.length}\n`);
  for (const worker of results) {
    const tid = worker.thread?.id ?? "-";
    const guard = worker.guard_blocked ? " [guard_blocked]" : "";
    stdout.write(`  - ${worker.harness} (${worker.mode ?? mode ?? "local"}) thread=${tid}${guard}\n`);
  }
  return 0;
}

// ---------------------------------------------------------------------------
// 6. smortbox doctor
// ---------------------------------------------------------------------------

export function doctorHelpText() {
  return `Usage: smortbox doctor [options]

Inspect local Smortbox setup: credentials, agent skills, native binary, and service health.

Options:
  --home <path>         Override home directory for credentials & skills checks
  --url <url>           Node API URL to probe /healthz (default: SMORTBOX_URL or ${DEFAULT_NODE_URL})
  --cloud-url <url>     Cloud API URL to probe /healthz (default: SMORTBOX_CLOUD_URL or ${DEFAULT_LOCAL_CLOUD_URL})
  --runner-url <url>    Runner URL to probe /healthz (default: SMORTBOX_RUNNER_URL or ${DEFAULT_RUNNER_URL})
  --offline             Skip all network /healthz probes
  --json                Output structured JSON report
  -h, --help            Show this help
`;
}

async function probeHealthz(rawUrl) {
  const start = Date.now();
  const baseUrl = rawUrl.replace(/\/+$/, "");
  try {
    const res = await fetch(`${baseUrl}/healthz`, {
      method: "GET",
      headers: { Accept: "application/json, text/plain" },
      redirect: "manual",
      signal: AbortSignal.timeout(2000),
    });
    const latencyMs = Date.now() - start;
    if (res.ok) {
      return {
        status: "pass",
        detail: `${baseUrl}/healthz (${res.status}, ${latencyMs}ms)`,
      };
    }
    return {
      status: "warn",
      detail: `${baseUrl}/healthz returned HTTP ${res.status}`,
    };
  } catch (error) {
    return {
      status: "warn",
      detail: `${baseUrl}/healthz unreachable (${error.message})`,
    };
  }
}

export async function runDoctorCommand(args, io = {}) {
  const stdout = io.stdout ?? process.stdout;
  const env = io.env ?? process.env;
  const findNativeBinary = io.findNativeBinary ?? (() => null);

  let homeDir = os.homedir();
  let nodeUrl = env.SMORTBOX_URL || DEFAULT_NODE_URL;
  let cloudUrl = env.SMORTBOX_CLOUD_URL || DEFAULT_LOCAL_CLOUD_URL;
  let runnerUrl = env.SMORTBOX_RUNNER_URL || DEFAULT_RUNNER_URL;
  let offline = false;
  let jsonOut = false;

  for (let i = 0; i < args.length; i += 1) {
    const arg = args[i];
    if (arg === "-h" || arg === "--help") {
      stdout.write(doctorHelpText());
      return 0;
    }
    if (arg === "--offline") {
      offline = true;
    } else if (arg === "--json") {
      jsonOut = true;
    } else if (matchFlag(arg, "--home")) {
      const parsed = parseFlagValue(args, i, "--home");
      homeDir = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--url")) {
      const parsed = parseFlagValue(args, i, "--url");
      nodeUrl = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--cloud-url")) {
      const parsed = parseFlagValue(args, i, "--cloud-url");
      cloudUrl = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--runner-url")) {
      const parsed = parseFlagValue(args, i, "--runner-url");
      runnerUrl = parsed.value;
      i += parsed.consumed;
    } else {
      throw new Error(`unknown option for doctor: ${arg}`);
    }
  }

  const checks = [];

  // 1. Credentials check (never prints secret material)
  const saved = readSavedCredentials(homeDir);
  if (env.SMORTBOX_API_KEY) {
    checks.push({
      name: "credentials",
      status: "pass",
      detail: "SMORTBOX_API_KEY set in environment",
    });
  } else if (saved?.api_key) {
    checks.push({
      name: "credentials",
      status: "pass",
      detail: `saved credentials at ${credentialsFilePath(homeDir)}`,
    });
  } else {
    checks.push({
      name: "credentials",
      status: "warn",
      detail: "no API key found (run `smortbox login --agent` or set SMORTBOX_API_KEY)",
    });
  }

  // 2. Installed agent skills check
  const skillTargets = detectSkillTargets({ homeDir, all: true });
  const installedCount = skillTargets.filter((t) => fs.existsSync(t.filePath)).length;
  if (installedCount > 0) {
    checks.push({
      name: "skills",
      status: "pass",
      detail: `${installedCount}/${skillTargets.length} agent skill directories installed`,
    });
  } else {
    checks.push({
      name: "skills",
      status: "warn",
      detail: `0/${skillTargets.length} agent skill directories installed (run \`smortbox skills install\`)`,
    });
  }

  // 3. Native smortbox binary check
  const nativeBin = findNativeBinary(env);
  if (nativeBin) {
    checks.push({
      name: "binary",
      status: "pass",
      detail: `native binary found at ${nativeBin}`,
    });
  } else {
    checks.push({
      name: "binary",
      status: "warn",
      detail: "native `smortbox` binary not found on PATH (set SMORTBOX_BIN or install release)",
    });
  }

  // 4. Service /healthz probes (node, cloud, runner)
  const services = [
    { name: "node", url: nodeUrl },
    { name: "cloud", url: cloudUrl },
    { name: "runner", url: runnerUrl },
  ];

  if (offline) {
    for (const svc of services) {
      checks.push({
        name: svc.name,
        status: "skip",
        detail: `${svc.url}/healthz skipped (--offline)`,
      });
    }
  } else {
    const probed = await Promise.all(
      services.map(async (svc) => ({
        name: svc.name,
        ...(await probeHealthz(svc.url)),
      })),
    );
    checks.push(...probed);
  }

  const summary = {
    passed: checks.filter((c) => c.status === "pass").length,
    warnings: checks.filter((c) => c.status === "warn").length,
    skipped: checks.filter((c) => c.status === "skip").length,
  };

  if (jsonOut) {
    stdout.write(`${JSON.stringify({ checks, summary }, null, 2)}\n`);
    return 0;
  }

  for (const check of checks) {
    const badge = check.status === "pass" ? "PASS" : check.status === "warn" ? "WARN" : "SKIP";
    stdout.write(`[${badge}] ${check.name.padEnd(12)} ${check.detail}\n`);
  }
  stdout.write(
    `\nSummary: ${summary.passed} passed, ${summary.warnings} warning${summary.warnings === 1 ? "" : "s"}, ${summary.skipped} skipped\n`,
  );
  return 0;
}

// ---------------------------------------------------------------------------
// 7. smortbox browser <op> [url|sandbox-id] [options]
// ---------------------------------------------------------------------------

export function browserHelpText() {
  return `Usage: smortbox browser <subcommand> [url|sandbox-id] [options]

Drive Blood Browser (26 MB · Zero Chromium) via Smortbox Cloud or an isolated Firecracker sandbox.

Subcommands:
  health                     Check Blood Browser gateway & pool readiness
  render [url]               Multi-output render (markdown, html, text, screenshot, data)
  markdown [url]             Render page with JS and output clean LLM-ready Markdown
  html [url]                 Render page and output post-JS DOM HTML
  text [url]                 Render page and output visible plain text
  links [url]                Extract resolved hyperlinks (url, text, rel, internal)
  metadata [url]             Extract title, meta tags, Open Graph & JSON-LD metadata
  tables [url]               Extract HTML tables as JSON or CSV
  extract [url] --spec JSON  Extract structured JSON using CSS selectors
  eval [url] --script JS     Evaluate JavaScript on the rendered page
  screenshot [url]           Capture PNG/JPEG screenshot (use -o to save to file)
  pdf [url]                  Print rendered page to PDF (use -o to save to file)
  cdp <sandbox-id>           Mint an ephemeral Ed25519 sbcdp_v1 CDP token for a sandbox
  cdp-discovery <sandbox-id> Query CDP /json/version (or /json/list with --list)
  cdp-url <sandbox-id>       Build the WebSocket CDP gateway URL for a sandbox

Options:
  --url <url>                Target HTTP(S) URL (or pass as positional argument)
  --html <html>              Raw HTML document to render instead of fetching a URL
  --spec <json>              JSON extraction spec for \`extract\`
  --script <js>              JavaScript expression/script for \`eval\` (or \`render --outputs data\`)
  --outputs <a,b>            Comma-separated outputs for \`render\` (markdown,html,text,screenshot,data)
  --session <name>           Org-namespaced session name to persist cookies & HTTP cache
  --sandbox <id>             Route browser op inside a specific Firecracker sandbox (or target for \`cdp\`)
  --list                     Query /json/list instead of /json/version (\`cdp-discovery\`)
  --cdp-token <token>        Ephemeral sbcdp_v1 token (\`cdp-discovery\` / \`cdp-url\`)
  --full-page                Capture full scrollable page height
  --selector <css>           Scope capture/extraction to a CSS selector
  --width <px>               Viewport width in pixels
  --height <px>              Viewport height in pixels
  --dark                     Emulate prefers-color-scheme: dark
  --main-only                Extract primary content block only (markdown)
  --paper <size>             Paper format for \`pdf\` (e.g. A4, Letter)
  --landscape                Use landscape orientation for \`pdf\`
  --format <fmt>             Output format (png/jpeg for screenshot; json/csv for tables)
  --wait-until <state>       Readiness trigger: settled, load, domcontentloaded, networkidle
  --wait-for <css>           CSS selector to wait for before capturing
  --timeout-ms <ms>          Job timeout in milliseconds
  -o, --out <path>           Write PNG, PDF, Markdown, HTML, or JSON output to file
  --cloud-url <url>          Cloud API base URL (default: SMORTBOX_CLOUD_URL or ${DEFAULT_CLOUD_URL})
  --ttl <seconds>            CDP token TTL in seconds for \`cdp\` (default: 300, max: 3600)
  --print-only               Print CDP token, expiry, and Playwright snippet only (\`cdp\`)
  --api-key <key>            Override SMORTBOX_API_KEY
  --home <path>              Override home directory for saved credentials
  --json                     Request/output structured JSON envelope
  -h, --help                 Show this help
`;
}

export async function runBrowserCommand(args, io = {}) {
  const stdout = io.stdout ?? process.stdout;
  const env = io.env ?? process.env;

  if (args.length === 0 || args[0] === "-h" || args[0] === "--help" || args[0] === "help") {
    stdout.write(browserHelpText());
    return 0;
  }

  const subcommand = args[0];
  const rest = args.slice(1);

  if (rest.includes("-h") || rest.includes("--help")) {
    stdout.write(browserHelpText());
    return 0;
  }

  let url;
  let html;
  let specRaw;
  let script;
  let outputs;
  let session;
  let sandboxId;
  let fullPage = false;
  let selector;
  let width;
  let height;
  let dark = false;
  let mainOnly = false;
  let paper;
  let landscape = false;
  let format;
  let waitUntil;
  let waitFor;
  let timeoutMs;
  let outPath;
  let cloudUrl;
  let ttl;
  let printOnly = false;
  let listTargets = false;
  let cdpToken;
  let apiKey;
  let homeDir = os.homedir();
  let jsonOut = false;
  const positional = [];

  for (let i = 0; i < rest.length; i += 1) {
    const arg = rest[i];
    if (arg === "--full-page") {
      fullPage = true;
    } else if (arg === "--dark") {
      dark = true;
    } else if (arg === "--main-only") {
      mainOnly = true;
    } else if (arg === "--landscape") {
      landscape = true;
    } else if (arg === "--print-only") {
      printOnly = true;
    } else if (arg === "--list") {
      listTargets = true;
    } else if (arg === "--json") {
      jsonOut = true;
    } else if (matchFlag(arg, "--cdp-token", "--token")) {
      const parsed = parseFlagValue(rest, i, "--cdp-token");
      cdpToken = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--url")) {
      const parsed = parseFlagValue(rest, i, "--url");
      url = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--html")) {
      const parsed = parseFlagValue(rest, i, "--html");
      html = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--spec")) {
      const parsed = parseFlagValue(rest, i, "--spec");
      specRaw = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--script")) {
      const parsed = parseFlagValue(rest, i, "--script");
      script = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--outputs", "--output-types")) {
      const parsed = parseFlagValue(rest, i, "--outputs");
      const items = parseCsvList(parsed.value);
      outputs = outputs ? [...outputs, ...items] : items;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--session")) {
      const parsed = parseFlagValue(rest, i, "--session");
      session = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--sandbox", "--sandbox-id")) {
      const parsed = parseFlagValue(rest, i, "--sandbox");
      sandboxId = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--selector")) {
      const parsed = parseFlagValue(rest, i, "--selector");
      selector = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--width")) {
      const parsed = parseFlagValue(rest, i, "--width");
      width = parsePositiveInt(parsed.value, "--width");
      i += parsed.consumed;
    } else if (matchFlag(arg, "--height")) {
      const parsed = parseFlagValue(rest, i, "--height");
      height = parsePositiveInt(parsed.value, "--height");
      i += parsed.consumed;
    } else if (matchFlag(arg, "--paper")) {
      const parsed = parseFlagValue(rest, i, "--paper");
      paper = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--format")) {
      const parsed = parseFlagValue(rest, i, "--format");
      format = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--wait-until")) {
      const parsed = parseFlagValue(rest, i, "--wait-until");
      waitUntil = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--wait-for")) {
      const parsed = parseFlagValue(rest, i, "--wait-for");
      waitFor = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--timeout-ms", "--timeout")) {
      const parsed = parseFlagValue(rest, i, "--timeout-ms");
      timeoutMs = parsePositiveInt(parsed.value, "--timeout-ms");
      i += parsed.consumed;
    } else if (matchFlag(arg, "-o", "--out", "--output")) {
      const parsed = parseFlagValue(rest, i, "-o/--out");
      outPath = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--cloud-url")) {
      const parsed = parseFlagValue(rest, i, "--cloud-url");
      cloudUrl = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--ttl", "--ttl-seconds")) {
      const parsed = parseFlagValue(rest, i, "--ttl");
      ttl = parsePositiveInt(parsed.value, "--ttl");
      i += parsed.consumed;
    } else if (matchFlag(arg, "--api-key")) {
      const parsed = parseFlagValue(rest, i, "--api-key");
      apiKey = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--home")) {
      const parsed = parseFlagValue(rest, i, "--home");
      homeDir = parsed.value;
      i += parsed.consumed;
    } else if (arg.startsWith("-")) {
      throw new Error(`unknown option for browser ${subcommand}: ${arg}`);
    } else {
      positional.push(arg);
    }
  }

  const { baseUrl, apiKey: key } = resolveCloudAuth({ apiKey, cloudUrl, homeDir, env });

  if (subcommand === "health") {
    const data = await apiJson({
      baseUrl,
      method: "GET",
      apiPath: "/v1/browser/health",
      apiKey: key,
      requireAuth: true,
    });
    if (jsonOut) {
      stdout.write(`${JSON.stringify(data, null, 2)}\n`);
      return 0;
    }
    const status = data.status ?? (data.healthy === false ? "degraded" : "ok");
    stdout.write(`Blood Browser: ${status}\n`);
    if (data.version) stdout.write(`Version:       ${data.version}\n`);
    if (data.pool_configured !== undefined) {
      stdout.write(`Pool:          ${data.pool_configured ? (data.pool_healthy === false ? "configured (unhealthy)" : "ready") : "disabled (sandbox-only)"}\n`);
    }
    return 0;
  }

  if (subcommand === "cdp") {
    const targetSandbox = sandboxId || positional[0];
    if (!targetSandbox) {
      throw new Error("missing <sandbox-id> (usage: smortbox browser cdp <sandbox-id> [--ttl 300] [--print-only])");
    }
    const data = await apiJson({
      baseUrl,
      method: "POST",
      apiPath: `/v1/sandboxes/${encodeURIComponent(targetSandbox)}/browser/cdp-token`,
      apiKey: key,
      requireAuth: true,
      body: {
        ttl_seconds: ttl,
      },
    });
    if (jsonOut) {
      const rendered = `${JSON.stringify(data, null, 2)}\n`;
      if (outPath) {
        fs.mkdirSync(path.dirname(path.resolve(outPath)), { recursive: true });
        fs.writeFileSync(outPath, rendered, "utf8");
        stdout.write(`Wrote ${Buffer.byteLength(rendered)} bytes to ${outPath}\n`);
      } else {
        stdout.write(rendered);
      }
      return 0;
    }
    const cdpUrl = data.cdp_url || data.ws_url || data.http_url || "";
    const lines = [
      `Sandbox:    ${data.sandbox_id || targetSandbox}`,
      `Token:      ${data.token}`,
      `Expires:    ${data.expires_at}`,
    ];
    if (cdpUrl) {
      lines.push(`CDP URL:    ${cdpUrl}`);
      lines.push(`Playwright: await chromium.connectOverCDP(${JSON.stringify(cdpUrl)})`);
    }
    if (printOnly) {
      lines.push("(print-only mode: pass the CDP URL above to Playwright or Puppeteer)");
    }
    const output = `${lines.join("\n")}\n`;
    if (outPath) {
      fs.mkdirSync(path.dirname(path.resolve(outPath)), { recursive: true });
      fs.writeFileSync(outPath, output, "utf8");
      stdout.write(`Wrote ${Buffer.byteLength(output)} bytes to ${outPath}\n`);
    } else {
      stdout.write(output);
    }
    return 0;
  }

  if (subcommand === "cdp-discovery") {
    const targetSandbox = sandboxId || positional[0];
    if (!targetSandbox) {
      throw new Error(
        "missing <sandbox-id> (usage: smortbox browser cdp-discovery <sandbox-id> [--list] [--cdp-token <tok>])",
      );
    }
    const endpoint = listTargets ? "list" : "version";
    const data = await apiJson({
      baseUrl,
      method: "GET",
      apiPath: `/v1/sandboxes/${encodeURIComponent(targetSandbox)}/browser/cdp/json/${endpoint}`,
      apiKey: cdpToken ? "" : key,
      requireAuth: !cdpToken,
      headers: cdpToken ? { "X-CDP-Token": cdpToken } : {},
    });
    let output;
    if (jsonOut) {
      output = `${JSON.stringify(data, null, 2)}\n`;
    } else if (Array.isArray(data)) {
      const lines = [`CDP Targets (${targetSandbox}): ${data.length}`];
      for (const target of data) {
        const ws = target.webSocketDebuggerUrl ? ` ws=${target.webSocketDebuggerUrl}` : "";
        lines.push(`  ${target.id ?? "-"}  [${target.type ?? "page"}]  ${target.title ?? ""}  ${target.url ?? ""}${ws}`);
      }
      output = `${lines.join("\n")}\n`;
    } else {
      const lines = [`Sandbox:          ${targetSandbox}`];
      if (data.Browser) lines.push(`Browser:          ${data.Browser}`);
      if (data["Protocol-Version"]) lines.push(`Protocol-Version: ${data["Protocol-Version"]}`);
      if (data.webSocketDebuggerUrl) lines.push(`WebSocket URL:    ${data.webSocketDebuggerUrl}`);
      if (lines.length === 1) {
        output = `${JSON.stringify(data, null, 2)}\n`;
      } else {
        output = `${lines.join("\n")}\n`;
      }
    }
    if (outPath) {
      fs.mkdirSync(path.dirname(path.resolve(outPath)), { recursive: true });
      fs.writeFileSync(outPath, output, "utf8");
      stdout.write(`Wrote ${Buffer.byteLength(output)} bytes to ${outPath}\n`);
    } else {
      stdout.write(output);
    }
    return 0;
  }

  if (subcommand === "cdp-url") {
    const targetSandbox = sandboxId || positional[0];
    if (!targetSandbox) {
      throw new Error(
        "missing <sandbox-id> (usage: smortbox browser cdp-url <sandbox-id> [--cdp-token <tok>])",
      );
    }
    const base = `${toWsBaseUrl(baseUrl)}/v1/sandboxes/${encodeURIComponent(targetSandbox)}/browser/cdp`;
    const wsUrl = cdpToken ? `${base}?token=${encodeURIComponent(cdpToken)}` : base;
    const output = jsonOut
      ? `${JSON.stringify({ sandbox_id: targetSandbox, ws_url: wsUrl, has_token: Boolean(cdpToken) }, null, 2)}\n`
      : `${wsUrl}\n`;
    if (outPath) {
      fs.mkdirSync(path.dirname(path.resolve(outPath)), { recursive: true });
      fs.writeFileSync(outPath, output, "utf8");
      stdout.write(`Wrote ${Buffer.byteLength(output)} bytes to ${outPath}\n`);
    } else {
      stdout.write(output);
    }
    return 0;
  }

  const apiOp = BROWSER_OP_MAP.get(subcommand);
  if (!apiOp) {
    throw new Error(
      `unknown browser subcommand: ${subcommand} (expected health, render, markdown, html, text, links, metadata, tables, extract, eval, screenshot, pdf, cdp, cdp-discovery, or cdp-url)`,
    );
  }

  if (!url && positional[0]) {
    url = positional[0];
  }
  if (!url && !html) {
    throw new Error(`browser ${subcommand} requires a <url>, --url <url>, or --html <html>`);
  }

  let spec;
  if (specRaw !== undefined) {
    try {
      spec = JSON.parse(specRaw);
    } catch (error) {
      throw new Error(`invalid JSON for --spec: ${error.message}`);
    }
  }
  if (apiOp === "extract" && spec === undefined) {
    throw new Error("browser extract requires --spec <json>");
  }
  if (apiOp === "evaluate" && !script) {
    throw new Error("browser eval requires --script <js>");
  }

  const body = {
    url,
    html,
    sandbox_id: sandboxId,
    session,
    width,
    height,
    full_page: fullPage || undefined,
    selector,
    script,
    spec,
    outputs: outputs && outputs.length > 0 ? outputs : (apiOp === "render" ? ["markdown"] : undefined),
    wait_until: waitUntil,
    wait_for: waitFor,
    timeout_ms: timeoutMs,
    format,
    dark: dark || undefined,
    paper,
    landscape: landscape || undefined,
    main_only: mainOnly || undefined,
    json: jsonOut || undefined,
  };

  const { buffer, contentType } = await apiRaw({
    baseUrl,
    method: "POST",
    apiPath: `/v1/browser/${encodeURIComponent(apiOp)}`,
    apiKey: key,
    requireAuth: true,
    body,
    accept: "*/*",
  });

  const isBinary = BINARY_BROWSER_OPS.has(apiOp) && !jsonOut;
  if (isBinary) {
    if (outPath) {
      fs.mkdirSync(path.dirname(path.resolve(outPath)), { recursive: true });
      fs.writeFileSync(outPath, buffer);
      stdout.write(`Wrote ${buffer.byteLength} bytes to ${outPath}\n`);
    } else {
      stdout.write(buffer);
    }
    return 0;
  }

  const mediaType = (contentType.split(";", 1)[0] || "").trim().toLowerCase();
  const rawText = buffer.toString("utf8");
  let formatted = rawText;
  if (mediaType === "application/json" || mediaType.endsWith("+json") || jsonOut) {
    try {
      formatted = `${JSON.stringify(JSON.parse(rawText), null, 2)}\n`;
    } catch {
      formatted = rawText.endsWith("\n") ? rawText : `${rawText}\n`;
    }
  } else if (formatted && !formatted.endsWith("\n")) {
    formatted = `${formatted}\n`;
  }

  if (outPath) {
    fs.mkdirSync(path.dirname(path.resolve(outPath)), { recursive: true });
    fs.writeFileSync(outPath, formatted, "utf8");
    stdout.write(`Wrote ${Buffer.byteLength(formatted)} bytes to ${outPath}\n`);
  } else {
    stdout.write(formatted);
  }
  return 0;
}

// ---------------------------------------------------------------------------
// 8. smortbox status [--json]
// ---------------------------------------------------------------------------

export function statusHelpText() {
  return `Usage: smortbox status [options]

Check reachability and live metadata across Cloud, Node, and Runner services.
Offline services are reported clearly without crashing.

Options:
  --cloud-url <url>     Cloud API base URL (default: SMORTBOX_CLOUD_URL or ${DEFAULT_LOCAL_CLOUD_URL})
  --url <url>           Node API base URL (default: SMORTBOX_URL or ${DEFAULT_NODE_URL})
  --runner-url <url>    Runner API base URL (default: SMORTBOX_RUNNER_URL or ${DEFAULT_RUNNER_URL})
  --api-key <key>       Override SMORTBOX_API_KEY
  --node-token <tok>    Optional X-Node-Token for Cloud /metrics
  --home <path>         Override home directory for saved credentials
  --json                Output structured JSON status report
  -h, --help            Show this help
`;
}

async function fetchWithTimeout(url, options = {}, timeoutMs = 2000) {
  const start = Date.now();
  try {
    const response = await fetch(url, {
      method: "GET",
      redirect: "manual",
      signal: AbortSignal.timeout(timeoutMs),
      ...options,
    });
    const text = await response.text();
    const latencyMs = Date.now() - start;
    return {
      ok: response.ok,
      status: response.status,
      latencyMs,
      text,
      contentType: response.headers.get("content-type") || "",
      error: null,
    };
  } catch (error) {
    return {
      ok: false,
      status: null,
      latencyMs: Date.now() - start,
      text: "",
      contentType: "",
      error: error instanceof Error ? error.message : String(error),
    };
  }
}

function tryParseJson(text) {
  if (!text || !text.trim()) return null;
  try {
    return JSON.parse(text);
  } catch {
    return null;
  }
}

export async function runStatusCommand(args, io = {}) {
  const stdout = io.stdout ?? process.stdout;
  const env = io.env ?? process.env;

  let homeDir = os.homedir();
  let nodeUrl = env.SMORTBOX_URL || DEFAULT_NODE_URL;
  let cloudUrl = env.SMORTBOX_CLOUD_URL || DEFAULT_LOCAL_CLOUD_URL;
  let runnerUrl = env.SMORTBOX_RUNNER_URL || DEFAULT_RUNNER_URL;
  let apiKey;
  let nodeToken = env.SMORTBOX_CLOUD_NODE_TOKEN || "";
  let jsonOut = false;

  for (let i = 0; i < args.length; i += 1) {
    const arg = args[i];
    if (arg === "-h" || arg === "--help") {
      stdout.write(statusHelpText());
      return 0;
    }
    if (arg === "--json") {
      jsonOut = true;
    } else if (matchFlag(arg, "--cloud-url")) {
      const parsed = parseFlagValue(args, i, "--cloud-url");
      cloudUrl = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--url", "--node-url")) {
      const parsed = parseFlagValue(args, i, "--url");
      nodeUrl = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--runner-url")) {
      const parsed = parseFlagValue(args, i, "--runner-url");
      runnerUrl = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--api-key")) {
      const parsed = parseFlagValue(args, i, "--api-key");
      apiKey = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--node-token")) {
      const parsed = parseFlagValue(args, i, "--node-token");
      nodeToken = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--home")) {
      const parsed = parseFlagValue(args, i, "--home");
      homeDir = parsed.value;
      i += parsed.consumed;
    } else {
      throw new Error(`unknown option for status: ${arg}`);
    }
  }

  const saved = readSavedCredentials(homeDir);
  const resolvedApiKey = apiKey ?? env.SMORTBOX_API_KEY ?? saved?.api_key ?? "";
  const resolvedRunnerKey = apiKey ?? env.SMORTBOX_RUNNER_TOKEN ?? env.SMORTBOX_API_KEY ?? saved?.api_key ?? "";

  const cleanCloudUrl = validateUrl(cloudUrl, "cloud URL");
  const cleanNodeUrl = validateUrl(nodeUrl, "node URL");
  const cleanRunnerUrl = validateUrl(runnerUrl, "runner URL");

  const authHeaders = (key) => (key ? { Authorization: `Bearer ${key}`, "X-API-Key": key } : {});

  const [cloudStatus, nodeStatus, runnerStatus] = await Promise.all([
    (async () => {
      const health = await fetchWithTimeout(`${cleanCloudUrl}/healthz`, {
        headers: { Accept: "application/json, text/plain" },
      });
      if (!health.ok) {
        return {
          url: cleanCloudUrl,
          reachable: false,
          status: "offline",
          http_status: health.status,
          latency_ms: health.latencyMs,
          error: health.error ?? `HTTP ${health.status}`,
          health: null,
          metrics: null,
        };
      }
      const metricsHeaders = { Accept: "text/plain; version=0.0.4, text/plain, */*" };
      if (nodeToken) {
        metricsHeaders["X-Node-Token"] = nodeToken;
      } else if (resolvedApiKey) {
        Object.assign(metricsHeaders, authHeaders(resolvedApiKey));
      }
      const metricsRes = await fetchWithTimeout(`${cleanCloudUrl}/metrics`, { headers: metricsHeaders });
      const metrics = metricsRes.ok
        ? {
            available: true,
            sample_count: parsePrometheusSamples(metricsRes.text).length,
          }
        : {
            available: false,
            http_status: metricsRes.status,
          };
      return {
        url: cleanCloudUrl,
        reachable: true,
        status: "reachable",
        http_status: health.status,
        latency_ms: health.latencyMs,
        error: null,
        health: tryParseJson(health.text) ?? health.text.trim(),
        metrics,
      };
    })(),
    (async () => {
      const health = await fetchWithTimeout(`${cleanNodeUrl}/healthz`, {
        headers: { Accept: "application/json, text/plain" },
      });
      if (!health.ok) {
        return {
          url: cleanNodeUrl,
          reachable: false,
          status: "offline",
          http_status: health.status,
          latency_ms: health.latencyMs,
          error: health.error ?? `HTTP ${health.status}`,
          health: null,
          info: null,
        };
      }
      const infoHeaders = { Accept: "application/json", ...authHeaders(resolvedApiKey) };
      let infoRes = await fetchWithTimeout(`${cleanNodeUrl}/v1/info`, { headers: infoHeaders });
      if (infoRes.status === 404) {
        infoRes = await fetchWithTimeout(`${cleanNodeUrl}/v1/server`, { headers: infoHeaders });
      }
      return {
        url: cleanNodeUrl,
        reachable: true,
        status: "reachable",
        http_status: health.status,
        latency_ms: health.latencyMs,
        error: null,
        health: tryParseJson(health.text) ?? health.text.trim(),
        info: infoRes.ok ? tryParseJson(infoRes.text) : null,
      };
    })(),
    (async () => {
      const health = await fetchWithTimeout(`${cleanRunnerUrl}/healthz`, {
        headers: { Accept: "application/json, text/plain" },
      });
      if (!health.ok) {
        return {
          url: cleanRunnerUrl,
          reachable: false,
          status: "offline",
          http_status: health.status,
          latency_ms: health.latencyMs,
          error: health.error ?? `HTTP ${health.status}`,
          health: null,
          harnesses: null,
          metrics: null,
        };
      }
      const runnerMetricsHeaders = {
        Accept: "text/plain; version=0.0.4, text/plain, */*",
        ...authHeaders(resolvedRunnerKey),
      };
      if (resolvedRunnerKey) {
        runnerMetricsHeaders["X-Runner-Token"] = resolvedRunnerKey;
      }
      const [harnessesRes, metricsRes] = await Promise.all([
        fetchWithTimeout(`${cleanRunnerUrl}/v1/harnesses`, {
          headers: { Accept: "application/json", ...authHeaders(resolvedRunnerKey) },
        }),
        fetchWithTimeout(`${cleanRunnerUrl}/metrics`, {
          headers: runnerMetricsHeaders,
        }),
      ]);
      const parsedHarnesses = harnessesRes.ok ? tryParseJson(harnessesRes.text) : null;
      const metrics = metricsRes.ok
        ? {
            available: true,
            sample_count: parsePrometheusSamples(metricsRes.text).length,
          }
        : {
            available: false,
            http_status: metricsRes.status,
          };
      return {
        url: cleanRunnerUrl,
        reachable: true,
        status: "reachable",
        http_status: health.status,
        latency_ms: health.latencyMs,
        error: null,
        health: tryParseJson(health.text) ?? health.text.trim(),
        harnesses: Array.isArray(parsedHarnesses) ? parsedHarnesses : null,
        metrics,
      };
    })(),
  ]);

  const services = { cloud: cloudStatus, node: nodeStatus, runner: runnerStatus };
  const all = [cloudStatus, nodeStatus, runnerStatus];
  const reachableCount = all.filter((s) => s.reachable).length;
  const summary = {
    reachable: reachableCount,
    offline: all.length - reachableCount,
    total: all.length,
  };

  if (jsonOut) {
    stdout.write(`${JSON.stringify({ services, summary }, null, 2)}\n`);
    return 0;
  }

  stdout.write("Smortbox Platform Status\n");
  for (const [name, svc] of [
    ["cloud", cloudStatus],
    ["node", nodeStatus],
    ["runner", runnerStatus],
  ]) {
    if (!svc.reachable) {
      stdout.write(`  ${name.padEnd(8)} [OFFLINE]   ${svc.url} (${svc.error})\n`);
      continue;
    }
    const extras = [`${svc.latency_ms}ms`];
    if (name === "cloud" && svc.metrics) {
      extras.push(svc.metrics.available ? `metrics=${svc.metrics.sample_count} samples` : "metrics=unavailable");
    }
    if (name === "node" && svc.info && typeof svc.info === "object") {
      if (svc.info.used && svc.info.limits) {
        extras.push(`sandboxes=${svc.info.used.sandboxes ?? 0}/${svc.info.limits.max_sandboxes ?? "?"}`);
      } else if (Array.isArray(svc.info.images)) {
        extras.push(`images=${svc.info.images.length}`);
      } else if (svc.info.version) {
        extras.push(`version=${svc.info.version}`);
      }
    }
    if (name === "runner") {
      if (Array.isArray(svc.harnesses)) {
        const avail = svc.harnesses.filter((h) => h.available).length;
        extras.push(`harnesses=${avail}/${svc.harnesses.length} available`);
      }
      if (svc.metrics) {
        extras.push(svc.metrics.available ? `metrics=${svc.metrics.sample_count} samples` : "metrics=unavailable");
      }
    }
    stdout.write(`  ${name.padEnd(8)} [REACHABLE] ${svc.url} (${extras.join(", ")})\n`);
  }
  stdout.write(`\nSummary: ${summary.reachable}/${summary.total} services reachable, ${summary.offline} offline\n`);
  return 0;
}

// ---------------------------------------------------------------------------
// 9. smortbox cloud <metrics|health|rotate-key|usage-export|drain-node>
// ---------------------------------------------------------------------------

export function cloudHelpText() {
  return `Usage: smortbox cloud <subcommand> [options]

Inspect Smortbox Cloud control plane telemetry, health, keys, usage exports, and fleet nodes.

Subcommands:
  metrics                         Fetch Prometheus exposition text from GET /metrics
  health                          Check Cloud control plane liveness via GET /healthz
  rotate-key <key-id>             Atomically revoke an active API key and mint a fresh replacement
  usage-export                    Export org metered usage as CSV or JSON
  drain-node <node-id>            Update a fleet node's operator status (draining, healthy, offline)

Options:
  --format <csv|json>             Export format for \`usage-export\` (default: csv)
  -o, --out <path>                Write \`usage-export\` output to file
  --status <state>                Target node status for \`drain-node\`: draining, healthy, online, or offline (default: draining)
  --region <region>               Optional region override for \`drain-node\`
  --gpu-available <true|false>    Optional GPU availability flag for \`drain-node\`
  --node-token <tok>              Authenticate with X-Node-Token instead of API key (\`metrics\`, \`drain-node\`)
  --cloud-url <url>               Cloud API base URL (default: SMORTBOX_CLOUD_URL or ${DEFAULT_CLOUD_URL})
  --api-key <key>                 Override SMORTBOX_API_KEY
  --home <path>                   Override home directory for saved credentials
  --json                          Output structured JSON response
  -h, --help                      Show this help
`;
}

export async function runCloudCommand(args, io = {}) {
  const stdout = io.stdout ?? process.stdout;
  const env = io.env ?? process.env;

  if (args.length === 0 || args[0] === "-h" || args[0] === "--help" || args[0] === "help") {
    stdout.write(cloudHelpText());
    return 0;
  }

  const subcommand = args[0];
  const rest = args.slice(1);
  if (rest.includes("-h") || rest.includes("--help")) {
    stdout.write(cloudHelpText());
    return 0;
  }

  let cloudUrl;
  let apiKey;
  let nodeToken;
  let homeDir = os.homedir();
  let jsonOut = false;
  let format;
  let outPath;
  let nodeStatus;
  let region;
  let gpuAvailable;
  const positional = [];

  for (let i = 0; i < rest.length; i += 1) {
    const arg = rest[i];
    if (arg === "--json") {
      jsonOut = true;
    } else if (matchFlag(arg, "--cloud-url", "--url")) {
      const parsed = parseFlagValue(rest, i, "--cloud-url");
      cloudUrl = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--api-key")) {
      const parsed = parseFlagValue(rest, i, "--api-key");
      apiKey = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--node-token")) {
      const parsed = parseFlagValue(rest, i, "--node-token");
      nodeToken = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--format")) {
      const parsed = parseFlagValue(rest, i, "--format");
      const normalized = parsed.value.trim().toLowerCase();
      if (!VALID_USAGE_EXPORT_FORMATS.has(normalized)) {
        throw new Error(`invalid --format "${parsed.value}" (expected csv or json)`);
      }
      format = normalized;
      i += parsed.consumed;
    } else if (matchFlag(arg, "-o", "--out", "--output")) {
      const parsed = parseFlagValue(rest, i, "-o/--out");
      outPath = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--status")) {
      const parsed = parseFlagValue(rest, i, "--status");
      const normalized = parsed.value.trim().toLowerCase();
      if (!VALID_NODE_STATUSES.has(normalized)) {
        throw new Error(`invalid --status "${parsed.value}" (expected draining, healthy, online, or offline)`);
      }
      nodeStatus = normalized;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--region")) {
      const parsed = parseFlagValue(rest, i, "--region");
      region = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--gpu-available")) {
      const parsed = parseFlagValue(rest, i, "--gpu-available");
      gpuAvailable = parseBoolFlag(parsed.value, "--gpu-available");
      i += parsed.consumed;
    } else if (matchFlag(arg, "--home")) {
      const parsed = parseFlagValue(rest, i, "--home");
      homeDir = parsed.value;
      i += parsed.consumed;
    } else if (arg.startsWith("-")) {
      throw new Error(`unknown option for cloud ${subcommand}: ${arg}`);
    } else {
      positional.push(arg);
    }
  }

  const { baseUrl, apiKey: key } = resolveCloudAuth({ apiKey, cloudUrl, homeDir, env });

  if (subcommand === "health") {
    const data = await apiJson({
      baseUrl,
      method: "GET",
      apiPath: "/healthz",
      apiKey: "",
      requireAuth: false,
    });
    if (jsonOut) {
      stdout.write(`${JSON.stringify(data, null, 2)}\n`);
      return 0;
    }
    stdout.write(`Cloud: ${data.status ?? "ok"} (${data.service ?? "smortbox-cloud"}${data.version ? ` v${data.version}` : ""})\n`);
    return 0;
  }

  if (subcommand === "metrics") {
    const effectiveNodeToken = nodeToken ?? (!key ? env.SMORTBOX_CLOUD_NODE_TOKEN : undefined);
    const { buffer } = await apiRaw({
      baseUrl,
      method: "GET",
      apiPath: "/metrics",
      apiKey: effectiveNodeToken ? "" : key,
      requireAuth: !effectiveNodeToken,
      headers: effectiveNodeToken ? { "X-Node-Token": effectiveNodeToken } : {},
      accept: "text/plain; version=0.0.4, text/plain, */*",
    });
    const text = buffer.toString("utf8");
    if (jsonOut) {
      stdout.write(`${JSON.stringify({ raw: text, samples: parsePrometheusSamples(text) }, null, 2)}\n`);
      return 0;
    }
    stdout.write(text.endsWith("\n") ? text : `${text}\n`);
    return 0;
  }

  if (subcommand === "rotate-key") {
    const keyId = positional[0];
    if (!keyId) {
      throw new Error("usage: smortbox cloud rotate-key <key-id>");
    }
    const data = await apiJson({
      baseUrl,
      method: "POST",
      apiPath: `/v1/keys/${encodeURIComponent(keyId)}/rotate`,
      apiKey: key,
      requireAuth: true,
    });
    if (jsonOut) {
      stdout.write(`${JSON.stringify(data, null, 2)}\n`);
      return 0;
    }
    stdout.write(`Rotated Key: ${data.rotated_from ?? keyId} -> ${data.key?.id ?? ""}\n`);
    if (data.key?.name) stdout.write(`Name:        ${data.key.name}\n`);
    if (Array.isArray(data.key?.scopes)) stdout.write(`Scopes:      ${data.key.scopes.join(",")}\n`);
    stdout.write(`API Key:     ${data.api_key ?? data.plaintext ?? ""}\n`);
    return 0;
  }

  if (subcommand === "usage-export") {
    const effectiveFormat = format ?? (jsonOut ? "json" : "csv");
    const params = new URLSearchParams({ format: effectiveFormat });
    const accept = effectiveFormat === "json" ? "application/json" : "text/csv, text/plain, */*";
    const { buffer } = await apiRaw({
      baseUrl,
      method: "GET",
      apiPath: `/v1/usage/export?${params.toString()}`,
      apiKey: key,
      requireAuth: true,
      accept,
    });
    const rawText = buffer.toString("utf8");
    let rendered = rawText;
    if (effectiveFormat === "json") {
      try {
        rendered = `${JSON.stringify(JSON.parse(rawText), null, 2)}\n`;
      } catch {
        rendered = rawText.endsWith("\n") ? rawText : `${rawText}\n`;
      }
    } else if (rendered && !rendered.endsWith("\n")) {
      rendered = `${rendered}\n`;
    }
    if (outPath) {
      fs.mkdirSync(path.dirname(path.resolve(outPath)), { recursive: true });
      fs.writeFileSync(outPath, rendered, "utf8");
      stdout.write(`Wrote ${Buffer.byteLength(rendered)} bytes to ${outPath}\n`);
    } else {
      stdout.write(rendered);
    }
    return 0;
  }

  if (subcommand === "drain-node") {
    const nodeId = positional[0];
    if (!nodeId) {
      throw new Error(
        "usage: smortbox cloud drain-node <node-id> [--status draining|healthy|offline] [--node-token <tok>]",
      );
    }
    const targetStatus = nodeStatus ?? "draining";
    const effectiveNodeToken = nodeToken ?? (!key ? env.SMORTBOX_CLOUD_NODE_TOKEN : undefined);
    const data = await apiJson({
      baseUrl,
      method: "PATCH",
      apiPath: `/v1/nodes/${encodeURIComponent(nodeId)}`,
      apiKey: effectiveNodeToken ? "" : key,
      requireAuth: !effectiveNodeToken,
      headers: effectiveNodeToken ? { "X-Node-Token": effectiveNodeToken } : {},
      body: {
        status: targetStatus,
        region,
        gpu_available: gpuAvailable,
      },
    });
    if (jsonOut) {
      stdout.write(`${JSON.stringify(data, null, 2)}\n`);
      return 0;
    }
    const effective = data.effective_status ? ` (effective=${data.effective_status})` : "";
    const regionPart = data.region ? ` region=${data.region}` : "";
    stdout.write(`Node ${data.id ?? nodeId}: status=${data.status ?? targetStatus}${effective}${regionPart}\n`);
    return 0;
  }

  throw new Error(
    `unknown cloud subcommand: ${subcommand} (expected metrics, health, rotate-key, usage-export, or drain-node)`,
  );
}

// ---------------------------------------------------------------------------
// 9b. smortbox template <list|create|delete>
// ---------------------------------------------------------------------------

export function templateHelpText() {
  return `Usage: smortbox template <subcommand> [options]

Manage per-organization reusable sandbox templates on smortbox-cloud.

Subcommands:
  list                  List reusable sandbox templates in your organization
  create                Create a reusable sandbox template
  get <template-id>     Inspect a single sandbox template by ID
  delete <template-id>  Delete a reusable sandbox template

Options:
  --name <name>         Template name (required for \`create\`)
  --description <text>  Optional template description
  --image <image>       Default sandbox image (e.g. default, agent-browser, ci)
  --cpus <n>            Default vCPU count
  --memory-mb <mb>      Default memory in MiB
  --disk-mb <mb>        Default disk size in MiB
  --timeout-minutes <n> Default sandbox timeout in minutes
  --blood-browser       Enable isolated Blood Browser daemon by default
  --no-blood-browser    Disable Blood Browser daemon by default
  --internet <bool>     Enable/disable outbound internet (true|false)
  --allow-hosts <a,b>   Comma-separated allowed outbound hosts
  --cloud-url <url>     Cloud API base URL (default: SMORTBOX_CLOUD_URL or ${DEFAULT_CLOUD_URL})
  --api-key <key>       Override SMORTBOX_API_KEY
  --home <path>         Override home directory for saved credentials
  --json                Output raw JSON response
  -h, --help            Show this help
`;
}

export async function runTemplateCommand(args, io = {}) {
  const stdout = io.stdout ?? process.stdout;
  const env = io.env ?? process.env;

  if (args.length === 0 || args[0] === "-h" || args[0] === "--help" || args[0] === "help") {
    stdout.write(templateHelpText());
    return 0;
  }

  const subcommand = args[0];
  const rest = args.slice(1);
  if (rest.includes("-h") || rest.includes("--help")) {
    stdout.write(templateHelpText());
    return 0;
  }

  let name;
  let description;
  let image;
  let cpus;
  let memoryMb;
  let diskMb;
  let timeoutMinutes;
  let bloodBrowser;
  let internet;
  let allowHosts;
  let cloudUrl;
  let apiKey;
  let homeDir = os.homedir();
  let jsonOut = false;
  const positional = [];

  for (let i = 0; i < rest.length; i += 1) {
    const arg = rest[i];
    if (arg === "--json") {
      jsonOut = true;
    } else if (arg === "--blood-browser") {
      bloodBrowser = true;
    } else if (arg.startsWith("--blood-browser=")) {
      bloodBrowser = parseBoolFlag(arg.slice("--blood-browser=".length), "--blood-browser");
    } else if (arg === "--no-blood-browser") {
      bloodBrowser = false;
    } else if (matchFlag(arg, "--name")) {
      const parsed = parseFlagValue(rest, i, "--name");
      name = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--description")) {
      const parsed = parseFlagValue(rest, i, "--description");
      description = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--image")) {
      const parsed = parseFlagValue(rest, i, "--image");
      image = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--cpus")) {
      const parsed = parseFlagValue(rest, i, "--cpus");
      cpus = parsePositiveInt(parsed.value, "--cpus");
      i += parsed.consumed;
    } else if (matchFlag(arg, "--memory-mb", "--memory")) {
      const parsed = parseFlagValue(rest, i, "--memory-mb");
      memoryMb = parsePositiveInt(parsed.value, "--memory-mb");
      i += parsed.consumed;
    } else if (matchFlag(arg, "--disk-mb")) {
      const parsed = parseFlagValue(rest, i, "--disk-mb");
      diskMb = parsePositiveInt(parsed.value, "--disk-mb");
      i += parsed.consumed;
    } else if (matchFlag(arg, "--timeout-minutes", "--timeout")) {
      const parsed = parseFlagValue(rest, i, "--timeout-minutes");
      timeoutMinutes = parsePositiveInt(parsed.value, "--timeout-minutes");
      i += parsed.consumed;
    } else if (matchFlag(arg, "--internet")) {
      const parsed = parseFlagValue(rest, i, "--internet");
      internet = parseBoolFlag(parsed.value, "--internet");
      i += parsed.consumed;
    } else if (matchFlag(arg, "--allow-hosts")) {
      const parsed = parseFlagValue(rest, i, "--allow-hosts");
      const items = parseCsvList(parsed.value);
      allowHosts = allowHosts ? [...allowHosts, ...items] : items;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--cloud-url", "--url")) {
      const parsed = parseFlagValue(rest, i, "--cloud-url");
      cloudUrl = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--api-key")) {
      const parsed = parseFlagValue(rest, i, "--api-key");
      apiKey = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--home")) {
      const parsed = parseFlagValue(rest, i, "--home");
      homeDir = parsed.value;
      i += parsed.consumed;
    } else if (arg.startsWith("-")) {
      throw new Error(`unknown option for template ${subcommand}: ${arg}`);
    } else {
      positional.push(arg);
    }
  }

  const { baseUrl, apiKey: key } = resolveCloudAuth({ apiKey, cloudUrl, homeDir, env });

  if (subcommand === "list" || subcommand === "ls") {
    const data = await apiJson({
      baseUrl,
      method: "GET",
      apiPath: "/v1/templates",
      apiKey: key,
      requireAuth: true,
    });
    const list = Array.isArray(data) ? data : (data.templates ?? []);
    if (jsonOut) {
      stdout.write(`${JSON.stringify(list, null, 2)}\n`);
      return 0;
    }
    stdout.write(`Templates: ${list.length}\n`);
    for (const tpl of list) {
      const img = tpl.image ? ` image=${tpl.image}` : "";
      const browser = tpl.blood_browser ? " [blood-browser]" : "";
      stdout.write(`  ${tpl.id}  ${tpl.name}${img}  ${tpl.cpus ?? 1}vCPU/${tpl.memory_mb ?? 512}MB${browser}\n`);
    }
    return 0;
  }

  if (subcommand === "get") {
    const templateId = positional[0];
    if (!templateId) {
      throw new Error("usage: smortbox template get <template-id>");
    }
    const data = await apiJson({
      baseUrl,
      method: "GET",
      apiPath: `/v1/templates/${encodeURIComponent(templateId)}`,
      apiKey: key,
      requireAuth: true,
    });
    if (jsonOut) {
      stdout.write(`${JSON.stringify(data, null, 2)}\n`);
      return 0;
    }
    stdout.write(`Template:      ${data.id}\n`);
    stdout.write(`Name:          ${data.name}\n`);
    if (data.image) stdout.write(`Image:         ${data.image}\n`);
    stdout.write(`Resources:     ${data.cpus ?? 1} vCPU, ${data.memory_mb ?? 512} MB RAM, ${data.disk_mb ?? 4096} MB disk\n`);
    stdout.write(`Blood Browser: ${data.blood_browser ? "enabled" : "disabled"}\n`);
    return 0;
  }

  if (subcommand === "create") {
    const templateName = name || positional[0];
    if (!templateName) {
      throw new Error("template create requires --name <name>");
    }
    const data = await apiJson({
      baseUrl,
      method: "POST",
      apiPath: "/v1/templates",
      apiKey: key,
      requireAuth: true,
      body: {
        name: templateName,
        description,
        image,
        cpus,
        memory_mb: memoryMb,
        disk_mb: diskMb,
        timeout_minutes: timeoutMinutes,
        blood_browser: bloodBrowser,
        internet,
        allow_hosts: allowHosts,
      },
    });
    if (jsonOut) {
      stdout.write(`${JSON.stringify(data, null, 2)}\n`);
      return 0;
    }
    stdout.write(`Created template ${data.id} (${data.name})\n`);
    if (data.image) stdout.write(`  Image:         ${data.image}\n`);
    stdout.write(`  Resources:     ${data.cpus ?? cpus ?? 1} vCPU, ${data.memory_mb ?? memoryMb ?? 512} MB RAM\n`);
    if (data.blood_browser) stdout.write(`  Blood Browser: enabled\n`);
    return 0;
  }

  if (subcommand === "delete" || subcommand === "rm" || subcommand === "del") {
    const templateId = positional[0];
    if (!templateId) {
      throw new Error("usage: smortbox template delete <template-id>");
    }
    const data = await apiJson({
      baseUrl,
      method: "DELETE",
      apiPath: `/v1/templates/${encodeURIComponent(templateId)}`,
      apiKey: key,
      requireAuth: true,
    });
    if (jsonOut) {
      stdout.write(`${JSON.stringify(data, null, 2)}\n`);
      return 0;
    }
    stdout.write(`Deleted template ${data.id ?? templateId}\n`);
    return 0;
  }

  throw new Error(`unknown template subcommand: ${subcommand} (expected list, create, get, or delete)`);
}

// ---------------------------------------------------------------------------
// 10. smortbox runner <exec|approvals|credentials|browse|update|search|export|runs|threads|checkpoint|checkpoints|restore|fork|files|file|metrics>
// ---------------------------------------------------------------------------

export function runnerHelpText() {
  return `Usage: smortbox runner <subcommand> [options]

Drive smortbox-runner threads, checkpoints, forks, workspace files, metrics, Command Guard
approvals, BYOS credentials, thread-scoped Blood Browser operations, search, export, and automation runs.

Subcommands:
  exec <thread-id> <command>       Execute a Command-Guard-checked shell command in a thread
  approvals list [thread-id]       List Command Guard approvals (for one thread or all threads)
  approvals approve <id>           Approve a pending Command Guard approval
  approvals deny <id>              Deny a pending Command Guard approval
  credentials list                 List stored BYOS provider credential metadata
  credentials set <provider> <secret> [--label <text>]
                                   Store encrypted BYOS credentials for a provider
  credentials delete <provider>    Delete stored BYOS credentials for a provider
  browse <thread-id> <op>          Run a Blood Browser op scoped to a thread
  update <thread-id>               Update thread title, model, effort, access, or archived state
  search <query>                   Full-text search across threads and event journals
  export <thread-id>               Export a thread transcript as Markdown or JSON
  runs <automation-id>             List execution history runs for a scheduled automation
  threads                          List runner threads (with --include-side-chats / --include-archived)
  checkpoint <thread-id>           Capture a workspace bundle or Cloud VM snapshot checkpoint
  checkpoints <thread-id>          List saved checkpoints for a thread
  restore <thread-id> <cp-id>      Restore a thread workspace or Cloud VM from a checkpoint
  fork <thread-id>                 Fork a thread into a new independent branch or Cloud VM
  files <thread-id>                List files in a thread workspace or Cloud sandbox
  file <thread-id> <path>          Read a file from a thread workspace or Cloud sandbox
  metrics                          Fetch Prometheus exposition text from Runner GET /metrics

Common options:
  --runner-url <url>               Runner base URL (default: SMORTBOX_RUNNER_URL or ${DEFAULT_RUNNER_URL})
  --api-key <key>                  Override SMORTBOX_RUNNER_TOKEN / SMORTBOX_API_KEY
  --home <path>                    Override home directory for saved credentials
  --json                           Output raw JSON response
  -h, --help                       Show this help

Subcommand options:
  exec:         [--workdir <dir>] [--smortbox-url <url>] [--smortbox-api-key <key>]
  approvals:    [--thread <thread-id>]
  credentials:  [--label <text>]
  browse:       [--url <url>] [--html <html>] [--selector <css>] [--text <text>]
                [--expression <js>] [--script <js>] [--spec <json>] [--full-page] [-o <path>]
  update:       [--title <text>] [--model <m>] [--effort low|medium|high|max]
                [--computer-access off|read|ask|full] [--archived true|false]
  search:       [--include-archived] [--limit <n>]
  export:       [--format markdown|json] [-o <path>]
  runs:         [--limit <n>]
  threads:      [--include-side-chats] [--include-archived]
  checkpoint:   [--label <text>] [--smortbox-url <url>] [--smortbox-api-key <key>]
  checkpoints:  [--limit <n>]
  restore:      [--smortbox-url <url>] [--smortbox-api-key <key>]
  fork:         [--title <text>] [--harness <name>] [--model <m>] [--effort low|medium|high|max]
                [--up-to-event-id <n>]
  files:        [--path <dir>]
  file:         [-o <path>]
  metrics:      [--token <runner-token>]
`;
}

async function listApprovalsForThread(baseUrl, apiKey, threadId) {
  const data = await apiJson({
    baseUrl,
    method: "GET",
    apiPath: `/v1/threads/${encodeURIComponent(threadId)}/approvals`,
    apiKey,
  });
  return Array.isArray(data) ? data : (data.approvals ?? []);
}

async function findThreadForApproval(baseUrl, apiKey, approvalId) {
  const threadsRes = await apiJson({
    baseUrl,
    method: "GET",
    apiPath: "/v1/threads?include_side_chats=true&include_archived=true",
    apiKey,
  });
  const threads = Array.isArray(threadsRes) ? threadsRes : (threadsRes.threads ?? []);
  for (const thread of threads) {
    if (!thread?.id) continue;
    const approvals = await listApprovalsForThread(baseUrl, apiKey, thread.id);
    if (approvals.some((item) => item?.id === approvalId)) {
      return thread.id;
    }
  }
  return null;
}

export async function runRunnerCommand(args, io = {}) {
  const stdout = io.stdout ?? process.stdout;
  const stderr = io.stderr ?? process.stderr;
  const env = io.env ?? process.env;

  if (args.length === 0 || args[0] === "-h" || args[0] === "--help" || args[0] === "help") {
    stdout.write(runnerHelpText());
    return 0;
  }

  const subcommand = args[0];
  const rest = args.slice(1);
  if (rest.includes("-h") || rest.includes("--help")) {
    stdout.write(runnerHelpText());
    return 0;
  }

  let runnerUrl;
  let apiKey;
  let homeDir = os.homedir();
  let jsonOut = false;
  let workdir;
  let smortboxUrl;
  let smortboxApiKey;
  let threadFlag;
  let label;
  let targetUrl;
  let html;
  let selector;
  let textVal;
  let expression;
  let script;
  let specRaw;
  let fullPage = false;
  let outPath;
  let title;
  let model;
  let effort;
  let computerAccess;
  let archived;
  let includeArchived = false;
  let includeSideChats = false;
  let limit;
  let format;
  let harness;
  let upToEventId;
  let filePath;
  let runnerToken;
  const positional = [];
  let passthrough = false;

  for (let i = 0; i < rest.length; i += 1) {
    const arg = rest[i];
    if (passthrough) {
      positional.push(arg);
      continue;
    }
    if (arg === "--") {
      passthrough = true;
      continue;
    }
    if (arg === "--json") {
      jsonOut = true;
    } else if (arg === "--full-page") {
      fullPage = true;
    } else if (arg === "--include-archived") {
      includeArchived = true;
    } else if (arg === "--include-side-chats") {
      includeSideChats = true;
    } else if (matchFlag(arg, "--runner-url")) {
      const parsed = parseFlagValue(rest, i, "--runner-url");
      runnerUrl = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--api-key")) {
      const parsed = parseFlagValue(rest, i, "--api-key");
      apiKey = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--home")) {
      const parsed = parseFlagValue(rest, i, "--home");
      homeDir = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--workdir", "--cwd")) {
      const parsed = parseFlagValue(rest, i, "--workdir");
      workdir = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--smortbox-url")) {
      const parsed = parseFlagValue(rest, i, "--smortbox-url");
      smortboxUrl = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--smortbox-api-key")) {
      const parsed = parseFlagValue(rest, i, "--smortbox-api-key");
      smortboxApiKey = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--thread", "--thread-id")) {
      const parsed = parseFlagValue(rest, i, "--thread");
      threadFlag = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--label")) {
      const parsed = parseFlagValue(rest, i, "--label");
      label = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--url")) {
      const parsed = parseFlagValue(rest, i, "--url");
      if (subcommand === "browse") {
        targetUrl = parsed.value;
      } else {
        runnerUrl = parsed.value;
      }
      i += parsed.consumed;
    } else if (matchFlag(arg, "--html")) {
      const parsed = parseFlagValue(rest, i, "--html");
      html = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--selector")) {
      const parsed = parseFlagValue(rest, i, "--selector");
      selector = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--text")) {
      const parsed = parseFlagValue(rest, i, "--text");
      textVal = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--expression")) {
      const parsed = parseFlagValue(rest, i, "--expression");
      expression = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--script")) {
      const parsed = parseFlagValue(rest, i, "--script");
      script = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--spec")) {
      const parsed = parseFlagValue(rest, i, "--spec");
      specRaw = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "-o", "--out", "--output")) {
      const parsed = parseFlagValue(rest, i, "-o/--out");
      outPath = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--title")) {
      const parsed = parseFlagValue(rest, i, "--title");
      title = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--model")) {
      const parsed = parseFlagValue(rest, i, "--model");
      model = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--effort")) {
      const parsed = parseFlagValue(rest, i, "--effort");
      if (!VALID_EFFORT_LEVELS.has(parsed.value)) {
        throw new Error(`invalid --effort "${parsed.value}" (expected low, medium, high, or max)`);
      }
      effort = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--computer-access")) {
      const parsed = parseFlagValue(rest, i, "--computer-access");
      if (!VALID_COMPUTER_ACCESS.has(parsed.value)) {
        throw new Error(`invalid --computer-access "${parsed.value}" (expected off, read, ask, or full)`);
      }
      computerAccess = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--archived")) {
      const parsed = parseFlagValue(rest, i, "--archived");
      archived = parseBoolFlag(parsed.value, "--archived");
      i += parsed.consumed;
    } else if (matchFlag(arg, "--limit")) {
      const parsed = parseFlagValue(rest, i, "--limit");
      limit = parsePositiveInt(parsed.value, "--limit");
      i += parsed.consumed;
    } else if (matchFlag(arg, "--format")) {
      const parsed = parseFlagValue(rest, i, "--format");
      if (!VALID_EXPORT_FORMATS.has(parsed.value.toLowerCase())) {
        throw new Error(`invalid --format "${parsed.value}" (expected markdown or json)`);
      }
      format = parsed.value.toLowerCase() === "md" ? "markdown" : parsed.value.toLowerCase();
      i += parsed.consumed;
    } else if (matchFlag(arg, "--harness")) {
      const parsed = parseFlagValue(rest, i, "--harness");
      harness = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--up-to-event-id")) {
      const parsed = parseFlagValue(rest, i, "--up-to-event-id");
      upToEventId = parsePositiveInt(parsed.value, "--up-to-event-id");
      i += parsed.consumed;
    } else if (matchFlag(arg, "--path")) {
      const parsed = parseFlagValue(rest, i, "--path");
      filePath = parsed.value;
      i += parsed.consumed;
    } else if (matchFlag(arg, "--token", "--runner-token")) {
      const parsed = parseFlagValue(rest, i, "--token");
      runnerToken = parsed.value;
      i += parsed.consumed;
    } else if (arg.startsWith("-")) {
      throw new Error(`unknown option for runner ${subcommand}: ${arg}`);
    } else {
      positional.push(arg);
    }
  }

  const { baseUrl, apiKey: key } = resolveRunnerAuth({ apiKey, runnerUrl, homeDir, env });

  if (subcommand === "exec") {
    const threadId = positional[0];
    const command = positional.slice(1).join(" ").trim();
    if (!threadId || !command) {
      throw new Error("usage: smortbox runner exec <thread-id> <command> [--workdir <dir>]");
    }
    const data = await apiJson({
      baseUrl,
      method: "POST",
      apiPath: `/v1/threads/${encodeURIComponent(threadId)}/exec`,
      apiKey: key,
      body: {
        command,
        workdir,
        smortbox_url: smortboxUrl,
        smortbox_api_key: smortboxApiKey,
      },
    });
    if (jsonOut) {
      stdout.write(`${JSON.stringify(data, null, 2)}\n`);
      return 0;
    }
    if (data.guard_blocked) {
      stdout.write(`Blocked by Command Guard: ${data.guard_decision?.reason ?? data.stderr ?? "denied"}\n`);
      return 0;
    }
    if (data.approval_required) {
      const aprId = data.approval_id ?? data.pending_approval_id ?? "pending";
      stdout.write(`Approval required (${aprId}): ${data.guard_decision?.reason ?? data.stderr ?? ""}\n`);
      return 0;
    }
    if (data.stdout) stdout.write(data.stdout.endsWith("\n") ? data.stdout : `${data.stdout}\n`);
    if (data.stderr) stderr.write(data.stderr.endsWith("\n") ? data.stderr : `${data.stderr}\n`);
    if (!data.stdout && !data.stderr) {
      stdout.write(`Exit code: ${data.exit_code ?? 0}\n`);
    }
    return 0;
  }

  if (subcommand === "approvals") {
    const action = positional[0] || "list";
    if (action === "list" || action === "ls") {
      const targetThreadId = threadFlag || positional[1];
      let approvals = [];
      if (targetThreadId) {
        approvals = await listApprovalsForThread(baseUrl, key, targetThreadId);
      } else {
        const threadsRes = await apiJson({
          baseUrl,
          method: "GET",
          apiPath: "/v1/threads?include_side_chats=true",
          apiKey: key,
        });
        const threads = Array.isArray(threadsRes) ? threadsRes : (threadsRes.threads ?? []);
        for (const t of threads) {
          if (!t?.id) continue;
          const items = await listApprovalsForThread(baseUrl, key, t.id);
          approvals.push(...items);
        }
      }
      if (jsonOut) {
        stdout.write(`${JSON.stringify(approvals, null, 2)}\n`);
        return 0;
      }
      stdout.write(`Approvals: ${approvals.length}\n`);
      for (const item of approvals) {
        stdout.write(`  ${item.id}  [${item.status}]  thread=${item.thread_id ?? "-"}  ${item.command ?? ""}\n`);
      }
      return 0;
    }
    if (action === "approve" || action === "deny") {
      let targetThreadId = threadFlag;
      let approvalId;
      if (positional.length >= 3 && !targetThreadId) {
        targetThreadId = positional[1];
        approvalId = positional[2];
      } else {
        approvalId = positional[1];
      }
      if (!approvalId) {
        throw new Error(`usage: smortbox runner approvals ${action} <approval-id> [--thread <thread-id>]`);
      }
      if (!targetThreadId) {
        targetThreadId = await findThreadForApproval(baseUrl, key, approvalId);
      }
      if (!targetThreadId) {
        throw new Error(`approval "${approvalId}" not found across threads (pass --thread <thread-id>)`);
      }
      const data = await apiJson({
        baseUrl,
        method: "POST",
        apiPath: `/v1/threads/${encodeURIComponent(targetThreadId)}/approvals/${encodeURIComponent(approvalId)}`,
        apiKey: key,
        body: {
          decision: action,
          smortbox_url: smortboxUrl,
          smortbox_api_key: smortboxApiKey,
        },
      });
      if (jsonOut) {
        stdout.write(`${JSON.stringify(data, null, 2)}\n`);
        return 0;
      }
      const status = data.approval?.status ?? data.status ?? (action === "approve" ? "approved" : "denied");
      stdout.write(`Approval ${approvalId} (${targetThreadId}): ${status}\n`);
      if (data.stdout) {
        stdout.write(data.stdout.endsWith("\n") ? data.stdout : `${data.stdout}\n`);
      }
      return 0;
    }
    throw new Error(`unknown runner approvals action: ${action} (expected list, approve, or deny)`);
  }

  if (subcommand === "credentials") {
    const action = positional[0] || "list";
    if (action === "list" || action === "ls") {
      const data = await apiJson({
        baseUrl,
        method: "GET",
        apiPath: "/v1/credentials",
        apiKey: key,
      });
      const items = Array.isArray(data) ? data : (data.credentials ?? []);
      if (jsonOut) {
        stdout.write(`${JSON.stringify(items, null, 2)}\n`);
        return 0;
      }
      stdout.write(`BYOS Credentials: ${items.length}\n`);
      for (const item of items) {
        const lbl = item.label ? ` (${item.label})` : "";
        const updated = item.updated_at ? ` updated=${item.updated_at}` : "";
        stdout.write(`  ${item.provider}${lbl}${updated}\n`);
      }
      return 0;
    }
    if (action === "set" || action === "upsert") {
      const provider = positional[1];
      const secretRaw = positional[2];
      if (!provider || !secretRaw) {
        throw new Error("usage: smortbox runner credentials set <provider> <secret> [--label <text>]");
      }
      let credentialsObj = { api_key: secretRaw };
      if (secretRaw.trim().startsWith("{")) {
        try {
          const parsed = JSON.parse(secretRaw);
          if (parsed && typeof parsed === "object" && !Array.isArray(parsed)) {
            credentialsObj = parsed;
          }
        } catch {
          // Treat as raw API key/token string.
        }
      }
      const data = await apiJson({
        baseUrl,
        method: "POST",
        apiPath: "/v1/credentials",
        apiKey: key,
        body: {
          provider,
          credentials: credentialsObj,
          label,
        },
      });
      if (jsonOut) {
        stdout.write(`${JSON.stringify(data, null, 2)}\n`);
        return 0;
      }
      stdout.write(`Stored credentials for ${data.provider ?? provider}${data.label ? ` (${data.label})` : ""}\n`);
      return 0;
    }
    if (action === "delete" || action === "rm" || action === "del") {
      const provider = positional[1];
      if (!provider) {
        throw new Error("usage: smortbox runner credentials delete <provider>");
      }
      const data = await apiJson({
        baseUrl,
        method: "DELETE",
        apiPath: `/v1/credentials/${encodeURIComponent(provider)}`,
        apiKey: key,
      });
      if (jsonOut) {
        stdout.write(`${JSON.stringify(data, null, 2)}\n`);
        return 0;
      }
      stdout.write(`Deleted credentials for ${data.provider ?? provider}\n`);
      return 0;
    }
    throw new Error(`unknown runner credentials action: ${action} (expected list, set, or delete)`);
  }

  if (subcommand === "browse") {
    const threadId = positional[0];
    const op = positional[1];
    if (!threadId || !op) {
      throw new Error(
        "usage: smortbox runner browse <thread-id> <op> [--url <url>] [--selector <css>] [--text <text>] [--expression <js>] [--full-page]",
      );
    }
    let spec;
    if (specRaw !== undefined) {
      try {
        spec = JSON.parse(specRaw);
      } catch (error) {
        throw new Error(`invalid JSON for --spec: ${error.message}`);
      }
    }
    const data = await apiJson({
      baseUrl,
      method: "POST",
      apiPath: `/v1/threads/${encodeURIComponent(threadId)}/browse`,
      apiKey: key,
      body: {
        op,
        url: targetUrl,
        html,
        selector,
        text: textVal,
        script: script ?? expression,
        expression,
        spec,
        full_page: fullPage || undefined,
        smortbox_url: smortboxUrl,
        smortbox_api_key: smortboxApiKey,
      },
    });
    if (jsonOut) {
      const rendered = `${JSON.stringify(data, null, 2)}\n`;
      if (outPath) {
        fs.mkdirSync(path.dirname(path.resolve(outPath)), { recursive: true });
        fs.writeFileSync(outPath, rendered, "utf8");
        stdout.write(`Wrote ${Buffer.byteLength(rendered)} bytes to ${outPath}\n`);
      } else {
        stdout.write(rendered);
      }
      return 0;
    }
    if (data.base64) {
      const bytes = Buffer.from(data.base64, "base64");
      if (outPath) {
        fs.mkdirSync(path.dirname(path.resolve(outPath)), { recursive: true });
        fs.writeFileSync(outPath, bytes);
        stdout.write(`Wrote ${bytes.byteLength} bytes (${data.content_type ?? "binary"}) to ${outPath}\n`);
      } else {
        stdout.write(`Captured ${data.bytes_len ?? bytes.byteLength} bytes (${data.content_type ?? "binary"})\n`);
      }
      return 0;
    }
    let rendered;
    if (typeof data.content === "string") {
      rendered = data.content.endsWith("\n") ? data.content : `${data.content}\n`;
    } else {
      rendered = `${JSON.stringify(data.content ?? data, null, 2)}\n`;
    }
    if (outPath) {
      fs.mkdirSync(path.dirname(path.resolve(outPath)), { recursive: true });
      fs.writeFileSync(outPath, rendered, "utf8");
      stdout.write(`Wrote ${Buffer.byteLength(rendered)} bytes to ${outPath}\n`);
    } else {
      stdout.write(rendered);
    }
    return 0;
  }

  if (subcommand === "update") {
    const threadId = positional[0];
    if (!threadId) {
      throw new Error(
        "usage: smortbox runner update <thread-id> [--title ...] [--model ...] [--effort ...] [--computer-access ...] [--archived true|false]",
      );
    }
    const patch = {
      title,
      model,
      effort,
      computer_access: computerAccess,
      archived,
    };
    if (Object.values(patch).every((v) => v === undefined)) {
      throw new Error("runner update requires at least one of --title, --model, --effort, --computer-access, or --archived");
    }
    const data = await apiJson({
      baseUrl,
      method: "PATCH",
      apiPath: `/v1/threads/${encodeURIComponent(threadId)}`,
      apiKey: key,
      body: patch,
    });
    if (jsonOut) {
      stdout.write(`${JSON.stringify(data, null, 2)}\n`);
      return 0;
    }
    stdout.write(`Updated thread ${data.id ?? threadId}\n`);
    if (data.title !== undefined) stdout.write(`  Title:    ${data.title}\n`);
    if (data.model !== undefined) stdout.write(`  Model:    ${data.model}\n`);
    if (data.effort !== undefined) stdout.write(`  Effort:   ${data.effort}\n`);
    if (data.computer_access !== undefined) stdout.write(`  Access:   ${data.computer_access}\n`);
    if (data.archived !== undefined) stdout.write(`  Archived: ${data.archived}\n`);
    return 0;
  }

  if (subcommand === "search") {
    const query = positional.join(" ").trim();
    if (!query) {
      throw new Error("usage: smortbox runner search <query> [--include-archived] [--limit N]");
    }
    const params = new URLSearchParams({
      q: query,
      include_archived: includeArchived ? "true" : "false",
      limit: String(limit ?? 25),
    });
    const data = await apiJson({
      baseUrl,
      method: "GET",
      apiPath: `/v1/threads/search?${params.toString()}`,
      apiKey: key,
    });
    if (jsonOut) {
      stdout.write(`${JSON.stringify(data, null, 2)}\n`);
      return 0;
    }
    const hits = Array.isArray(data) ? data : (data.hits ?? data.results ?? []);
    stdout.write(`Search "${query}": ${hits.length} match${hits.length === 1 ? "" : "es"}\n`);
    for (const hit of hits) {
      const t = hit.thread ?? hit;
      const fields = Array.isArray(hit.matched_fields) ? ` fields=${hit.matched_fields.join(",")}` : "";
      const events = typeof hit.matching_events_count === "number" ? ` events=${hit.matching_events_count}` : "";
      const archivedTag = t.archived ? " [archived]" : "";
      stdout.write(`  ${t.id ?? "-"}  ${t.title ?? ""}${archivedTag}${fields}${events}\n`);
      if (hit.snippet) {
        stdout.write(`    ${hit.snippet}\n`);
      }
    }
    return 0;
  }

  if (subcommand === "export") {
    const threadId = positional[0];
    if (!threadId) {
      throw new Error("usage: smortbox runner export <thread-id> [--format markdown|json]");
    }
    const effectiveFormat = format ?? (jsonOut ? "json" : "markdown");
    const params = new URLSearchParams({ format: effectiveFormat });
    const accept = effectiveFormat === "json" ? "application/json" : "text/markdown, text/plain, */*";
    const { buffer } = await apiRaw({
      baseUrl,
      method: "GET",
      apiPath: `/v1/threads/${encodeURIComponent(threadId)}/export?${params.toString()}`,
      apiKey: key,
      accept,
    });
    const rawText = buffer.toString("utf8");
    let formatted = rawText;
    if (effectiveFormat === "json") {
      try {
        formatted = `${JSON.stringify(JSON.parse(rawText), null, 2)}\n`;
      } catch {
        formatted = rawText.endsWith("\n") ? rawText : `${rawText}\n`;
      }
    } else if (formatted && !formatted.endsWith("\n")) {
      formatted = `${formatted}\n`;
    }
    if (outPath) {
      fs.mkdirSync(path.dirname(path.resolve(outPath)), { recursive: true });
      fs.writeFileSync(outPath, formatted, "utf8");
      stdout.write(`Wrote ${Buffer.byteLength(formatted)} bytes to ${outPath}\n`);
    } else {
      stdout.write(formatted);
    }
    return 0;
  }

  if (subcommand === "runs") {
    const automationId = positional[0];
    if (!automationId) {
      throw new Error("usage: smortbox runner runs <automation-id> [--limit N]");
    }
    const params = new URLSearchParams({ limit: String(limit ?? 50) });
    const data = await apiJson({
      baseUrl,
      method: "GET",
      apiPath: `/v1/automations/${encodeURIComponent(automationId)}/runs?${params.toString()}`,
      apiKey: key,
    });
    const runs = Array.isArray(data) ? data : (data.runs ?? []);
    if (jsonOut) {
      stdout.write(`${JSON.stringify(runs, null, 2)}\n`);
      return 0;
    }
    stdout.write(`Automation Runs (${automationId}): ${runs.length}\n`);
    for (const run of runs) {
      const threadPart = run.thread_id ? ` thread=${run.thread_id}` : "";
      const errPart = run.error ? ` error=${run.error}` : "";
      stdout.write(
        `  ${run.id}  [${run.status}]  trigger=${run.trigger ?? "-"}${threadPart}  ${run.started_at ?? ""}${errPart}\n`,
      );
    }
    return 0;
  }

  if (subcommand === "threads") {
    const params = new URLSearchParams();
    if (includeSideChats) params.set("include_side_chats", "true");
    if (includeArchived) params.set("include_archived", "true");
    const suffix = params.size > 0 ? `?${params.toString()}` : "";
    const data = await apiJson({
      baseUrl,
      method: "GET",
      apiPath: `/v1/threads${suffix}`,
      apiKey: key,
    });
    const threads = Array.isArray(data) ? data : (data.threads ?? []);
    if (jsonOut) {
      stdout.write(`${JSON.stringify(threads, null, 2)}\n`);
      return 0;
    }
    stdout.write(`Threads: ${threads.length}\n`);
    for (const t of threads) {
      const flags = [];
      if (t.is_side_chat) flags.push("side-chat");
      if (t.archived) flags.push("archived");
      const tag = flags.length > 0 ? ` (${flags.join(",")})` : "";
      stdout.write(`  ${t.id}  [${t.state ?? "idle"}]  ${t.harness ?? ""}  ${t.title ?? ""}${tag}\n`);
    }
    return 0;
  }

  if (subcommand === "checkpoint") {
    const threadId = positional[0];
    if (!threadId) {
      throw new Error("usage: smortbox runner checkpoint <thread-id> [--label <text>]");
    }
    const data = await apiJson({
      baseUrl,
      method: "POST",
      apiPath: `/v1/threads/${encodeURIComponent(threadId)}/checkpoints`,
      apiKey: key,
      body: {
        label,
        smortbox_url: smortboxUrl,
        smortbox_api_key: smortboxApiKey,
      },
    });
    if (jsonOut) {
      stdout.write(`${JSON.stringify(data, null, 2)}\n`);
      return 0;
    }
    stdout.write(`Checkpoint: ${data.id}\n`);
    stdout.write(`Thread:     ${data.thread_id ?? threadId}\n`);
    stdout.write(`Label:      ${data.label ?? ""}\n`);
    stdout.write(`Kind:       ${data.kind ?? "workspace_bundle"}\n`);
    stdout.write(`Files:      ${data.files_count ?? 0}\n`);
    return 0;
  }

  if (subcommand === "checkpoints") {
    const threadId = positional[0];
    if (!threadId) {
      throw new Error("usage: smortbox runner checkpoints <thread-id> [--limit N]");
    }
    const params = new URLSearchParams({ limit: String(limit ?? 50) });
    const data = await apiJson({
      baseUrl,
      method: "GET",
      apiPath: `/v1/threads/${encodeURIComponent(threadId)}/checkpoints?${params.toString()}`,
      apiKey: key,
    });
    const cps = Array.isArray(data) ? data : (data.checkpoints ?? []);
    if (jsonOut) {
      stdout.write(`${JSON.stringify(cps, null, 2)}\n`);
      return 0;
    }
    stdout.write(`Checkpoints (${threadId}): ${cps.length}\n`);
    for (const cp of cps) {
      stdout.write(`  ${cp.id}  [${cp.kind ?? "workspace_bundle"}]  ${cp.label ?? ""}  files=${cp.files_count ?? 0}  ${cp.created_at ?? ""}\n`);
    }
    return 0;
  }

  if (subcommand === "restore") {
    const threadId = positional[0];
    const checkpointId = positional[1];
    if (!threadId || !checkpointId) {
      throw new Error("usage: smortbox runner restore <thread-id> <checkpoint-id>");
    }
    const data = await apiJson({
      baseUrl,
      method: "POST",
      apiPath: `/v1/threads/${encodeURIComponent(threadId)}/checkpoints/${encodeURIComponent(checkpointId)}/restore`,
      apiKey: key,
      body: {
        smortbox_url: smortboxUrl,
        smortbox_api_key: smortboxApiKey,
      },
    });
    if (jsonOut) {
      stdout.write(`${JSON.stringify(data, null, 2)}\n`);
      return 0;
    }
    stdout.write(
      `Restored checkpoint ${data.checkpoint?.id ?? checkpointId} on thread ${threadId} (files_restored=${data.files_restored ?? 0})\n`,
    );
    return 0;
  }

  if (subcommand === "fork") {
    const threadId = positional[0];
    if (!threadId) {
      throw new Error("usage: smortbox runner fork <thread-id> [--title <text>] [--harness <name>]");
    }
    const data = await apiJson({
      baseUrl,
      method: "POST",
      apiPath: `/v1/threads/${encodeURIComponent(threadId)}/fork`,
      apiKey: key,
      body: {
        title,
        harness,
        model,
        effort,
        up_to_event_id: upToEventId,
        smortbox_url: smortboxUrl,
        smortbox_api_key: smortboxApiKey,
      },
    });
    if (jsonOut) {
      stdout.write(`${JSON.stringify(data, null, 2)}\n`);
      return 0;
    }
    const t = data.thread ?? {};
    stdout.write(`Forked Thread: ${t.id ?? ""} (from ${data.forked_from ?? threadId})\n`);
    if (t.title) stdout.write(`Title:         ${t.title}\n`);
    if (t.harness) stdout.write(`Harness:       ${t.harness}\n`);
    if (t.mode) stdout.write(`Mode:          ${t.mode}\n`);
    if (data.copied_events !== undefined) stdout.write(`Copied Events: ${data.copied_events}\n`);
    return 0;
  }

  if (subcommand === "files") {
    const threadId = positional[0];
    if (!threadId) {
      throw new Error("usage: smortbox runner files <thread-id> [--path .]");
    }
    const targetPath = filePath ?? positional[1] ?? ".";
    const params = new URLSearchParams({ path: targetPath });
    if (smortboxUrl) params.set("smortbox_url", smortboxUrl);
    if (smortboxApiKey) params.set("smortbox_api_key", smortboxApiKey);
    const data = await apiJson({
      baseUrl,
      method: "GET",
      apiPath: `/v1/threads/${encodeURIComponent(threadId)}/files?${params.toString()}`,
      apiKey: key,
    });
    if (jsonOut) {
      stdout.write(`${JSON.stringify(data, null, 2)}\n`);
      return 0;
    }
    const entries = Array.isArray(data.entries) ? data.entries : [];
    stdout.write(`Files (${threadId}:${data.path ?? targetPath}): ${entries.length}\n`);
    for (const entry of entries) {
      const kind = entry.is_dir ? "[dir] " : "[file]";
      const sizePart = entry.is_dir ? "" : ` (${entry.size ?? 0}B)`;
      stdout.write(`  ${kind}  ${entry.name}${sizePart}\n`);
    }
    return 0;
  }

  if (subcommand === "file") {
    const threadId = positional[0];
    const targetPath = positional[1] ?? filePath;
    if (!threadId || !targetPath) {
      throw new Error("usage: smortbox runner file <thread-id> <path>");
    }
    const params = new URLSearchParams({ path: targetPath });
    if (smortboxUrl) params.set("smortbox_url", smortboxUrl);
    if (smortboxApiKey) params.set("smortbox_api_key", smortboxApiKey);
    const data = await apiJson({
      baseUrl,
      method: "GET",
      apiPath: `/v1/threads/${encodeURIComponent(threadId)}/files/content?${params.toString()}`,
      apiKey: key,
    });
    if (jsonOut) {
      const rendered = `${JSON.stringify(data, null, 2)}\n`;
      if (outPath) {
        fs.mkdirSync(path.dirname(path.resolve(outPath)), { recursive: true });
        fs.writeFileSync(outPath, rendered, "utf8");
        stdout.write(`Wrote ${Buffer.byteLength(rendered)} bytes to ${outPath}\n`);
      } else {
        stdout.write(rendered);
      }
      return 0;
    }
    if (data.is_binary && data.base64) {
      const bytes = Buffer.from(data.base64, "base64");
      if (outPath) {
        fs.mkdirSync(path.dirname(path.resolve(outPath)), { recursive: true });
        fs.writeFileSync(outPath, bytes);
        stdout.write(`Wrote ${bytes.byteLength} bytes to ${outPath}\n`);
      } else {
        stdout.write(`Binary file ${data.path ?? targetPath} (${data.bytes_len ?? bytes.byteLength} bytes; pass -o <file> or --json)\n`);
      }
      return 0;
    }
    const text = typeof data.content === "string" ? data.content : "";
    if (outPath) {
      fs.mkdirSync(path.dirname(path.resolve(outPath)), { recursive: true });
      fs.writeFileSync(outPath, text, "utf8");
      stdout.write(`Wrote ${Buffer.byteLength(text)} bytes to ${outPath}\n`);
    } else {
      stdout.write(text.endsWith("\n") || !text ? text : `${text}\n`);
    }
    return 0;
  }

  if (subcommand === "metrics") {
    const headers = {};
    const effectiveToken = runnerToken || key;
    if (runnerToken) {
      headers.Authorization = `Bearer ${runnerToken}`;
      headers["X-Runner-Token"] = runnerToken;
    } else if (effectiveToken) {
      headers["X-Runner-Token"] = effectiveToken;
    }
    const { buffer } = await apiRaw({
      baseUrl,
      method: "GET",
      apiPath: "/metrics",
      apiKey: runnerToken ? "" : key,
      requireAuth: false,
      headers,
      accept: "text/plain; version=0.0.4, text/plain, */*",
    });
    const text = buffer.toString("utf8");
    if (jsonOut) {
      stdout.write(`${JSON.stringify({ raw: text, samples: parsePrometheusSamples(text) }, null, 2)}\n`);
      return 0;
    }
    stdout.write(text.endsWith("\n") ? text : `${text}\n`);
    return 0;
  }

  throw new Error(
    `unknown runner subcommand: ${subcommand} (expected exec, approvals, credentials, browse, update, search, export, runs, threads, checkpoint, checkpoints, restore, fork, files, file, or metrics)`,
  );
}
