// Self-contained end-to-end tests for CloudClient & RunnerClient using an in-process http.Server.
import assert from "node:assert/strict";
import { createServer, type IncomingMessage, type ServerResponse } from "node:http";
import type { AddressInfo } from "node:net";
import { after, before, test } from "node:test";
import { inspect } from "node:util";

import {
  Smortbox,
  SmortboxCloud,
  SmortboxError,
  SmortboxRunner,
  type ArchiveDownloadJson,
  type ArchiveUploadResult,
  type AutomationRunRecord,
  type CdpTargetInfo,
  type CdpVersionInfo,
  type CheckpointRecord,
  type ForkThreadResponse,
  type RestoreCheckpointResponse,
  type RotatedApiKey,
  type SandboxStats,
  type SandboxTemplate,
  type ThreadBrowseResponse,
  type ThreadExportJson,
  type ThreadFileContentResponse,
  type ThreadFilesResponse,
  type ThreadSearchHit,
  type UsageExportJson,
} from "../src/index.js";
import { CloudClient, CloudError, RunnerClient, RunnerError } from "../src/platform.js";

interface RecordedCall {
  method: string;
  pathname: string;
  searchParams: URLSearchParams;
  headers: IncomingMessage["headers"];
  body: Record<string, unknown> | undefined;
  rawBody: Buffer;
}

const calls: RecordedCall[] = [];

function readBody(req: IncomingMessage): Promise<{ body: Record<string, unknown> | undefined; rawBody: Buffer }> {
  return new Promise((resolve, reject) => {
    const chunks: Buffer[] = [];
    req.on("data", (c: Buffer) => chunks.push(c));
    req.on("error", reject);
    req.on("end", () => {
      const rawBody = Buffer.concat(chunks);
      if (rawBody.byteLength === 0) return resolve({ body: undefined, rawBody });
      const rawCt = req.headers["content-type"];
      const ct = (Array.isArray(rawCt) ? (rawCt[0] ?? "") : (rawCt ?? "")).split(";", 1)[0]?.trim().toLowerCase();
      if (ct === "application/x-tar" || ct === "application/tar") {
        return resolve({ body: undefined, rawBody });
      }
      const raw = rawBody.toString("utf8").trim();
      if (!raw) return resolve({ body: undefined, rawBody });
      try {
        resolve({ body: JSON.parse(raw) as Record<string, unknown>, rawBody });
      } catch {
        resolve({ body: undefined, rawBody });
      }
    });
  });
}

function sendJson(res: ServerResponse, status: number, payload: unknown): void {
  const bytes = Buffer.from(JSON.stringify(payload), "utf8");
  res.writeHead(status, {
    "Content-Type": "application/json",
    "Content-Length": bytes.byteLength,
  });
  res.end(bytes);
}

function sendBytes(res: ServerResponse, status: number, contentType: string, payload: Buffer): void {
  res.writeHead(status, {
    "Content-Type": contentType,
    "Content-Length": payload.byteLength,
  });
  res.end(payload);
}

function handleBrowserOp(
  res: ServerResponse,
  op: string,
  body: Record<string, unknown> | undefined,
  sandboxId?: string,
): void {
  const reqBody = body ?? {};
  const wantJson = Boolean(reqBody["json"]);
  const effectiveSandbox = sandboxId ?? reqBody["sandbox_id"];
  if (op === "render") {
    return sendJson(res, 200, {
      markdown: "# TS Example\n",
      html: "<h1>TS Example</h1>",
      outputs: reqBody["outputs"] ?? ["markdown"],
      sandbox_id: effectiveSandbox,
      session: reqBody["session"],
    });
  }
  if (op === "markdown") {
    if (wantJson) return sendJson(res, 200, { content: "# TS Example\n", sandbox_id: effectiveSandbox });
    return sendBytes(res, 200, "text/markdown; charset=utf-8", Buffer.from("# TS Example\n", "utf8"));
  }
  if (op === "screenshot") {
    if (wantJson) {
      return sendJson(res, 200, { content_type: "image/png", base64: "iVBORw0KGgo=", width: reqBody["width"] ?? 1280 });
    }
    return sendBytes(res, 200, "image/png", Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]));
  }
  if (op === "html") {
    if (wantJson) return sendJson(res, 200, { content: "<h1>TS Example</h1>" });
    return sendBytes(res, 200, "text/html; charset=utf-8", Buffer.from("<h1>TS Example</h1>", "utf8"));
  }
  if (op === "text") {
    if (wantJson) return sendJson(res, 200, { content: "TS Example" });
    return sendBytes(res, 200, "text/plain; charset=utf-8", Buffer.from("TS Example", "utf8"));
  }
  if (op === "links") {
    return sendJson(res, 200, [{ url: "https://example.com/ts", text: "TS", rel: "", internal: true }]);
  }
  if (op === "metadata") {
    return sendJson(res, 200, { title: "TS Example", description: "Blood Browser TS test" });
  }
  if (op === "tables") {
    if (reqBody["format"] === "csv") {
      return sendBytes(res, 200, "text/csv; charset=utf-8", Buffer.from("k,v\nx,1\n", "utf8"));
    }
    return sendJson(res, 200, [[{ k: "x", v: "1" }]]);
  }
  if (op === "extract") {
    return sendJson(res, 200, { spec: reqBody["spec"], data: { title: "TS Example" }, sandbox_id: effectiveSandbox });
  }
  if (op === "evaluate") {
    const actions = Array.isArray(reqBody["actions"]) ? reqBody["actions"] : [];
    return sendJson(res, 200, {
      result: `eval:${String(reqBody["script"] ?? "")}`,
      actions_count: actions.length,
      sandbox_id: effectiveSandbox,
    });
  }
  if (op === "pdf") {
    if (wantJson) return sendJson(res, 200, { content_type: "application/pdf", base64: "JVBERi0xLjQ=" });
    return sendBytes(res, 200, "application/pdf", Buffer.from("%PDF-1.4\nTS_MOCK_PDF", "utf8"));
  }
  sendJson(res, 404, { error: { code: "not_found", message: `unknown browser op ${op}` } });
}

const server = createServer(async (req, res) => {
  const parsed = new URL(req.url ?? "/", "http://127.0.0.1");
  const method = req.method ?? "GET";
  const { body, rawBody } = await readBody(req);
  calls.push({ method, pathname: parsed.pathname, searchParams: parsed.searchParams, headers: req.headers, body, rawBody });

  if (parsed.pathname === "/v1/redirect") {
    res.writeHead(307, { Location: "http://127.0.0.1:9999/hijack" }).end();
    return;
  }

  // Unauthenticated cloud routes
  if (method === "GET" && parsed.pathname === "/healthz") {
    return sendJson(res, 200, { status: "ok", service: "smortbox-mock" });
  }
  if (method === "POST" && parsed.pathname === "/v1/auth/signup") {
    return sendJson(res, 201, {
      user: { id: "usr_1", email: body?.["email"], name: body?.["name"], created_at: "2026-12-28T21:00:00Z" },
      org: { id: "org_1", slug: body?.["org_slug"] ?? "acme", name: "Acme", plan: body?.["plan"] ?? "free", created_at: "2026-12-28T21:00:00Z" },
      api_key: "sbk_signup_key",
      key: { id: "key_1", org_id: "org_1", name: "default-admin", scopes: ["*"] },
    });
  }
  if (method === "POST" && parsed.pathname === "/v1/agent-auth/register") {
    return sendJson(res, 201, {
      claim_id: "clm_1",
      code: "WXYZ-1234",
      poll_token: "sbpt_poll_tok",
      agent_name: body?.["agent_name"],
      requested_scopes: body?.["requested_scopes"],
      status: "pending",
      claim_url: "https://smortbox.dev/claim/WXYZ-1234",
      expires_at: "2026-12-29T00:00:00Z",
    });
  }
  if (method === "GET" && parsed.pathname === "/v1/agent-auth/poll") {
    const tok = parsed.searchParams.get("poll_token") ?? req.headers["x-poll-token"];
    if (tok !== "sbpt_poll_tok") {
      return sendJson(res, 401, {
        error: { code: "invalid_poll_token", message: "unknown poll token", retryable: false, docs_url: "https://docs.smortbox.dev/errors/invalid_poll_token" },
      });
    }
    return sendJson(res, 200, {
      claim_id: "clm_1",
      status: "approved",
      org_id: "org_1",
      granted_scopes: ["billing:read"],
      api_key: "sbk_agent_key",
      key_already_delivered: false,
      expires_at: "2026-12-29T00:00:00Z",
    });
  }

  // Protected cloud routes & Prometheus /metrics
  if (parsed.pathname === "/metrics") {
    const validKey = req.headers["x-api-key"] === "sbk_valid" || req.headers["authorization"] === "Bearer sbk_valid";
    const validNode = req.headers["x-node-token"] === "node_secret";
    const validRunner = req.headers["x-runner-token"] === "runner_secret" || req.headers["authorization"] === "Bearer runner_secret";
    if (!validKey && !validNode && !validRunner) {
      return sendJson(res, 401, {
        error: { code: "unauthorized", message: "invalid credentials", retryable: false },
      });
    }
    const text = validRunner
      ? [
          "# HELP smortbox_runner_threads_total Total persisted threads.",
          "# TYPE smortbox_runner_threads_total gauge",
          'smortbox_runner_threads_total{mode="worktree"} 4',
          "smortbox_runner_checkpoints_total 9",
          "",
        ].join("\n")
      : [
          "# HELP smortbox_cloud_orgs_total Total registered organizations.",
          "# TYPE smortbox_cloud_orgs_total gauge",
          "smortbox_cloud_orgs_total 5",
          "smortbox_cloud_requests_total 99",
          "",
        ].join("\n");
    return sendBytes(res, 200, "text/plain; version=0.0.4; charset=utf-8", Buffer.from(text, "utf8"));
  }

  const cloudPrefixes = [
    "/v1/orgs",
    "/v1/keys",
    "/v1/templates",
    "/v1/agent-auth/claim",
    "/v1/nodes",
    "/v1/schedule",
    "/v1/usage",
    "/v1/billing",
    "/v1/sandboxes",
    "/v1/snapshots",
    "/v1/audit-logs",
    "/v1/browser",
    "/mcp",
  ];
  if (parsed.pathname !== "/v1/browser/cdp-token/verify" && cloudPrefixes.some((p) => parsed.pathname.startsWith(p))) {
    const validKey = req.headers["x-api-key"] === "sbk_valid" || req.headers["authorization"] === "Bearer sbk_valid";
    const validNode = req.headers["x-node-token"] === "node_secret";
    const validCdp = req.headers["x-cdp-token"] === "sbcdp_v1.ts.sig" && parsed.pathname.includes("/browser/cdp/json/");
    if (!validKey && !validNode && !validCdp) {
      return sendJson(res, 401, {
        error: {
          code: "unauthorized",
          message: "invalid credentials",
          retryable: false,
          docs_url: "https://docs.smortbox.dev/errors/unauthorized",
        },
      });
    }
  }

  if (method === "GET" && parsed.pathname === "/v1/orgs") {
    return sendJson(res, 200, { orgs: [{ id: "org_1", slug: "acme", name: "Acme", plan: "pro", role: "owner", created_at: "2026-12-28T21:00:00Z" }] });
  }
  if (method === "GET" && parsed.pathname === "/v1/orgs/org_1/members") {
    return sendJson(res, 200, {
      org_id: "org_1",
      members: [{ user_id: "usr_1", email: "alice@example.com", name: "Alice", org_id: "org_1", role: "owner", created_at: "2026-12-28T21:00:00Z" }],
    });
  }
  if (method === "POST" && parsed.pathname === "/v1/orgs/org_1/members") {
    return sendJson(res, 201, {
      user_id: body?.["user_id"] ?? "usr_2",
      email: body?.["email"] ?? "bob@example.com",
      name: body?.["name"] ?? "Bob",
      org_id: "org_1",
      role: body?.["role"],
      created_at: "2026-12-28T21:05:00Z",
    });
  }
  if (method === "POST" && parsed.pathname === "/v1/keys") {
    return sendJson(res, 201, {
      api_key: "sbk_narrow_key",
      key: { id: "key_2", org_id: "org_1", name: body?.["name"], scopes: body?.["scopes"] },
    });
  }
  if (method === "GET" && parsed.pathname === "/v1/keys") {
    return sendJson(res, 200, { keys: [{ id: "key_1", org_id: "org_1", name: "default-admin", scopes: ["*"] }] });
  }
  if (method === "DELETE" && parsed.pathname === "/v1/keys/key_2") {
    return sendJson(res, 200, { revoked: true, key: { id: "key_2", org_id: "org_1", name: "narrow", scopes: ["billing:read"] } });
  }
  if (method === "POST" && parsed.pathname === "/v1/keys/key_1/rotate") {
    return sendJson(res, 200, {
      rotated_from: "key_1",
      key: { id: "key_3", org_id: "org_1", name: "default-admin", scopes: ["*"] },
      plaintext: "sbk_ts_rotated_999",
      api_key: "sbk_ts_rotated_999",
    });
  }
  if (method === "GET" && parsed.pathname === "/v1/templates") {
    return sendJson(res, 200, {
      templates: [{
        id: "tpl_ts_1",
        org_id: "org_1",
        name: "node-ci",
        description: "Node CI",
        image: "ci",
        cpus: 2,
        memory_mb: 2048,
        disk_mb: 8192,
        timeout_minutes: 30,
        auto_suspend_seconds: 300,
        internet: true,
        allow_hosts: [],
        blood_browser: true,
        env: {},
        default_ports: [3000],
        created_at: "2026-12-29T00:00:00Z",
        updated_at: "2026-12-29T00:00:00Z",
      }],
    });
  }
  if (method === "POST" && parsed.pathname === "/v1/templates") {
    return sendJson(res, 201, {
      id: "tpl_ts_2",
      org_id: "org_1",
      name: body?.["name"],
      description: body?.["description"] ?? "",
      image: body?.["image"] ?? null,
      cpus: body?.["cpus"] ?? 1,
      memory_mb: body?.["memory_mb"] ?? 512,
      disk_mb: body?.["disk_mb"] ?? 4096,
      timeout_minutes: body?.["timeout_minutes"] ?? null,
      auto_suspend_seconds: body?.["auto_suspend_seconds"] ?? null,
      internet: body?.["internet"] ?? true,
      allow_hosts: body?.["allow_hosts"] ?? [],
      blood_browser: body?.["blood_browser"] ?? false,
      env: body?.["env"] ?? {},
      default_ports: body?.["default_ports"] ?? [],
      created_at: "2026-12-29T00:00:00Z",
      updated_at: "2026-12-29T00:00:00Z",
    });
  }
  if (method === "GET" && parsed.pathname === "/v1/templates/tpl_ts_1") {
    return sendJson(res, 200, {
      id: "tpl_ts_1",
      org_id: "org_1",
      name: "node-ci",
      description: "Node CI",
      image: "ci",
      cpus: 2,
      memory_mb: 2048,
      disk_mb: 8192,
      timeout_minutes: 30,
      auto_suspend_seconds: 300,
      internet: true,
      allow_hosts: [],
      blood_browser: true,
      env: {},
      default_ports: [3000],
      created_at: "2026-12-29T00:00:00Z",
      updated_at: "2026-12-29T00:00:00Z",
    });
  }
  if (method === "PATCH" && parsed.pathname === "/v1/templates/tpl_ts_1") {
    return sendJson(res, 200, {
      id: "tpl_ts_1",
      org_id: "org_1",
      name: body?.["name"] ?? "node-ci",
      description: body?.["description"] ?? "Node CI",
      image: body && "image" in body ? body["image"] : "ci",
      cpus: body?.["cpus"] ?? 2,
      memory_mb: body?.["memory_mb"] ?? 2048,
      disk_mb: body?.["disk_mb"] ?? 8192,
      timeout_minutes: 30,
      auto_suspend_seconds: 300,
      internet: true,
      allow_hosts: [],
      blood_browser: body?.["blood_browser"] ?? true,
      env: {},
      default_ports: [3000],
      created_at: "2026-12-29T00:00:00Z",
      updated_at: "2026-12-29T00:10:00Z",
    });
  }
  if (method === "DELETE" && parsed.pathname === "/v1/templates/tpl_ts_1") {
    return sendJson(res, 200, { id: "tpl_ts_1", deleted: true });
  }
  if (method === "POST" && parsed.pathname === "/v1/agent-auth/claim") {
    return sendJson(res, 200, {
      claim_id: "clm_1",
      code: body?.["code"],
      status: body?.["decision"] === "deny" ? "denied" : "approved",
      org_id: "org_1",
      granted_scopes: body?.["scopes"] ?? ["billing:read"],
    });
  }
  if (method === "POST" && parsed.pathname === "/v1/orgs/org_1/secrets") {
    return sendJson(res, 201, {
      id: "sec_1",
      org_id: "org_1",
      name: body?.["name"],
      allowed_hosts: body?.["allowed_hosts"],
      placeholder: "sbsec_opaque_1",
    });
  }
  if (method === "GET" && parsed.pathname === "/v1/orgs/org_1/secrets") {
    return sendJson(res, 200, {
      org_id: "org_1",
      secrets: [{ id: "sec_1", org_id: "org_1", name: "OPENAI_API_KEY", allowed_hosts: ["api.openai.com"], placeholder: "sbsec_opaque_1" }],
    });
  }
  if (method === "DELETE" && parsed.pathname === "/v1/orgs/org_1/secrets/OPENAI_API_KEY") {
    return sendJson(res, 200, { id: "sec_1", deleted: true });
  }
  if (method === "POST" && parsed.pathname === "/v1/nodes/register") {
    return sendJson(res, 201, { ...body, used_cpus: 0, used_memory_mb: 0, used_disk_gb: 0, status: "online" });
  }
  if (method === "POST" && parsed.pathname === "/v1/nodes/node-eu-1/heartbeat") {
    return sendJson(res, 200, {
      id: "node-eu-1",
      region: "eu-central-1",
      url: "https://node-eu-1.internal:8080",
      total_cpus: 32,
      used_cpus: body?.["used_cpus"] ?? 0,
      total_memory_mb: 65536,
      used_memory_mb: 0,
      total_disk_gb: 500,
      used_disk_gb: 0,
      status: body?.["status"] ?? "online",
    });
  }
  if (method === "GET" && parsed.pathname === "/v1/nodes") {
    return sendJson(res, 200, {
      nodes: [{
        id: "node-eu-1",
        region: parsed.searchParams.get("region") ?? "eu-central-1",
        url: "https://node-eu-1.internal:8080",
        total_cpus: 32,
        used_cpus: 2,
        total_memory_mb: 65536,
        used_memory_mb: 2048,
        total_disk_gb: 500,
        used_disk_gb: 10,
        status: "online",
      }],
    });
  }
  if (method === "PATCH" && parsed.pathname === "/v1/nodes/node-eu-1") {
    return sendJson(res, 200, {
      id: "node-eu-1",
      region: body?.["region"] ?? "eu-central-1",
      url: "https://node-eu-1.internal:8080",
      total_cpus: 32,
      used_cpus: 2,
      total_memory_mb: 65536,
      used_memory_mb: 2048,
      total_disk_gb: 500,
      used_disk_gb: 10,
      gpu_available: body?.["gpu_available"] ?? false,
      tags: body?.["tags"] ?? [],
      status: body?.["status"] ?? "draining",
      effective_status: body?.["status"] ?? "draining",
      stale: false,
    });
  }
  if (method === "POST" && parsed.pathname === "/v1/schedule") {
    if (typeof body?.["cpus"] === "number" && body["cpus"] > 64) {
      return sendJson(res, 503, {
        error: {
          code: "no_capacity",
          message: "no eligible node",
          retryable: true,
          docs_url: "https://docs.smortbox.dev/errors/no_capacity",
          details: { checked_nodes: 1 },
        },
      });
    }
    return sendJson(res, 201, {
      sandbox_id: "sbx_ts_1",
      org_id: "org_1",
      name: body?.["name"] ?? "ts-box",
      node_id: "node-eu-1",
      node_url: "https://node-eu-1.internal:8080",
      region: body?.["region"] ?? "eu-central-1",
      score: 2400,
      reasons: ["region_match"],
      reserved: !body?.["dry_run"],
    });
  }
  if (method === "GET" && parsed.pathname === "/v1/usage") {
    return sendJson(res, 200, {
      org_id: "org_1",
      plan: "pro",
      credit_balance_microdollars: 30_000_000,
      credit_balance_usd: 30,
      total_machines: 1,
      running_machines: 1,
    });
  }
  if (method === "GET" && parsed.pathname === "/v1/usage/export") {
    const fmt = parsed.searchParams.get("format") ?? "csv";
    if (fmt === "json") {
      return sendJson(res, 200, {
        org_id: "org_1",
        count: 1,
        total_cost_microdollars: 2160,
        entries: [{
          id: "use_ts_1",
          sandbox_id: "sbx_gw_ts",
          metric: "compute_seconds",
          quantity: 60,
          unit_microdollars: 36,
          cost_microdollars: 2160,
          created_at: "2026-12-29T00:00:00Z",
        }],
      });
    }
    const csv = "id,sandbox_id,metric,quantity,unit_microdollars,cost_microdollars,created_at\r\nuse_ts_1,sbx_gw_ts,compute_seconds,60,36,2160,2026-12-29T00:00:00Z\r\n";
    return sendBytes(res, 200, "text/csv; charset=utf-8", Buffer.from(csv, "utf8"));
  }
  if (method === "POST" && parsed.pathname === "/v1/billing/credits") {
    return sendJson(res, 201, {
      entry: { id: "led_1", org_id: "org_1", delta_microdollars: 10_000_000, delta_usd: 10, kind: "topup", description: "Top-up", created_at: "2026-12-28T21:00:00Z" },
      balance_microdollars: 40_000_000,
      balance_usd: 40,
    });
  }
  if (method === "POST" && parsed.pathname === "/v1/billing/meter") {
    return sendJson(res, 201, {
      event: { id: "use_1", org_id: "org_1", sandbox_id: body?.["sandbox_id"], cpus: 2, memory_mb: 2048, disk_gb: 10, gpu_count: 0, egress_mb: 0, duration_secs: body?.["duration_secs"], cost_microdollars: 2160, cost_usd: 0.00216, recorded_at: "2026-12-28T21:00:00Z" },
      breakdown: { cpu_microdollars: 1680, memory_microdollars: 480, disk_microdollars: 0, gpu_microdollars: 0, egress_microdollars: 0, total_microdollars: 2160, total_usd: 0.00216 },
      balance_microdollars: 39_997_840,
      balance_usd: 39.99784,
    });
  }
  if (method === "POST" && parsed.pathname === "/v1/orgs/org_1/webhooks") {
    return sendJson(res, 201, {
      webhook: { id: "wh_1", org_id: "org_1", url: body?.["url"], events: body?.["events"] },
      signing_secret: "whsec_ts_secret",
    });
  }
  if (method === "GET" && parsed.pathname === "/v1/orgs/org_1/webhooks") {
    return sendJson(res, 200, {
      org_id: "org_1",
      webhooks: [{ id: "wh_1", org_id: "org_1", url: "https://hooks.example.com", events: ["sandbox.created"] }],
    });
  }
  if (method === "GET" && parsed.pathname === "/v1/orgs/org_1/webhooks/wh_1/deliveries") {
    return sendJson(res, 200, {
      org_id: "org_1",
      webhook_id: "wh_1",
      deliveries: [{ id: "del_ts_1", webhook_id: "wh_1", event: "sandbox.created", status_code: 200, attempts: 1, ok: true, error: null, created_at: "2026-12-28T21:00:00Z" }],
    });
  }
  if (method === "GET" && parsed.pathname === "/v1/snapshots") {
    return sendJson(res, 200, { snapshots: [{ id: "snap_ts_1", name: "golden", image: "default" }] });
  }
  if (method === "POST" && parsed.pathname === "/v1/snapshots/import") {
    return sendJson(res, 201, { id: "snap_ts_2", name: body?.["name"] ?? "imported", image: body?.["image"], region: body?.["region"] });
  }
  if (method === "DELETE" && parsed.pathname === "/v1/snapshots/snap_ts_1") {
    return sendJson(res, 200, { id: "snap_ts_1", deleted: true, confirmed: req.headers["x-confirm-delete"] });
  }
  if (method === "GET" && parsed.pathname === "/v1/sandboxes") {
    return sendJson(res, 200, { sandboxes: [{ id: "sbx_gw_ts", name: "gw-ts", state: "running", node_id: "node-eu-1" }] });
  }
  if (method === "POST" && parsed.pathname === "/v1/sandboxes") {
    return sendJson(res, 201, { id: "sbx_gw_ts", name: body?.["name"] ?? "gw-ts", image: body?.["image"] ?? "default", state: "running", node_id: "node-eu-1" });
  }
  if (method === "GET" && parsed.pathname === "/v1/sandboxes/sbx_gw_ts") {
    return sendJson(res, 200, {
      id: "sbx_gw_ts",
      name: "gw-ts",
      state: "running",
      reason: "",
      created_at: "2026-12-28T21:00:00Z",
      expires_at: "2026-12-29T00:00:00Z",
      image: "agent-browser",
      cpus: 2,
      memory_mb: 2048,
      internet: true,
      allow_hosts: [],
      secrets: [],
      pause_on_timeout: false,
      node_id: "node-eu-1",
    });
  }
  if (method === "GET" && parsed.pathname === "/v1/sandboxes/sbx_gw_ts/stats") {
    return sendJson(res, 200, {
      id: "sbx_gw_ts",
      name: "gw-ts",
      state: "running",
      image: "agent-browser",
      cpus: 2,
      memory_mb: 2048,
      disk_mb: 4096,
      internet: true,
      uptime_seconds: 95,
      expires_in_seconds: 1705,
      auto_suspend_seconds: 300,
      ports_count: 2,
      allow_hosts_count: 1,
      secrets_count: 0,
      created_at: "2026-12-29T00:00:00Z",
      expires_at: "2026-12-29T00:30:00Z",
      processes_count: 3,
      guest: { reachable: true, load_1m: 0.25, mem_total_mb: 2048, mem_available_mb: 1600 },
    });
  }
  if (method === "POST" && parsed.pathname === "/v1/sandboxes/sbx_gw_ts/archive") {
    const targetPath = parsed.searchParams.get("path") ?? "/workspace";
    const ct = String(req.headers["content-type"] ?? "").split(";", 1)[0]?.trim().toLowerCase();
    if (ct === "application/x-tar") {
      return sendJson(res, 200, {
        path: targetPath,
        files_written: 1,
        bytes_written: rawBody.byteLength,
        paths: [`${targetPath.replace(/\/+$/, "")}/from-tar.txt`],
      });
    }
    const files = Array.isArray(body?.["files"]) ? (body["files"] as { path: string; content_base64: string }[]) : [];
    return sendJson(res, 200, {
      path: targetPath,
      files_written: files.length,
      bytes_written: files.reduce((acc, f) => acc + Buffer.from(f.content_base64, "base64").byteLength, 0),
      paths: files.map((f) => `${targetPath.replace(/\/+$/, "")}/${f.path.replace(/^\/+/, "")}`),
    });
  }
  if (method === "GET" && parsed.pathname === "/v1/sandboxes/sbx_gw_ts/archive") {
    const targetPath = parsed.searchParams.get("path") ?? "/workspace";
    const fmt = parsed.searchParams.get("format") ?? "tar";
    if (fmt === "json") {
      return sendJson(res, 200, {
        path: targetPath,
        files: [{ path: "hello.txt", size: 5, content_base64: "aGVsbG8=" }],
      });
    }
    const tar = Buffer.alloc(512);
    tar.write("USTAR_TS_MOCK", 0, "utf8");
    return sendBytes(res, 200, "application/x-tar", tar);
  }
  if (method === "GET" && parsed.pathname === "/v1/browser/health") {
    return sendJson(res, 200, { status: "ok", pool_configured: true, pool_healthy: true, version: "0.1.1" });
  }
  if (method === "POST" && parsed.pathname.startsWith("/v1/browser/") && parsed.pathname !== "/v1/browser/cdp-token/verify") {
    return handleBrowserOp(res, parsed.pathname.slice("/v1/browser/".length), body);
  }
  if (method === "POST" && parsed.pathname === "/v1/sandboxes/sbx_gw_ts/browser/start") {
    return sendJson(res, 200, { running: true, modes: body?.["modes"] ?? ["api", "cdp"] });
  }
  if (method === "POST" && parsed.pathname === "/v1/sandboxes/sbx_gw_ts/browser/stop") {
    return sendJson(res, 200, { running: false });
  }
  if (method === "GET" && parsed.pathname === "/v1/sandboxes/sbx_gw_ts/browser/status") {
    return sendJson(res, 200, { running: true, healthy: true, modes: ["api", "cdp"], cdp_port: 9222 });
  }
  if (method === "GET" && parsed.pathname === "/v1/sandboxes/sbx_gw_ts/browser/cdp/json/version") {
    return sendJson(res, 200, {
      Browser: "BloodBrowser/0.2.0",
      "Protocol-Version": "1.3",
      webSocketDebuggerUrl: "ws://127.0.0.1/v1/sandboxes/sbx_gw_ts/browser/cdp",
    });
  }
  if (method === "GET" && parsed.pathname === "/v1/sandboxes/sbx_gw_ts/browser/cdp/json/list") {
    return sendJson(res, 200, [
      {
        id: "page_ts_1",
        type: "page",
        title: "TS Example",
        url: "https://example.com",
        webSocketDebuggerUrl: "ws://127.0.0.1/v1/sandboxes/sbx_gw_ts/browser/cdp",
      },
    ]);
  }
  if (method === "POST" && parsed.pathname.startsWith("/v1/sandboxes/sbx_gw_ts/browser/")) {
    return handleBrowserOp(res, parsed.pathname.slice("/v1/sandboxes/sbx_gw_ts/browser/".length), body, "sbx_gw_ts");
  }
  if (method === "POST" && parsed.pathname === "/v1/sandboxes/sbx_ts_1/browser/cdp-token") {
    return sendJson(res, 201, {
      token: "sbcdp_v1.ts.sig",
      expires_at: "2026-12-28T22:05:00Z",
      cdp_url: "ws://node-eu-1.internal:8080/v1/sandboxes/sbx_ts_1/cdp?token=sbcdp_v1.ts.sig",
      org_id: "org_1",
      sandbox_id: "sbx_ts_1",
      node_id: "node-eu-1",
      ttl_seconds: body?.["ttl_seconds"] ?? 300,
    });
  }
  if (method === "POST" && parsed.pathname === "/v1/browser/cdp-token/verify") {
    const tok = String(body?.["token"] ?? "");
    return sendJson(res, 200, {
      valid: tok === "sbcdp_v1.ts.sig",
      claims: {
        org_id: body?.["expected_org_id"] ?? "org_1",
        sandbox_id: body?.["expected_sandbox_id"] ?? "sbx_ts_1",
        node_id: body?.["expected_node_id"] ?? "node-eu-1",
      },
    });
  }
  if (method === "DELETE" && parsed.pathname === "/v1/sandboxes/sbx_gw_ts") {
    return sendJson(res, 200, { id: "sbx_gw_ts", deleted: true, confirmed: req.headers["x-confirm-delete"] });
  }
  if (method === "POST" && parsed.pathname === "/v1/sandboxes/sbx_gw_ts/exec") {
    return sendJson(res, 200, { stdout: `ran:${body?.["command"] ?? ""}\n`, stderr: "", exit_code: 0, timed_out: false, truncated: false });
  }
  if (method === "POST" && parsed.pathname === "/v1/sandboxes/sbx_gw_ts/fork") {
    const count = Number(body?.["count"] ?? 1);
    return sendJson(res, 201, Array.from({ length: count }, (_, i) => ({ id: `sbx_ts_fork_${i}`, name: `fork-${i}`, state: "running" })));
  }
  if (method === "POST" && parsed.pathname === "/v1/sandboxes/sbx_ts_1/ssh-token") {
    return sendJson(res, 201, {
      token: "sbssh_v1.ts.sig",
      expires_at: "2026-12-28T22:00:00Z",
      ssh_command: "ssh -o StrictHostKeyChecking=accept-new root@sbx_ts_1.node",
      connect_url: "wss://node-eu-1.internal:8080/v1/sandboxes/sbx_ts_1/terminal?token=sbssh_v1.ts.sig",
      ca_public_key: "ssh-ed25519 AAAATsCa smortbox-cloud-ca",
      signature: "sig",
      org_id: "org_1",
      sandbox_id: "sbx_ts_1",
      node_id: "node-eu-1",
      principal: body?.["principal"] ?? "root",
    });
  }
  if (method === "GET" && parsed.pathname === "/v1/orgs/org_1/audit-logs") {
    return sendJson(res, 200, {
      org_id: "org_1",
      audit_logs: [{ id: "aud_ts_1", org_id: "org_1", action: parsed.searchParams.get("action") ?? "key.created", actor: "usr_1", created_at: "2026-12-28T21:00:00Z" }],
    });
  }
  if (method === "POST" && parsed.pathname === "/mcp") {
    return sendJson(res, 200, {
      jsonrpc: "2.0",
      id: body?.["id"],
      result: { method: body?.["method"], params: body?.["params"] ?? {}, isError: false },
    });
  }

  // Runner endpoints
  if (method === "GET" && parsed.pathname === "/v1/harnesses") {
    return sendJson(res, 200, [{
      kind: "claude_code",
      display_name: "Claude Code",
      binary: "claude",
      default_model: "claude-sonnet-4-6",
      supports_resume: true,
      supports_streaming_json: true,
      auth_paths: [".claude/.credentials.json"],
      available: true,
    }]);
  }
  if (method === "POST" && parsed.pathname === "/v1/threads") {
    return sendJson(res, 201, {
      id: "thr_ts_1",
      title: body?.["title"] ?? "Mock",
      harness: body?.["harness"] ?? "mock",
      mode: body?.["mode"] ?? "local",
      model: "claude-sonnet-4-6",
      effort: body?.["effort"] ?? "medium",
      workspace_path: "/work",
      computer_access: "ask",
      is_side_chat: false,
      state: "idle",
    });
  }
  if (method === "GET" && parsed.pathname === "/v1/threads") {
    const items = [{
      id: "thr_ts_1",
      title: "Mock",
      harness: "mock",
      mode: "local",
      model: "mock-deterministic-v1",
      effort: "medium",
      workspace_path: "/work",
      computer_access: "ask",
      is_side_chat: false,
      archived: false,
      state: "idle",
    }];
    if (parsed.searchParams.get("include_side_chats") === "true") {
      items.push({ ...items[0]!, id: "side_ts_1", is_side_chat: true });
    }
    if (parsed.searchParams.get("include_archived") === "true") {
      items.push({ ...items[0]!, id: "thr_arch_ts", title: "Archived", archived: true });
    }
    return sendJson(res, 200, items);
  }
  if (method === "GET" && parsed.pathname === "/v1/threads/search") {
    const q = parsed.searchParams.get("q") ?? "";
    const includeArch = parsed.searchParams.get("include_archived") === "true";
    const limit = Number(parsed.searchParams.get("limit") ?? "25");
    const baseThread = {
      id: "thr_ts_1",
      title: `Match ${q}`,
      harness: "claude_code",
      mode: "worktree",
      model: "claude-sonnet-4-6",
      effort: "high",
      workspace_path: "/work",
      computer_access: "ask",
      is_side_chat: false,
      archived: false,
      state: "idle",
    };
    const hits = [
      {
        thread: baseThread,
        matched_fields: ["title", "events"],
        matching_events_count: 3,
        snippet: `Found ${q} in journal`,
      },
    ];
    if (includeArch) {
      hits.push({
        thread: { ...baseThread, id: "thr_arch_ts", title: `Archived ${q}`, archived: true },
        matched_fields: ["title"],
        matching_events_count: 0,
        snippet: "",
      });
    }
    return sendJson(res, 200, hits.slice(0, limit));
  }
  if (method === "GET" && parsed.pathname === "/v1/threads/thr_missing") {
    return sendJson(res, 404, { error: "not found: thread thr_missing", status: 404 });
  }
  if (method === "GET" && parsed.pathname === "/v1/threads/thr_ts_1") {
    return sendJson(res, 200, {
      id: "thr_ts_1",
      title: "Mock",
      harness: "claude_code",
      mode: "worktree",
      model: "claude-sonnet-4-6",
      effort: "high",
      workspace_path: "/work",
      computer_access: "ask",
      is_side_chat: false,
      archived: false,
      state: "idle",
    });
  }
  if (method === "PATCH" && parsed.pathname === "/v1/threads/thr_ts_1") {
    return sendJson(res, 200, {
      id: "thr_ts_1",
      title: body?.["title"] ?? "Mock",
      harness: "claude_code",
      mode: "worktree",
      model: body?.["model"] ?? "claude-sonnet-4-6",
      effort: body?.["effort"] ?? "high",
      workspace_path: "/work",
      computer_access: body?.["computer_access"] ?? "ask",
      is_side_chat: false,
      archived: body?.["archived"] ?? false,
      state: "idle",
    });
  }
  if (method === "GET" && parsed.pathname === "/v1/threads/thr_ts_1/export") {
    const fmt = parsed.searchParams.get("format") ?? "markdown";
    if (fmt === "json") {
      return sendJson(res, 200, {
        thread: {
          id: "thr_ts_1",
          title: "Mock",
          harness: "claude_code",
          mode: "worktree",
          model: "claude-sonnet-4-6",
          effort: "high",
          workspace_path: "/work",
          computer_access: "ask",
          is_side_chat: false,
          archived: false,
          state: "idle",
        },
        events: [{ seq: 1, thread_id: "thr_ts_1", kind: "user.prompt", payload_json: "{}" }],
        approvals: [],
        exported_at: "2026-12-29T00:00:00Z",
      });
    }
    return sendBytes(res, 200, "text/markdown; charset=utf-8", Buffer.from("# Mock (`thr_ts_1`)\n\n- Event 1\n", "utf8"));
  }
  if (method === "POST" && parsed.pathname === "/v1/threads/thr_ts_1/browse") {
    return sendJson(res, 200, {
      ok: true,
      op: body?.["op"],
      content_type: "text/markdown; charset=utf-8",
      content: `# Thread browse ${String(body?.["url"] ?? "")}`,
      base64: null,
      bytes_len: 30,
    });
  }
  if (method === "GET" && parsed.pathname === "/v1/threads/thr_ts_1/checkpoints") {
    const limit = Number(parsed.searchParams.get("limit") ?? "50");
    const cps = [
      { id: "chk_ts_1", thread_id: "thr_ts_1", label: "cp-one", kind: "workspace_bundle", ref_value: "{}", files_count: 5, created_at: "2026-12-29T00:00:00Z" },
      { id: "chk_ts_2", thread_id: "thr_ts_1", label: "cp-vm", kind: "vm_snapshot", ref_value: "snap_vm_ts", files_count: 0, created_at: "2026-12-29T00:01:00Z" },
    ];
    return sendJson(res, 200, { checkpoints: cps.slice(0, limit) });
  }
  if (method === "POST" && parsed.pathname === "/v1/threads/thr_ts_1/checkpoints") {
    return sendJson(res, 201, {
      id: "chk_ts_new",
      thread_id: "thr_ts_1",
      label: body?.["label"] ?? "Checkpoint auto",
      kind: "workspace_bundle",
      ref_value: "{}",
      files_count: 3,
      created_at: "2026-12-29T00:02:00Z",
    });
  }
  if (method === "POST" && parsed.pathname === "/v1/threads/thr_ts_1/checkpoints/chk_ts_1/restore") {
    return sendJson(res, 200, {
      restored: true,
      checkpoint: {
        id: "chk_ts_1",
        thread_id: "thr_ts_1",
        label: "cp-one",
        kind: "workspace_bundle",
        ref_value: "{}",
        files_count: 5,
        created_at: "2026-12-29T00:00:00Z",
      },
      files_restored: 5,
    });
  }
  if (method === "POST" && parsed.pathname === "/v1/threads/thr_ts_1/fork") {
    return sendJson(res, 201, {
      thread: {
        id: "thr_ts_fork_1",
        title: body?.["title"] ?? "Fork: Mock",
        harness: body?.["harness"] ?? "claude_code",
        mode: "worktree",
        model: "claude-sonnet-4-6",
        effort: "high",
        workspace_path: "/work/fork",
        computer_access: "ask",
        parent_thread_id: "thr_ts_1",
        is_side_chat: false,
        state: "idle",
      },
      copied_events: 4,
      forked_from: "thr_ts_1",
    });
  }
  if (method === "GET" && parsed.pathname === "/v1/threads/thr_ts_1/files") {
    return sendJson(res, 200, {
      path: parsed.searchParams.get("path") ?? ".",
      entries: [
        { name: "src", path: "src", is_dir: true, size: 0 },
        { name: "index.ts", path: "index.ts", is_dir: false, size: 128 },
      ],
    });
  }
  if (method === "GET" && parsed.pathname === "/v1/threads/thr_ts_1/files/content") {
    return sendJson(res, 200, {
      path: parsed.searchParams.get("path") ?? "",
      content: "export const ok = true;\n",
      base64: null,
      is_binary: false,
      bytes_len: 24,
    });
  }
  if (method === "POST" && parsed.pathname === "/v1/threads/thr_ts_1/prompts") {
    return sendJson(res, 200, {
      thread: { id: "thr_ts_1", title: "Mock", harness: "claude_code", mode: "worktree", model: "claude-sonnet-4-6", effort: "high", workspace_path: "/work", computer_access: "ask", is_side_chat: false, state: "idle" },
      events: [{ seq: 1, thread_id: "thr_ts_1", kind: "assistant.delta", payload_json: "{}" }],
      guard_blocked: false,
      guard_decision: null,
      interrupted: false,
    });
  }
  if (method === "POST" && parsed.pathname === "/v1/threads/thr_ts_1/exec") {
    return sendJson(res, 200, {
      command: body?.["command"],
      stdout: `exec:${body?.["command"]}\n`,
      stderr: "",
      exit_code: 0,
      guard_blocked: false,
    });
  }
  if (method === "GET" && parsed.pathname === "/v1/threads/thr_ts_1/approvals") {
    return sendJson(res, 200, {
      approvals: [{ id: "apr_ts_1", thread_id: "thr_ts_1", command: "git push --force", status: "pending" }],
    });
  }
  if (method === "POST" && parsed.pathname === "/v1/threads/thr_ts_1/approvals/apr_ts_1") {
    return sendJson(res, 200, {
      id: "apr_ts_1",
      decision: body?.["decision"],
      status: body?.["decision"] === "approve" ? "approved" : "denied",
    });
  }
  if (method === "GET" && parsed.pathname === "/v1/credentials") {
    return sendJson(res, 200, { credentials: [{ provider: "claude_code", label: "work", configured: true }] });
  }
  if (method === "POST" && parsed.pathname === "/v1/credentials") {
    return sendJson(res, 201, { provider: body?.["provider"], label: body?.["label"], configured: true });
  }
  if (method === "DELETE" && parsed.pathname === "/v1/credentials/claude_code") {
    return sendJson(res, 200, { deleted: true, provider: "claude_code" });
  }
  if (method === "GET" && parsed.pathname === "/v1/threads/thr_ts_1/events") {
    const afterSeq = Number(parsed.searchParams.get("after_seq") ?? "0");
    return sendJson(res, 200, {
      thread_id: "thr_ts_1",
      events: [{ seq: afterSeq + 1, thread_id: "thr_ts_1", kind: "turn.completed", payload_json: "{}" }],
    });
  }
  if (method === "POST" && parsed.pathname === "/v1/threads/thr_ts_1/interrupt") {
    return sendJson(res, 200, { id: "thr_ts_1", title: "Mock", harness: "claude_code", mode: "worktree", model: "claude-sonnet-4-6", effort: "high", workspace_path: "/work", computer_access: "ask", is_side_chat: false, state: "paused" });
  }
  if (method === "POST" && parsed.pathname === "/v1/threads/thr_ts_1/close") {
    return sendJson(res, 200, { id: "thr_ts_1", title: "Mock", harness: "claude_code", mode: "worktree", model: "claude-sonnet-4-6", effort: "high", workspace_path: "/work", computer_access: "ask", is_side_chat: false, state: "closed" });
  }
  if (method === "POST" && parsed.pathname === "/v1/threads/thr_ts_1/teleport") {
    const baseThread = { id: "thr_ts_1", title: "Mock", harness: "claude_code", mode: "worktree", model: "claude-sonnet-4-6", effort: "high", workspace_path: "/work", computer_access: "ask", is_side_chat: false, state: "teleported" };
    return sendJson(res, 200, {
      bundle: { version: 1, thread: baseThread, events: [] },
      target_thread: { ...baseThread, id: "thr_cloud_ts", mode: body?.["target_mode"] ?? "cloud", state: "idle" },
    });
  }
  if (method === "POST" && parsed.pathname === "/v1/threads/import") {
    return sendJson(res, 201, { id: "thr_imported_ts", title: "Mock", harness: "claude_code", mode: body?.["target_mode"] ?? "local", model: "claude-sonnet-4-6", effort: "high", workspace_path: "/work", computer_access: "ask", is_side_chat: false, state: "idle" });
  }
  if (method === "POST" && parsed.pathname === "/v1/threads/thr_ts_1/side-chat") {
    return sendJson(res, 201, {
      thread: { id: "side_ts_1", title: "Side", harness: "claude_code", mode: "worktree", model: "claude-sonnet-4-6", effort: "high", workspace_path: "/work", computer_access: "ask", parent_thread_id: "thr_ts_1", is_side_chat: true, state: "idle" },
      forked_events_count: 2,
      prompt_result: null,
    });
  }
  if (method === "POST" && parsed.pathname === "/v1/swarms") {
    const targets = (body?.["targets"] as { harness: string; mode?: string }[]) ?? [];
    return sendJson(res, 201, {
      swarm_id: "swarm_ts_1",
      name: body?.["name"] ?? "Zerg",
      prompt: body?.["prompt"],
      results: targets.map((t, i) => ({
        harness: t.harness,
        mode: t.mode ?? "local",
        thread: { id: `thr_w_${i}`, title: "Worker", harness: t.harness, mode: t.mode ?? "local", model: "mock", effort: "medium", workspace_path: "/work", computer_access: "ask", is_side_chat: false, state: "idle" },
        events_count: 4,
        guard_blocked: false,
      })),
    });
  }
  if (method === "GET" && parsed.pathname === "/v1/threads/thr_ts_1/diff") {
    return sendJson(res, 200, {
      branch: "smortbox/thr-ts-1",
      head: "111222",
      clean: false,
      files: [{ path: "a.txt", status: "M", additions: 1, deletions: 0 }],
      unified_diff: "+line\n",
    });
  }
  if (method === "POST" && parsed.pathname === "/v1/threads/thr_ts_1/commit") {
    return sendJson(res, 200, {
      commit_sha: "333444",
      branch: "smortbox/thr-ts-1",
      message: body?.["message"],
      public_key_fingerprint: "SHA256:tsfp",
    });
  }
  if (method === "POST" && parsed.pathname === "/v1/threads/thr_ts_1/prepare-sleep") {
    return sendJson(res, 200, {
      thread_id: "thr_ts_1",
      state: "paused",
      wiped_files: [".codex/auth.json"],
      wiped_count: 1,
      paused_at: "2026-12-28T21:10:00Z",
    });
  }
  if (method === "GET" && parsed.pathname === "/v1/environments") {
    return sendJson(res, 200, [{ name: "Work", description: "Prod", default_computer_access: "read", default_mode: "cloud", env_vars: { SECRET: "***REDACTED***" } }]);
  }
  if (method === "POST" && parsed.pathname === "/v1/environments") {
    return sendJson(res, 201, { name: body?.["name"], description: body?.["description"] ?? "", default_computer_access: "read", default_mode: "cloud", env_vars: { SECRET: "***REDACTED***" } });
  }
  if (method === "GET" && parsed.pathname === "/v1/automations") {
    return sendJson(res, 200, [{ id: "auto_ts_1", name: "Nightly", harness: "mock", mode: "local", model: "mock", effort: "medium", prompt: "Audit", workspace_path: "/work", computer_access: "read", interval_seconds: 86400, enabled: true, run_count: 0 }]);
  }
  if (method === "POST" && parsed.pathname === "/v1/automations") {
    return sendJson(res, 201, { id: "auto_ts_1", name: body?.["name"], harness: "mock", mode: "local", model: "mock", effort: "medium", prompt: body?.["prompt"], workspace_path: "/work", computer_access: "read", interval_seconds: 86400, enabled: true, run_count: 0 });
  }
  if (method === "POST" && parsed.pathname === "/v1/automations/auto_ts_1/run") {
    return sendJson(res, 200, {
      automation: { id: "auto_ts_1", name: "Nightly", harness: "mock", mode: "local", model: "mock", effort: "medium", prompt: "Audit", workspace_path: "/work", computer_access: "read", interval_seconds: 86400, enabled: true, run_count: 1 },
      thread: { id: "thr_auto_ts", title: "Automation", harness: "mock", mode: "local", model: "mock", effort: "medium", workspace_path: "/work", computer_access: "read", is_side_chat: false, state: "idle" },
      events: [{ seq: 1, thread_id: "thr_auto_ts", kind: "turn.completed", payload_json: "{}" }],
    });
  }
  if (method === "GET" && parsed.pathname === "/v1/automations/auto_ts_1/runs") {
    const limit = Number(parsed.searchParams.get("limit") ?? "50");
    const runs = [
      {
        id: "arun_ts_1",
        automation_id: "auto_ts_1",
        thread_id: "thr_auto_ts",
        trigger: "manual",
        status: "ok",
        error: null,
        started_at: "2026-12-29T00:00:00Z",
        finished_at: "2026-12-29T00:00:04Z",
      },
      {
        id: "arun_ts_2",
        automation_id: "auto_ts_1",
        thread_id: null,
        trigger: "scheduled",
        status: "failed",
        error: "timeout",
        started_at: "2026-12-29T01:00:00Z",
        finished_at: "2026-12-29T01:00:05Z",
      },
    ];
    return sendJson(res, 200, runs.slice(0, limit));
  }
  if (method === "POST" && parsed.pathname === "/v1/guard/check") {
    const blocked = String(body?.["command"] ?? "").includes("rm -rf /");
    return sendJson(res, 200, {
      verdict: blocked ? "block" : "allow",
      reason: blocked ? "catastrophic_rm" : "safe",
      matched_rule: blocked ? "catastrophic_rm" : null,
      computer_access: body?.["computer_access"] ?? "ask",
    });
  }
  if (method === "GET" && parsed.pathname === "/v1/git/public-key") {
    return sendJson(res, 200, { algorithm: "ssh-ed25519", public_key: "ssh-ed25519 AAAATsMock smortbox-runner@host", fingerprint: "SHA256:tsfp" });
  }
  if (method === "POST" && parsed.pathname === "/v1/git/sign") {
    return sendJson(res, 200, {
      signature: "-----BEGIN SSH SIGNATURE-----\nTSMOCK\n-----END SSH SIGNATURE-----\n",
      raw_signature_base64: "VFNNT0NL",
      public_key: "ssh-ed25519 AAAATsMock smortbox-runner@host",
      fingerprint: "SHA256:tsfp",
      namespace: body?.["namespace"] ?? "git",
    });
  }
  if (method === "POST" && parsed.pathname === "/v1/git/verify") {
    return sendJson(res, 200, { valid: !String(body?.["payload"] ?? "").includes("tampered"), fingerprint: "SHA256:tsfp" });
  }

  sendJson(res, 404, { error: { code: "not_found", message: `unhandled ${method} ${parsed.pathname}` } });
});

let baseUrl = "";

before(async () => {
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  const addr = server.address() as AddressInfo;
  baseUrl = `http://127.0.0.1:${addr.port}`;
});

after(async () => {
  await new Promise<void>((resolve) => server.close(() => resolve()));
});

test("HTTPS enforcement, hidden credentials, and no-redirect safety", async () => {
  assert.throws(() => new CloudClient({ url: "http://api.smortbox.dev", apiKey: "sbk_valid" }), /https:\/\//);
  assert.throws(() => new RunnerClient({ url: "http://runner.smortbox.dev", apiKey: "sbk_valid" }), /https:\/\//);

  const cloud = new CloudClient({ url: "https://api.smortbox.dev", apiKey: "sbk_hidden_key_999" });
  const runner = new RunnerClient({ url: "https://runner.smortbox.dev", apiKey: "sbk_hidden_key_999" });
  assert.ok(!inspect(cloud, { showHidden: true, depth: 5 }).includes("sbk_hidden_key_999"));
  assert.ok(!inspect(runner, { showHidden: true, depth: 5 }).includes("sbk_hidden_key_999"));

  await assert.rejects(
    new CloudClient({ url: baseUrl, apiKey: "sbk_valid" }).request("GET", "/v1/redirect"),
    (err: unknown) => err instanceof CloudError && err.status === 307,
  );
  await assert.rejects(
    new RunnerClient({ url: baseUrl, apiKey: "sbk_valid" }).request("GET", "/v1/redirect"),
    (err: unknown) => err instanceof RunnerError && err.status === 307,
  );
});

test("CloudClient end-to-end API, auth headers, and structured errors", async () => {
  const anon = new CloudClient({ url: baseUrl, apiKey: "" });
  assert.equal((await anon.healthz()).status, "ok");

  const signup = await anon.signup({ email: "alice@example.com", name: "Alice", org_slug: "acme", plan: "pro" });
  assert.equal(signup.api_key, "sbk_signup_key");

  // Auth header modes
  const bearerOnly = new CloudClient({ url: baseUrl, apiKey: "sbk_valid", authHeader: "bearer" });
  await bearerOnly.usage();
  const lastBearer = calls.at(-1);
  assert.equal(lastBearer?.headers["authorization"], "Bearer sbk_valid");
  assert.equal(lastBearer?.headers["x-api-key"], undefined);

  const keyOnly = new CloudClient({ url: baseUrl, apiKey: "sbk_valid", authHeader: "x-api-key" });
  await keyOnly.usage();
  const lastKey = calls.at(-1);
  assert.equal(lastKey?.headers["x-api-key"], "sbk_valid");
  assert.equal(lastKey?.headers["authorization"], undefined);

  // Error parsing (401 + retryable 503)
  await assert.rejects(
    new CloudClient({ url: baseUrl, apiKey: "sbk_wrong" }).usage(),
    (err: unknown) => err instanceof CloudError && err instanceof SmortboxError && err.status === 401 && err.code === "unauthorized",
  );
  const cloud = new CloudClient({ url: baseUrl, apiKey: "sbk_valid", nodeToken: "node_secret" });
  await assert.rejects(
    cloud.schedule({ cpus: 128 }),
    (err: unknown) => err instanceof CloudError && err.status === 503 && err.code === "no_capacity" && err.retryable,
  );

  // Full CloudClient surface
  assert.equal((await cloud.orgs())[0]?.slug, "acme");
  const key = await cloud.createKey({ name: "ci", scopes: ["billing:read"], expires_in_seconds: 3600 });
  assert.equal(key.key.id, "key_2");
  assert.equal((await cloud.keys()).length, 1);
  assert.equal((await cloud.revokeKey("key_2")).revoked, true);

  const reg = await anon.agentRegister("codex-worker", ["billing:read"]);
  assert.equal(reg.code, "WXYZ-1234");
  const claimed = await cloud.agentClaim({ code: reg.code, decision: "approve", scopes: ["billing:read"] });
  assert.equal(claimed.status, "approved");
  const polled = await anon.agentPoll(reg.poll_token);
  assert.equal(polled.api_key, "sbk_agent_key");

  const sec = await cloud.setSecret("org_1", { name: "OPENAI_API_KEY", value: "sk-live", allowed_hosts: ["api.openai.com"] });
  assert.equal(sec.placeholder, "sbsec_opaque_1");
  assert.equal((await cloud.secrets("org_1"))[0]?.name, "OPENAI_API_KEY");
  assert.equal((await cloud.deleteSecret("org_1", "OPENAI_API_KEY")).deleted, true);

  const node = await cloud.registerNode({
    id: "node-eu-1",
    region: "eu-central-1",
    url: "https://node-eu-1.internal:8080",
    total_cpus: 32,
    total_memory_mb: 65536,
    total_disk_gb: 500,
  });
  assert.equal(node.id, "node-eu-1");
  assert.equal((await cloud.heartbeat("node-eu-1", { used_cpus: 4, status: "online" })).used_cpus, 4);
  assert.equal((await cloud.nodes({ region: "eu-central-1" }))[0]?.id, "node-eu-1");

  const placed = await cloud.schedule({ name: "ts-box", region: "eu-central-1", cpus: 2, memory_mb: 2048, disk_gb: 10 });
  assert.equal(placed.sandbox_id, "sbx_ts_1");
  assert.equal((await cloud.usage()).credit_balance_usd, 30);
  assert.equal((await cloud.addCredits({ amount_usd: 10, description: "Top-up" })).balance_usd, 40);
  assert.equal((await cloud.meter({ org_id: "org_1", sandbox_id: "sbx_ts_1", cpus: 2, memory_mb: 2048, disk_gb: 10, duration_secs: 60 })).breakdown.total_microdollars, 2160);

  const wh = await cloud.createWebhook("org_1", "https://hooks.example.com", ["sandbox.created"]);
  assert.equal(wh.signing_secret, "whsec_ts_secret");
  assert.equal((await cloud.webhooks("org_1"))[0]?.id, "wh_1");
  const deliveries = await cloud.webhookDeliveries("org_1", "wh_1", { limit: 10 });
  assert.equal(deliveries[0]?.id, "del_ts_1");
  assert.equal(deliveries[0]?.ok, true);

  // Wave 3: members, snapshots, direct gateway sandbox helpers
  assert.equal((await cloud.members("org_1"))[0]?.role, "owner");
  const member = await cloud.upsertMember("org_1", { role: "admin", email: "bob@example.com", name: "Bob" });
  assert.equal(member.role, "admin");

  assert.equal((await cloud.snapshots())[0]?.id, "snap_ts_1");
  const importedSnap = await cloud.importSnapshot("ghcr.io/smolboon/dev:latest", { name: "dev-base", region: "eu-central-1" });
  assert.equal(importedSnap.id, "snap_ts_2");
  const deletedSnap = await cloud.deleteSnapshot("snap_ts_1");
  assert.equal(deletedSnap["deleted"], true);
  assert.equal(deletedSnap["confirmed"], "snap_ts_1");

  const gwSbx = await cloud.createSandbox({ name: "gw-ts", image: "agent-browser", cpus: 2, memory_mb: 2048, idempotencyKey: "idem-ts-1" });
  assert.equal(gwSbx.id, "sbx_gw_ts");
  assert.equal((await cloud.sandboxes())[0]?.id, "sbx_gw_ts");
  assert.equal((await cloud.getSandbox("sbx_gw_ts")).state, "running");
  const gwExec = await cloud.execSandbox("sbx_gw_ts", "uname -a", { cwd: "/work" });
  assert.equal(gwExec.exit_code, 0);
  assert.match(gwExec.stdout, /uname -a/);
  const gwForks = await cloud.forkSandbox("sbx_gw_ts", { count: 2, name: "fork" });
  assert.deepEqual(gwForks.map((f) => f.id), ["sbx_ts_fork_0", "sbx_ts_fork_1"]);
  const gwDeleted = await cloud.deleteSandbox("sbx_gw_ts");
  assert.equal(gwDeleted["deleted"], true);
  assert.equal(gwDeleted["confirmed"], "sbx_gw_ts");

  const ssh = await cloud.sshToken("sbx_ts_1", { ttl_seconds: 300, principal: "sandbox" });
  assert.equal(ssh.token, "sbssh_v1.ts.sig");
  assert.equal(ssh.principal, "sandbox");

  assert.equal((await cloud.auditLogs("org_1", { action: "key.created", limit: 5 }))[0]?.id, "aud_ts_1");

  const mcp = await cloud.mcpCall("tools/call", { name: "get_usage", arguments: {} });
  assert.equal(mcp.result?.["method"], "tools/call");
});

test("RunnerClient end-to-end API and error handling", async () => {
  const runner = new RunnerClient({ url: baseUrl, apiKey: "sbk_valid" });

  assert.equal((await runner.harnesses())[0]?.kind, "claude_code");

  const thread = await runner.createThread({ title: "Refactor", harness: "claude_code", mode: "worktree", effort: "high" });
  assert.equal(thread.id, "thr_ts_1");
  assert.equal((await runner.threads()).length, 1);
  assert.equal((await runner.threads({ includeSideChats: true })).length, 2);
  assert.equal((await runner.getThread("thr_ts_1")).state, "idle");

  await assert.rejects(
    runner.getThread("thr_missing"),
    (err: unknown) => err instanceof RunnerError && err instanceof SmortboxError && err.status === 404,
  );

  const turn = await runner.sendPrompt("thr_ts_1", "Inspect repo", { model: "claude-sonnet-4-6", effort: "high" });
  assert.equal(turn.guard_blocked, false);
  assert.equal((await runner.events("thr_ts_1", { afterSeq: 1 }))[0]?.seq, 2);
  assert.equal((await runner.interrupt("thr_ts_1")).state, "paused");

  const tp = await runner.teleport("thr_ts_1", { target_mode: "cloud", target_sandbox_id: "sbx_ts_1" });
  assert.equal(tp.target_thread?.id, "thr_cloud_ts");
  assert.equal((await runner.importBundle(tp.bundle, { target_mode: "local" })).id, "thr_imported_ts");

  const side = await runner.sideChat("thr_ts_1", { title: "Audit", prompt: "Check locks", up_to_seq: 1 });
  assert.equal(side.thread.is_side_chat, true);

  const swarm = await runner.spawnSwarm({
    name: "Zerg",
    prompt: "Audit auth",
    targets: [
      { harness: "claude_code", mode: "worktree" },
      { harness: "codex", mode: "worktree" },
    ],
  });
  assert.equal(swarm.results.length, 2);

  assert.equal((await runner.diff("thr_ts_1")).clean, false);
  const commit = await runner.commit("thr_ts_1", { message: "feat: add sdk", allow_empty: false });
  assert.equal(commit.commit_sha, "333444");
  assert.equal(commit.public_key_fingerprint, "SHA256:tsfp");

  assert.equal((await runner.prepareSleep("thr_ts_1", { authDir: "/tmp/auth" })).wiped_count, 1);
  assert.equal((await runner.closeThread("thr_ts_1", { keepWorktree: true })).state, "closed");

  const env = await runner.upsertEnvironment({ name: "Work", description: "Prod", default_mode: "cloud", env_vars: { SECRET: "val" } });
  assert.equal(env.env_vars["SECRET"], "***REDACTED***");
  assert.equal((await runner.environments())[0]?.name, "Work");

  const auto = await runner.createAutomation({ name: "Nightly", prompt: "Run audit", harness: "mock", interval_seconds: 86400 });
  assert.equal(auto.id, "auto_ts_1");
  assert.equal((await runner.automations()).length, 1);
  assert.equal((await runner.runAutomation("auto_ts_1")).automation.run_count, 1);

  assert.equal((await runner.guardCheck("rm -rf /", "full")).verdict, "block");
  assert.equal((await runner.guardCheck("git status", "ask")).verdict, "allow");

  const pk = await runner.gitPublicKey();
  assert.equal(pk.algorithm, "ssh-ed25519");
  const signed = await runner.gitSign("commit payload", "git");
  assert.match(signed.signature, /BEGIN SSH SIGNATURE/);
  assert.equal((await runner.gitVerify("commit payload", signed.signature, { publicKey: pk.public_key })).valid, true);
  assert.equal((await runner.gitVerify("tampered payload", signed.signature)).valid, false);

  // Wave 3: thread exec, approvals, and BYOS credentials
  const execOut = await runner.exec("thr_ts_1", "npm test", { workdir: "/work" });
  assert.equal(execOut.exit_code, 0);
  assert.match(execOut.stdout, /npm test/);

  const approvals = await runner.approvals("thr_ts_1");
  assert.equal(approvals[0]?.id, "apr_ts_1");
  const resolved = await runner.resolveApproval("thr_ts_1", "apr_ts_1", "approve");
  assert.equal(resolved.status, "approved");

  const cred = await runner.setCredential("claude_code", { oauth_token: "tok_ts_1" }, { label: "work" });
  assert.equal(cred.provider, "claude_code");
  assert.equal((await runner.credentials())[0]?.provider, "claude_code");
  assert.equal((await runner.deleteCredential("claude_code")).deleted, true);
});

test("Wave 4 Blood Browser methods on CloudClient and Sandbox", async () => {
  const cloud = new CloudClient({ url: baseUrl, apiKey: "sbk_valid" });

  const health = await cloud.browserHealth();
  assert.equal(health.status, "ok");
  assert.equal(health.pool_healthy, true);

  const rendered = await cloud.browserRender(["markdown", "html"], {
    url: "https://example.com",
    session: "ts-sess",
    dark: true,
  });
  assert.deepEqual(rendered["outputs"], ["markdown", "html"]);
  assert.equal(rendered["session"], "ts-sess");

  assert.equal(await cloud.browserMarkdown("https://example.com", { main_only: true }), "# TS Example\n");
  const mdEnv = (await cloud.browserMarkdown({ url: "https://example.com", json_envelope: true })) as Record<string, unknown>;
  assert.equal(mdEnv["content"], "# TS Example\n");

  const png = await cloud.browserScreenshot("https://example.com", { width: 1280, height: 720, full_page: true });
  assert.ok(png instanceof Uint8Array);
  assert.equal(png[0], 0x89);
  assert.equal(png[1], 0x50);
  const pngJson = (await cloud.browserScreenshot("https://example.com", { width: 640, json_envelope: true })) as Record<string, unknown>;
  assert.equal(pngJson["width"], 640);

  assert.equal(await cloud.browserHtml("https://example.com"), "<h1>TS Example</h1>");
  assert.equal(await cloud.browserText("https://example.com"), "TS Example");

  const links = await cloud.browserLinks("https://example.com");
  assert.ok(Array.isArray(links));
  assert.equal(links[0]?.url, "https://example.com/ts");

  assert.equal((await cloud.browserMetadata("https://example.com"))["title"], "TS Example");
  assert.equal(await cloud.browserTables("https://example.com", { format: "csv" }), "k,v\nx,1\n");

  const extracted = await cloud.browserExtract({ title: "h1" }, { url: "https://example.com" });
  assert.deepEqual(extracted["spec"], { title: "h1" });

  const evaluated = (await cloud.browserEvaluate("document.title", {
    url: "https://example.com",
    actions: [{ type: "click", selector: "a" }],
  })) as Record<string, unknown>;
  assert.equal(evaluated["result"], "eval:document.title");
  assert.equal(evaluated["actions_count"], 1);

  const pdf = await cloud.browserPdf("https://example.com", { paper: "A4", landscape: true });
  assert.ok(pdf instanceof Uint8Array);
  assert.ok(new TextDecoder().decode(pdf).startsWith("%PDF-1.4"));
  const pdfJson = (await cloud.browserPdf({ url: "https://example.com", json_envelope: true })) as Record<string, unknown>;
  assert.equal(pdfJson["content_type"], "application/pdf");

  // Per-sandbox isolated Blood Browser methods on CloudClient
  const started = await cloud.sandboxBrowserStart("sbx_gw_ts", { modes: ["api", "cdp"] });
  assert.equal(started.running, true);
  assert.deepEqual(started.modes, ["api", "cdp"]);
  assert.equal((await cloud.sandboxBrowserStatus("sbx_gw_ts")).cdp_port, 9222);
  const sbxShot = await cloud.sandboxBrowserOp<Uint8Array>("sbx_gw_ts", "screenshot", { url: "https://example.com" });
  assert.ok(sbxShot instanceof Uint8Array);
  assert.equal(sbxShot[0], 0x89);
  assert.equal((await cloud.sandboxBrowserStop("sbx_gw_ts")).running, false);

  const cdp = await cloud.sandboxCdpToken("sbx_ts_1", { ttl_seconds: 600 });
  assert.equal(cdp.token, "sbcdp_v1.ts.sig");
  assert.equal(cdp.sandbox_id, "sbx_ts_1");
  const verified1 = await cloud.verifyCdpToken(cdp.token, {
    expected_org_id: "org_1",
    expected_sandbox_id: "sbx_ts_1",
    expected_node_id: "node-eu-1",
  });
  assert.equal(verified1.valid, true);
  const verified2 = await cloud.verifyCdpToken({ token: "sbcdp_v1.bad.sig" });
  assert.equal(verified2.valid, false);

  // Sandbox class Blood Browser methods (sdk/typescript/src/index.ts)
  const sbx = await new Smortbox({ url: baseUrl, apiKey: "sbk_valid" }).get("sbx_gw_ts");
  assert.equal((await sbx.browserStart({ modes: ["cdp"] })).running, true);
  assert.equal((await sbx.browserStatus()).healthy, true);
  assert.equal(await sbx.browserMarkdown("https://example.com"), "# TS Example\n");
  const sbxPng = await sbx.browserScreenshot("https://example.com", { full_page: true });
  assert.ok(sbxPng instanceof Uint8Array);
  assert.equal(sbxPng[0], 0x89);
  assert.equal((await sbx.browserExtract({ title: "h1" }, { url: "https://example.com" }))["sandbox_id"], "sbx_gw_ts");
  const sbxEval = (await sbx.browserEvaluate("2+2", { url: "https://example.com" })) as Record<string, unknown>;
  assert.equal(sbxEval["result"], "eval:2+2");
  assert.equal((await sbx.browserRender(["markdown", "html"], { url: "https://example.com" }))["sandbox_id"], "sbx_gw_ts");
  const sbxPdf = await sbx.browserPdf("https://example.com", { paper: "Letter" });
  assert.ok(sbxPdf instanceof Uint8Array);
  assert.ok(new TextDecoder().decode(sbxPdf).startsWith("%PDF-1.4"));
  assert.equal((await sbx.browserStop()).running, false);
});

test("Wave 5 CloudClient & RunnerClient extensions and index.ts re-exports", async () => {
  assert.equal(SmortboxCloud, CloudClient);
  assert.equal(SmortboxRunner, RunnerClient);

  // --- CloudClient.metrics ---
  const cloud = new CloudClient({ url: baseUrl, apiKey: "sbk_valid" });
  const prom = await cloud.metrics();
  assert.match(prom, /smortbox_cloud_orgs_total 5/);
  assert.equal(calls.at(-1)?.pathname, "/metrics");
  assert.equal(calls.at(-1)?.headers["x-api-key"], "sbk_valid");

  const anon = new CloudClient({ url: baseUrl, apiKey: "" });
  const promNode = await anon.metrics("node_secret");
  assert.match(promNode, /smortbox_cloud_requests_total 99/);
  assert.equal(calls.at(-1)?.headers["x-node-token"], "node_secret");
  assert.equal(calls.at(-1)?.headers["x-api-key"], undefined);
  assert.equal(calls.at(-1)?.headers["authorization"], undefined);

  await assert.rejects(
    anon.metrics(),
    (err: unknown) => err instanceof CloudError && err.status === 401,
  );

  // --- CloudClient.cdpDiscovery ---
  const version: CdpVersionInfo = await cloud.cdpDiscovery("sbx_gw_ts");
  assert.equal(version.Browser, "BloodBrowser/0.2.0");
  assert.equal(calls.at(-1)?.pathname, "/v1/sandboxes/sbx_gw_ts/browser/cdp/json/version");

  const targets: CdpTargetInfo[] = await anon.cdpDiscovery("sbx_gw_ts", {
    listTargets: true,
    cdpToken: "sbcdp_v1.ts.sig",
  });
  assert.equal(targets[0]?.id, "page_ts_1");
  assert.equal(calls.at(-1)?.pathname, "/v1/sandboxes/sbx_gw_ts/browser/cdp/json/list");
  assert.equal(calls.at(-1)?.headers["x-cdp-token"], "sbcdp_v1.ts.sig");
  assert.equal(calls.at(-1)?.headers["x-api-key"], undefined);

  // --- WebSocket URL helpers ---
  const localCloud = new CloudClient({ url: "http://127.0.0.1:8090/", apiKey: "sbk_a+b/c=1" });
  assert.equal(
    localCloud.terminalWsUrl("sbx_1"),
    "ws://127.0.0.1:8090/v1/sandboxes/sbx_1/terminal",
  );
  assert.equal(
    localCloud.terminalWsUrl("sbx_1", { includeToken: true }),
    "ws://127.0.0.1:8090/v1/sandboxes/sbx_1/terminal?token=sbk_a%2Bb%2Fc%3D1",
  );
  assert.equal(
    localCloud.cdpWsUrl("sbx_1"),
    "ws://127.0.0.1:8090/v1/sandboxes/sbx_1/browser/cdp",
  );
  assert.equal(
    localCloud.cdpWsUrl("sbx_1", "sbcdp_v1.x+y/z=2"),
    "ws://127.0.0.1:8090/v1/sandboxes/sbx_1/browser/cdp?token=sbcdp_v1.x%2By%2Fz%3D2",
  );

  const tlsCloud = new CloudClient({ url: "https://api.smortbox.dev/", apiKey: "sbk_tls" });
  assert.equal(
    tlsCloud.terminalWsUrl("sbx/2", { includeToken: true }),
    "wss://api.smortbox.dev/v1/sandboxes/sbx%2F2/terminal?token=sbk_tls",
  );
  assert.equal(
    tlsCloud.cdpWsUrl("sbx/2", { token: "tok 1" }),
    "wss://api.smortbox.dev/v1/sandboxes/sbx%2F2/browser/cdp?token=tok%201",
  );

  // --- RunnerClient Wave 5 methods ---
  const runner = new RunnerClient({ url: baseUrl, apiKey: "sbk_valid" });

  const browsed: ThreadBrowseResponse = await runner.browse("thr_ts_1", {
    op: "markdown",
    url: "https://example.com",
    selector: "article",
    script: undefined,
  });
  assert.equal(browsed.ok, true);
  assert.equal(browsed.op, "markdown");
  assert.deepEqual(calls.at(-1)?.body, { op: "markdown", url: "https://example.com", selector: "article" });

  assert.equal((await runner.listThreads()).length, 1);
  assert.equal((await runner.listThreads({ includeArchived: true })).length, 2);
  assert.equal((await runner.listThreads({ includeSideChats: true, includeArchived: true })).length, 3);
  assert.equal(calls.at(-1)?.searchParams.get("include_side_chats"), "true");
  assert.equal(calls.at(-1)?.searchParams.get("include_archived"), "true");

  const updated = await runner.updateThread("thr_ts_1", {
    title: "Updated TS",
    effort: "max",
    computer_access: "full",
    archived: true,
    model: undefined,
  });
  assert.equal(updated.title, "Updated TS");
  assert.equal(updated.effort, "max");
  assert.equal(updated.archived, true);
  assert.equal(calls.at(-1)?.method, "PATCH");
  assert.deepEqual(calls.at(-1)?.body, {
    title: "Updated TS",
    effort: "max",
    computer_access: "full",
    archived: true,
  });

  const unarchived = await runner.updateThread("thr_ts_1", { archived: false });
  assert.equal(unarchived.archived, false);
  assert.deepEqual(calls.at(-1)?.body, { archived: false });

  const hits: ThreadSearchHit[] = await runner.searchThreads("race", { includeArchived: true, limit: 10 });
  assert.equal(hits.length, 2);
  assert.equal(hits[0]?.thread.id, "thr_ts_1");
  assert.equal(calls.at(-1)?.pathname, "/v1/threads/search");
  assert.equal(calls.at(-1)?.searchParams.get("q"), "race");
  assert.equal(calls.at(-1)?.searchParams.get("include_archived"), "true");
  assert.equal(calls.at(-1)?.searchParams.get("limit"), "10");

  const mdExport: string = await runner.exportThread("thr_ts_1");
  assert.match(mdExport, /# Mock/);
  assert.equal(calls.at(-1)?.searchParams.get("format"), "markdown");

  const jsonExport: ThreadExportJson = await runner.exportThread("thr_ts_1", "json");
  assert.equal(jsonExport.thread.id, "thr_ts_1");
  assert.equal(jsonExport.events.length, 1);
  assert.equal(calls.at(-1)?.searchParams.get("format"), "json");

  const runs: AutomationRunRecord[] = await runner.automationRuns("auto_ts_1", 1);
  assert.equal(runs.length, 1);
  assert.equal(runs[0]?.id, "arun_ts_1");
  assert.equal(calls.at(-1)?.pathname, "/v1/automations/auto_ts_1/runs");
  assert.equal(calls.at(-1)?.searchParams.get("limit"), "1");
});

test("Wave 6 Sandbox, CloudClient, and RunnerClient extensions", async () => {
  // --- Sandbox Wave 6: stats, archiveUpload (tar & JSON), archiveDownload (tar & JSON) ---
  const sbx = await new Smortbox({ url: baseUrl, apiKey: "sbk_valid" }).get("sbx_gw_ts");

  const stats: SandboxStats = await sbx.stats();
  assert.equal(stats.id, "sbx_gw_ts");
  assert.equal(stats.processes_count, 3);
  assert.equal(stats.guest?.reachable, true);
  assert.equal(calls.at(-1)?.pathname, "/v1/sandboxes/sbx_gw_ts/stats");

  const tarBytes = new Uint8Array(512);
  tarBytes.set(Buffer.from("USTAR_TS_UPLOAD"), 0);
  const upTar: ArchiveUploadResult = await sbx.archiveUpload(tarBytes, { path: "/work/app" });
  assert.equal(upTar.path, "/work/app");
  assert.equal(upTar.bytes_written, 512);
  assert.equal(calls.at(-1)?.headers["content-type"], "application/x-tar");
  assert.equal(calls.at(-1)?.searchParams.get("path"), "/work/app");

  const upList = await sbx.archiveUpload([{ path: "hello.txt", content: "hello" }], { path: "/workspace" });
  assert.equal(upList.files_written, 1);
  assert.equal(upList.bytes_written, 5);
  assert.equal(calls.at(-1)?.headers["content-type"], "application/json");
  assert.deepEqual(calls.at(-1)?.body, { files: [{ path: "hello.txt", content_base64: "aGVsbG8=" }] });

  const upRec = await sbx.archiveUpload({ "notes.txt": "hi" });
  assert.equal(upRec.files_written, 1);
  assert.deepEqual(calls.at(-1)?.body, { files: [{ path: "notes.txt", content_base64: "aGk=" }] });

  const dlTar: Uint8Array = await sbx.archiveDownload({ path: "/workspace", format: "tar" });
  assert.ok(dlTar instanceof Uint8Array);
  assert.ok(new TextDecoder().decode(dlTar).startsWith("USTAR_TS_MOCK"));
  assert.equal(calls.at(-1)?.searchParams.get("format"), "tar");

  const dlJson: ArchiveDownloadJson = await sbx.archiveDownload({ path: "/workspace", format: "json" });
  assert.equal(dlJson.files[0]?.path, "hello.txt");
  assert.equal(calls.at(-1)?.searchParams.get("format"), "json");

  // --- CloudClient Wave 6: templates CRUD, updateNode, rotateKey, usageExport, sandbox stats/archive ---
  const cloud = new CloudClient({ url: baseUrl, apiKey: "sbk_valid", nodeToken: "node_secret" });

  const templates: SandboxTemplate[] = await cloud.templates();
  assert.equal(templates[0]?.id, "tpl_ts_1");

  const createdTpl = await cloud.createTemplate({
    name: "ts-web",
    image: "agent-browser",
    cpus: 4,
    memory_mb: 4096,
    blood_browser: true,
    default_ports: [8080],
  });
  assert.equal(createdTpl.id, "tpl_ts_2");
  assert.equal(createdTpl.blood_browser, true);

  assert.equal((await cloud.getTemplate("tpl_ts_1")).name, "node-ci");
  const patchedTpl = await cloud.updateTemplate("tpl_ts_1", { cpus: 8, image: null });
  assert.equal(patchedTpl.cpus, 8);
  assert.equal(patchedTpl.image, null);
  assert.equal(calls.at(-1)?.method, "PATCH");
  assert.equal(calls.at(-1)?.body?.["image"], null);

  assert.equal((await cloud.deleteTemplate("tpl_ts_1")).deleted, true);

  const drained = await cloud.updateNode("node-eu-1", {
    status: "draining",
    region: "eu-west-1",
    gpu_available: true,
    tags: ["canary"],
  });
  assert.equal(drained.status, "draining");
  assert.equal(drained.region, "eu-west-1");
  assert.equal(drained.gpu_available, true);
  assert.equal(calls.at(-1)?.method, "PATCH");

  const anon = new CloudClient({ url: baseUrl, apiKey: "" });
  const healthyNode = await anon.updateNode("node-eu-1", { status: "healthy", nodeToken: "node_secret" });
  assert.equal(healthyNode.status, "healthy");
  assert.equal(calls.at(-1)?.headers["x-node-token"], "node_secret");
  assert.equal(calls.at(-1)?.headers["x-api-key"], undefined);

  const rotated: RotatedApiKey = await cloud.rotateKey("key_1");
  assert.equal(rotated.rotated_from, "key_1");
  assert.equal(rotated.api_key, "sbk_ts_rotated_999");
  assert.equal(calls.at(-1)?.pathname, "/v1/keys/key_1/rotate");

  const csvExport: string = await cloud.usageExport("csv");
  assert.match(csvExport, /id,sandbox_id,metric/);
  assert.equal(calls.at(-1)?.searchParams.get("format"), "csv");

  const jsonExport: UsageExportJson = await cloud.usageExport("json");
  assert.equal(jsonExport.count, 1);
  assert.equal(jsonExport.total_cost_microdollars, 2160);
  assert.equal(calls.at(-1)?.searchParams.get("format"), "json");

  assert.equal((await cloud.sandboxStats("sbx_gw_ts")).ports_count, 2);
  const gwUpTar = await cloud.sandboxArchiveUpload("sbx_gw_ts", tarBytes, { path: "/workspace" });
  assert.equal(gwUpTar.bytes_written, 512);
  assert.equal(calls.at(-1)?.headers["content-type"], "application/x-tar");
  const gwUpJson = await cloud.sandboxArchiveUpload(
    "sbx_gw_ts",
    { files: [{ path: "a.txt", content: "abc" }] },
    { path: "/workspace" },
  );
  assert.equal(gwUpJson.files_written, 1);
  const gwDlTar = await cloud.sandboxArchiveDownload("sbx_gw_ts", { path: "/workspace", format: "tar" });
  assert.ok(gwDlTar instanceof Uint8Array);
  const gwDlJson = await cloud.sandboxArchiveDownload("sbx_gw_ts", { path: "/workspace", format: "json" });
  assert.equal(gwDlJson.files[0]?.path, "hello.txt");

  // --- RunnerClient Wave 6: checkpoints, restore, forkThread, files, fileContent, metrics ---
  const runner = new RunnerClient({ url: baseUrl, apiKey: "sbk_valid" });

  const cps: CheckpointRecord[] = await runner.checkpoints("thr_ts_1", 1);
  assert.equal(cps.length, 1);
  assert.equal(cps[0]?.id, "chk_ts_1");
  assert.equal(calls.at(-1)?.searchParams.get("limit"), "1");

  const createdCp = await runner.createCheckpoint("thr_ts_1", { label: "pre-edit" });
  assert.equal(createdCp.id, "chk_ts_new");
  assert.equal(createdCp.label, "pre-edit");

  const restored: RestoreCheckpointResponse = await runner.restoreCheckpoint("thr_ts_1", "chk_ts_1");
  assert.equal(restored.restored, true);
  assert.equal(restored.files_restored, 5);
  assert.equal(calls.at(-1)?.pathname, "/v1/threads/thr_ts_1/checkpoints/chk_ts_1/restore");

  const forked: ForkThreadResponse = await runner.forkThread("thr_ts_1", {
    title: "Branch TS",
    harness: "codex",
    up_to_event_id: 2,
  });
  assert.equal(forked.thread.id, "thr_ts_fork_1");
  assert.equal(forked.forked_from, "thr_ts_1");
  assert.deepEqual(calls.at(-1)?.body, { title: "Branch TS", harness: "codex", up_to_event_id: 2 });

  const files: ThreadFilesResponse = await runner.files("thr_ts_1", { path: "src" });
  assert.equal(files.path, "src");
  assert.equal(files.entries.length, 2);
  assert.equal(calls.at(-1)?.searchParams.get("path"), "src");

  const fileRes: ThreadFileContentResponse = await runner.fileContent("thr_ts_1", "index.ts");
  assert.equal(fileRes.path, "index.ts");
  assert.equal(fileRes.is_binary, false);
  assert.match(fileRes.content ?? "", /export const ok = true/);

  const runnerMetrics = await runner.metrics("runner_secret");
  assert.match(runnerMetrics, /smortbox_runner_checkpoints_total 9/);
  assert.equal(calls.at(-1)?.headers["x-runner-token"], "runner_secret");
  assert.equal(calls.at(-1)?.headers["authorization"], "Bearer runner_secret");
  assert.equal(calls.at(-1)?.headers["x-api-key"], undefined);

  const defaultMetrics = await runner.metrics();
  assert.match(defaultMetrics, /smortbox_cloud_orgs_total 5/);
});
