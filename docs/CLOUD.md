# Smortbox Cloud (`smortbox-cloud`)

`smortbox-cloud` (`rust/cloud`, `#![forbid(unsafe_code)]`) is Smortbox's multi-tenant control plane, multi-node sandbox gateway, billing ledger, and hosted MCP server. It runs as a single Rust binary backed by SQLite (WAL mode) with AES-256-GCM envelope encryption via `aws-lc-rs`—requiring no external database, broker, or Redis cluster to self-host.

---

## Architecture

```
CLI / SDKs / Agents / /app / /claim / Hosted /mcp
                       │
                       ▼
           ┌───────────────────────┐
           │    smortbox-cloud     │  (:8090)
           │  • Multi-tenant Orgs  │
           │  • RBAC & sbk_...     │
           │  • AES-256-GCM Vault  │
           │  • Fleet Scheduler    │
           │  • Ed25519 SSH CA     │
           │  • Microdollar Ledger │
           └──────┬─────────┬──────┘
                  │         │  X-Node-Token / Per-node bearer
                  ▼         ▼
        smortbox-node-1   smortbox-node-2   (Firecracker KVM hosts)
```

### Starting the Server

```sh
export SMORTBOX_CLOUD_MASTER_KEY="$(openssl rand -hex 32)"
export SMORTBOX_CLOUD_NODE_TOKEN="$(openssl rand -hex 24)"
smortbox-cloud serve --host 127.0.0.1 --port 8090 --db ./smortbox-cloud.db
```

Key environment variables:
- `SMORTBOX_CLOUD_MASTER_KEY` — 64-hex-char AES-256-GCM master key (used to encrypt org secrets, webhook signing keys, and claim tokens, and to derive the Ed25519 SSH/CDP CA seed).
- `SMORTBOX_CLOUD_NODE_TOKEN` — shared internal token accepted from fleet `smortbox` nodes on `/v1/nodes/*`, `/v1/billing/meter`, and `/v1/orgs/{org}/secrets/resolve`.
- `SMORTBOX_STRIPE_WEBHOOK_SECRET` — optional Stripe signing secret (`whsec_...`) enabling `Stripe-Signature` HMAC-SHA256 verification on billing webhooks.
- `SMORTBOX_BLOOD_BROWSER_URL` — optional internal URL for the hardened 26 MB Blood Browser serverless API pool (e.g. `http://blood-browser:9222` or `http://127.0.0.1:9223`).
- `SMORTBOX_BLOOD_BROWSER_TOKEN` — bearer token used by `smortbox-cloud` when authenticating to the internal Blood Browser pool.
- `SMORTBOX_CLOUD_RATE_LIMIT_RPM` *(or `--rate-limit-rpm <N>`)* — optional global per-organization requests-per-minute override (when unset, each org uses its plan's default RPM).

---

## Web Console (`/app`), Interactive API Explorer (`/docs`) & Agent Claim UI (`/claim`)

### Cloud Console (`/app`)

`smortbox-cloud` serves a built-in server-rendered Cloud Console at `/app` with zero external frontend build pipeline:
- **In-Browser WebSocket Terminal Drawer**: click **Terminal** on any running sandbox to open a live interactive PTY WebSocket session (`/v1/sandboxes/{id}/terminal`).
- **Reusable Org Templates Panel**: create, inspect, delete, and launch sandboxes from per-org templates (`/v1/templates`).
- **Live Activity Stream Ticker**: subscribes to real-time org-scoped Server-Sent Events on `GET /v1/events` with optional kind prefix filtering (`sandbox.`, `template.`, `api_key.`, `node.`).
- **Operations & Governance**: inspect organizations, plan limits, live microdollar credit balance, Blood Browser Playground, fleet nodes, scoped `sbk_...` API keys (with rotation), org secrets metadata, webhooks, and immutable audit logs.

### Zero-CDN Interactive OpenAPI Explorer (`/docs`)

`GET /docs` serves a self-contained, CSP-hardened (`Content-Security-Policy`, `X-Frame-Options: DENY`) interactive API Explorer that loads the live OpenAPI 3.1 schema from `GET /v1/openapi.json` with zero external CDN dependencies—enabling developers and agents to browse endpoints, inspect schemas, and test requests directly against their running control plane.

### Autonomous Agent Self-Signup & Human Claim Flow (`/claim`)

Autonomous coding agents can self-register without pre-shared human credentials:

1. **Register (unauthenticated)**: `POST /v1/agent-auth/register` with `{"agent_name": "claude-worker", "requested_scopes": ["machines:read", "machines:write"]}`. Returns a human-readable `code` (e.g. `ABCD-EFGH`), `claim_url` (`/claim/ABCD-EFGH`), and a secret one-time `poll_token`.
2. **Human Approval**: The human opens `/claim` (or `/claim/{code}`) in a browser, or approves directly from the CLI:
   ```sh
   npx smortbox@latest claim ABCD-EFGH --approve --scopes machines:read,machines:write
   # or deny:
   npx smortbox@latest claim ABCD-EFGH --deny
   ```
   Under the hood this calls `POST /v1/agent-auth/claim` (`agents:approve` scope), optionally narrowing the granted scopes.
3. **One-Time Key Pickup**: The agent polls `GET /v1/agent-auth/poll?poll_token=...` (also accepts `X-Poll-Token`). Once approved, the freshly minted `sbk_...` key is delivered exactly once (`key_already_delivered: false` on first read, omitted thereafter).

---

## Multi-Tenant Orgs, RBAC, Keys & Secrets

- **Signup & Orgs**: `POST /v1/auth/signup` provisions a user, personal org, initial plan credits, and admin `sbk_...` key. Manage orgs via `GET/POST /v1/orgs`.
- **Team Memberships & RBAC**: `GET/POST /v1/orgs/{org}/members` manages `owner`, `admin`, and `member` roles. Only `owner` and `admin` may add/update members; only `owner` may assign `owner`.
- **Scoped API Keys (`sbk_...`) & Atomic Key Rotation**:
  - `POST /v1/keys`, `GET /v1/keys`, `DELETE /v1/keys/{id}` (CLI: `smortbox org keys [list|create|revoke]`). Accepts either `Authorization: Bearer sbk_...` or `X-API-Key: sbk_...`.
  - **`POST /v1/keys/{id}/rotate`** (`keys:write` or `orgs:write`): atomically revokes the existing key and mints a replacement with matching name and scopes (`{rotated_from, key, plaintext, api_key}`), recording an `api_key.rotated` audit log & SSE event. The old plaintext key returns `401` immediately.
- **Per-Org Reusable Sandbox Templates (`/v1/templates`)**:
  - `GET /v1/templates`, `POST /v1/templates`, `GET /v1/templates/{id}`, `PATCH /v1/templates/{id}`, `DELETE /v1/templates/{id}`.
  - Stores reusable defaults (`name`, `description`, `image`, `cpus`, `memory_mb`, `disk_mb`, `timeout_minutes`, `auto_suspend_seconds`, `internet`, `allow_hosts`, `blood_browser`, `env`, `default_ports`).
  - Pass `template_id` (or `template`) to `POST /v1/sandboxes` to inherit template specs automatically while allowing per-launch overrides.
- **Live Org-Scoped Cloud SSE Event Stream (`GET /v1/events`)**:
  - Authenticates via `Authorization: Bearer sbk_...`, `X-API-Key`, or `?token=sbk_...` (`machines:read` or `orgs:read`) with optional `?kind=<prefix>` filter.
  - Immediately emits `: connected\n\n`, streams org-isolated `event: <kind>\ndata: <json>\n\n` frames (`sandbox.*`, `template.*`, `api_key.rotated`, `node.updated`), and sends `: keepalive\n\n` heartbeats every 15 seconds. Compute nodes expose matching lifecycle SSE on `GET /v1/events[?sandbox_id=...]`.
- **Encrypted Org Secrets (`sbsec_...`)**:
  - `POST/GET/DELETE /v1/orgs/{org}/secrets` stores values encrypted with AES-256-GCM bound to `allowed_hosts` and returns opaque `sbsec_...` placeholders.
  - Nodes call `POST /v1/orgs/{org}/secrets/resolve` (`X-Node-Token`) so the host outbound proxy substitutes placeholders on egress TLS/HTTP requests without ever exposing raw values inside a microVM.

---

## Live Multi-Node Gateway & Fleet Scheduler

Fleet `smortbox` nodes join via `POST /v1/nodes/register` and report capacity, cached snapshots, GPU inventory, and status (`online`, `draining`, `offline`) on `POST /v1/nodes/{id}/heartbeat`.

- **Fleet Drain, Tagging & Stale-Node Failover**:
  - **`PATCH /v1/nodes/{id}`** (`X-Node-Token` or `orgs:write` / `fleet:write`): transitions a node between `online`, `draining`, and `offline`, or updates `region`, `gpu_available`, and `tags` (emitting `node.updated`). Draining nodes stop receiving new placements while existing sandboxes remain reachable.
  - `GET /v1/nodes` reports `last_heartbeat_at`, `stale`, and `effective_status` (`healthy`, `degraded`, `draining`, `offline`). Stale nodes whose heartbeat exceeds the liveness TTL are automatically skipped by the scheduler for seamless failover.
- **Smart Placement (`POST /v1/schedule`)**: Quota-checks the org plan and credit balance, then scores eligible nodes using region preference (`region` / `strict_region`), cached `snapshot_id` locality, same-host `fork_from_sandbox_id` CoW affinity, and free headroom.
- **Direct Gateway Proxy**: Clients talk to `smortbox-cloud` using standard sandbox paths and are transparently routed to the sandbox's owning node:
  - `GET/POST /v1/sandboxes`, `GET/DELETE /v1/sandboxes/{id}` (validates `X-Confirm-Delete`)
  - **`GET /v1/sandboxes/{id}/stats`** — live sandbox telemetry (`state`, `cpus`, `memory_mb`, `disk_mb`, `uptime_seconds`, `expires_in_seconds`, `ports_count`, `processes_count`, optional `guest` telemetry)
  - **`POST/GET /v1/sandboxes/{id}/archive?path=/workspace[&format=tar|json]`** — pure-Rust POSIX USTAR `.tar` (`application/x-tar`) and JSON base64 batch workspace sync up to 32 MiB (max 1,000 files, traversal-safe)
  - `POST /v1/sandboxes/{id}/{exec,pause,resume,fork,snapshot,resize,restore,extend,auto-suspend}`
  - `GET/POST /v1/sandboxes/{id}/ports`, `DELETE /v1/sandboxes/{id}/ports/{port}`
  - `GET/POST/DELETE /v1/sandboxes/{id}/desktop/{*rest}`
  - `GET /v1/sandboxes/{id}/terminal?cols=80&rows=24` *(RFC 6455 WebSocket upgrade)* — live zero-re-encoding bidirectional PTY tunnel to the owning `smortbox-node` (`machines:write`; returns `426 Upgrade Required` on non-upgrade requests, strips `?token` before upstream forwarding, and logs `sandbox.terminal_connected`).
  - `GET /v1/sandboxes/{id}/browser/cdp` *(RFC 6455 WebSocket upgrade)* + `/cdp/json/version` & `/cdp/json/list` — live CDP discovery (with rewritten `webSocketDebuggerUrl`) and bidirectional WebSocket CDP gateway accepting either `sbk_...` keys or ephemeral Ed25519 `sbcdp_v1...` tokens (`X-CDP-Token`, `Authorization: Bearer`, or `?token=`; logs `browser.cdp_connected`).
  - `GET /v1/snapshots`, `POST /v1/snapshots/import`, `DELETE /v1/snapshots/{id}`
- **Fork Affinity**: `POST /v1/sandboxes/{id}/fork` always routes to the parent sandbox's owning node so XFS CoW reflinks complete in ~1.5 s and indexes every forked child under the caller's org.

---

## Per-Organization Rate Limiting & Prometheus Observability

### Per-Org Token-Bucket Rate Limiter

Every authenticated organization request is metered against a thread-safe per-org token bucket (`rust/cloud/src/ratelimit.rs`) scaled to the organization's plan (or overridden globally via `--rate-limit-rpm` / `SMORTBOX_CLOUD_RATE_LIMIT_RPM`):

| Plan | Default Limit (RPM) |
|---|---:|
| `free` | 120 |
| `pro` | 600 |
| `builder` | 2,400 |
| `team` | 6,000 |
| `enterprise` | 20,000 |

- Every authenticated response includes `X-RateLimit-Limit`, `X-RateLimit-Remaining`, and `X-RateLimit-Reset` (Unix epoch seconds).
- Exceeding the bucket returns HTTP `429 Too Many Requests` (`error.code: "rate_limit_exceeded"`) with a `Retry-After` header in seconds. Internal `X-Node-Token` fleet traffic is exempt.

### Prometheus Metrics (`GET /metrics`)

Both `smortbox-cloud` and `smortbox` nodes expose standard Prometheus text exposition (`text/plain; version=0.0.4; charset=utf-8`):
- **Control Plane (`GET /metrics` on `smortbox-cloud`)**: requires `X-Node-Token` or an `sbk_...` key with `orgs:read`; exports `smortbox_cloud_orgs_total`, `smortbox_cloud_nodes_total{status}`, `smortbox_cloud_sandboxes_total{state}`, `smortbox_cloud_requests_total`, `smortbox_cloud_browser_jobs_total`, `smortbox_cloud_rate_limited_total`, and `smortbox_cloud_uptime_seconds`.
- **Compute Node (`GET /metrics` on `smortbox`)**: requires node `X-API-Key` / Bearer token; exports `smortbox_sandboxes_total{state}`, `smortbox_vcpus_used`, `smortbox_vcpus_limit`, `smortbox_memory_mb_used`, `smortbox_memory_mb_limit`, `smortbox_snapshots_total`, `smortbox_http_requests_total`, and `smortbox_uptime_seconds`.

---

## Ephemeral Ed25519 SSH CA

`smortbox-cloud` operates a built-in Ed25519 Host Certificate Authority derived from the master key (`rust/cloud/src/ssh.rs`):

- **Ephemeral Ed25519 SSH CA**:
  - **Mint Token**: `POST /v1/sandboxes/{id}/ssh-token` (`{"ttl_seconds": 900, "principal": "root"}`; default 300 s, max 3600 s).
  - **Token Format**: `sbssh_v1.<base64url-claims>.<base64url-ed25519-sig>` cryptographically bound to `(org_id, sandbox_id, node_id, principal, expires_at)`.
  - **Verify**: `POST /v1/ssh-token/verify` validates the Ed25519 signature, expiration, and expected org/sandbox/node claims.
  - **CLI Shortcut**:
    ```sh
    smortbox ssh <sandbox-id> --ttl 900 --principal root --print-only
    ```

---

## Blood Browser Gateway & Ephemeral CDP Tokens

`smortbox-cloud` integrates the **26 MB Blood Browser** engine (zero Chromium, 34× less RAM) in hybrid mode — routing to an optional hardened internal Blood Browser pool (`SMORTBOX_BLOOD_BROWSER_URL`) or inside an isolated Firecracker sandbox (`sandbox_id`):

- **Pool & Hybrid Ops**: `GET /v1/browser/health`, `POST /v1/browser/{render,markdown,screenshot,html,text,links,metadata,tables,extract,evaluate,pdf}` with org-namespaced `session` isolation and SSRF blocking.
- **Per-Sandbox Browser**: `POST /v1/sandboxes/{id}/browser/{start,stop}`, `GET /v1/sandboxes/{id}/browser/status`, `POST /v1/sandboxes/{id}/browser/{op}`.
- **Ephemeral Ed25519 CDP Tokens (`sbcdp_v1`)**: `POST /v1/sandboxes/{id}/browser/cdp-token` and `POST /v1/browser/cdp-token/verify` issue short-lived tokens for drop-in Playwright (`chromium.connectOverCDP`) and Puppeteer connections without installing Chromium.
- **CLI Shortcut**:
  ```sh
  npx smortbox@latest browser markdown https://example.com --main-only
  npx smortbox@latest browser cdp <sandbox-id> --ttl 300 --print-only
  ```

See [docs/BROWSER.md](BROWSER.md) for benchmarks, security boundaries, CDP migration examples, and current caveats.

---

## Billing, Exact Microdollar Ledger & Stripe Webhooks

All balances and usage charges are computed in **exact integer microdollars** (`1 USD = 1,000,000 µ$`) with zero floating-point drift (`rust/cloud/src/billing.rs`).

| Plan | Monthly Price | Included Credits | Max Machines (Running) | Max Size / VM | GPU Allowed |
|---|---:|---:|---:|---|:---:|
| `free` | $0 | $5 | 5 (2) | 2 vCPU, 2 GB RAM, 10 GB disk | No |
| `pro` | $29 | $30 | 25 (10) | 8 vCPU, 16 GB RAM, 50 GB disk | No |
| `builder` | $99 | $110 | 100 (40) | 16 vCPU, 32 GB RAM, 100 GB disk | Yes |
| `team` | $299 | $350 | 500 (200) | 32 vCPU, 64 GB RAM, 250 GB disk | Yes |
| `enterprise` | Custom | $2,000+ | 5,000 (2,000) | 64 vCPU, 256 GB RAM, 1 TB disk | Yes |

Active per-second metering rates:
- Active vCPU: `$0.000014 / vCPU-sec` (`$0.0504 / vCPU-hr`)
- Active RAM: `$0.000004 / GiB-sec` (`$0.0144 / GiB-hr`)
- Paused RAM & Stopped Compute: **`$0.00 / sec` (FREE)**
- Persistent Disk & Snapshots: `$0.00000005 / GiB-sec` (`~$0.13 / GiB-mo`)
- Outbound Egress (above allowance): `$0.09 / GiB`

Endpoints:
- `GET /v1/usage` — plan limits, credit balance, machine counts, totals, recent usage & ledger (`smortbox org usage`).
- **`GET /v1/usage/export?format=csv|json`** (`billing:read` or `orgs:read`) — exports itemized compute and Blood Browser usage in RFC 4180 CSV (`text/csv; charset=utf-8` with header `id,sandbox_id,metric,quantity,unit_microdollars,cost_microdollars,created_at`) or structured JSON (`{org_id, count, total_cost_microdollars, entries}`).
- `POST /v1/billing/credits` — add prepaid credits (`smortbox org credits --amount-usd 25`).
- `POST /v1/billing/meter` — node usage metering (`X-Node-Token`); hard spend caps halt new scheduling with HTTP `402 insufficient_credits`.
- **Stripe Webhook Billing**: `POST /v1/billing/webhook/stripe` verifies `Stripe-Signature` HMAC-SHA256 signatures, deduplicates events by Stripe event ID, and automatically credits prepaid top-ups (`checkout.session.completed` / `invoice.paid`) or syncs subscription plan tiers (`customer.subscription.updated` / `deleted`).

---

## Immutable Audit Logs & Signed Webhooks

- **Audit Logs**: `GET /v1/orgs/{org}/audit-logs?action=...&limit=100` (`audit:read` or `orgs:read`) returns tamper-evident records for sandbox lifecycle, key creation/revocation, member updates, claim resolutions, and billing events (`smortbox org audit`).
- **Async HMAC-SHA256 Webhooks**:
  - `POST/GET/DELETE /v1/orgs/{org}/webhooks` signs every delivery over `"{timestamp}.{body}"` with a one-time `whsec_...` secret.
  - `GET /v1/orgs/{org}/webhooks/{id}/deliveries?limit=100` inspects delivery attempts, HTTP status codes, and errors.

---

## Hosted Streamable HTTP MCP (`/mcp`)

`POST /mcp` speaks MCP JSON-RPC 2.0 (`2025-06-18` / `2025-03-26`) authenticated via `Authorization: Bearer sbk_...` or `X-API-Key: sbk_...`, enforcing exact API key scopes on every tool call (`get_usage`, `list_nodes`, `schedule_sandbox`, `list_secrets`, `list_webhooks`).

Configure any coding agent client in one command:
```sh
npx smortbox@latest mcp init claude --hosted
```
Or use the local 44-tool stdio MCP server (`smortbox-mcp`) with `SMORTBOX_CLOUD_URL` set (23 Sandbox + 5 Cloud + 8 Runner + 8 Blood Browser tools). See [docs/BROWSER.md](BROWSER.md), `CloudClient` in [sdk/python/smortbox/cloud.py](../sdk/python/smortbox/cloud.py), and [sdk/typescript/src/platform.ts](../sdk/typescript/src/platform.ts).
