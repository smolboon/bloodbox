<p align="center"><a href="https://smortbox.dev"><img src="docs/banner.jpg" alt="smortbox: cloud computers & multi-harness AI agents" width="100%"></a></p>

<p align="center"><b>Fast. Open source. Cloud computers + multi-harness AI agents.</b><br>
Firecracker microVMs with sub-200ms resume, 1.5s live CoW fork, live Local ↔ Cloud Teleport, and a native BloodUI desktop cockpit.</p>

<p align="center">
  <a href="#try-it">Try it</a> ·
  <a href="#architecture">Architecture</a> ·
  <a href="docs/CLOUD.md">Cloud Control Plane</a> ·
  <a href="docs/BROWSER.md">Blood Browser</a> ·
  <a href="docs/RUNNER.md">Multi-Harness Runner</a> ·
  <a href="docs/DESKTOP.md">BloodUI Desktop</a> ·
  <a href="docs/DEPLOY.md">Deploy on KVM</a> ·
  <a href="sdk">SDKs, CLI &amp; 44-Tool MCP</a> ·
  <a href="website/llms.txt">llms.txt</a>
</p>

```console
$ id=$(smortbox create --name agent-1 --cpus 4 --memory 4096)
$ smortbox exec "$id" --auto-wake --argv python3 -c 'print(6 * 7)'
42
$ smortbox fork "$id" --count 3
$ smortbox top
```

## What's in Smortbox

Smortbox fuses an **InstaBox-grade Firecracker microVM cloud computer platform** with a **Cloudroom-grade multi-harness AI coding agent cockpit**, all written in `#![forbid(unsafe_code)]` Rust plus a native **[Mail-0/BloodUI](https://github.com/Mail-0/BloodUI)** desktop app:

| Crate / Surface | Path | What it does |
|---|---|---|
| **Node Engine (`smortbox`)** | [`rust/server`](rust/server) | Firecracker v1.19 microVM orchestrator with per-slot `jailer` chroot/UID/cgroupv2/seccomp isolation, 80–180ms RAM resume, idle auto-suspend & transparent auto-wake, 1.5s XFS CoW fork, **pure-Rust POSIX USTAR `.tar` + JSON workspace `/archive` sync**, live sandbox **`/stats`** telemetry, real-time SSE **`/v1/events`**, OCI image→snapshot import, auto-registering fleet heartbeats, SSE/argv exec, 64 MiB chunked file streaming, in-place snapshot restore, resize, **Blood Browser** (`/v1/sandboxes/{id}/browser/*`, live CDP discovery & WS tunnel over vsock `9224`) & Desktop APIs, AES-256-GCM Org Secrets (`sbsec_...`), HMAC-SHA256 webhooks, Prometheus `GET /metrics`, `smortbox top` TUI, CLI & web panel |
| **Guest Agent (`smortbox-agent`)** | [`rust/agent`](rust/agent) | Static musl virtio-vsock guest agent (shell & shell-less `argv` exec, chunked files, rolling background processes, PTY terminal, port tunneling, **Blood Browser** & desktop helper RPC, host-CID-verified root clock/IP restore helper) |
| **Cloud Control Plane (`smortbox-cloud`)** | [`rust/cloud`](rust/cloud) · [`docs/CLOUD.md`](docs/CLOUD.md) · [`docs/BROWSER.md`](docs/BROWSER.md) | Multi-tenant Users/Orgs/RBAC & team memberships, scoped `sbk_...` API keys & **atomic Key Rotation (`/v1/keys/{id}/rotate`)**, **Per-Org Reusable Sandbox Templates (`/v1/templates`)**, **Fleet Drain (`PATCH /v1/nodes/{id}`) & stale-node failover**, **Live Org-Scoped SSE (`/v1/events`)**, **RFC 4180 Usage CSV & JSON Export (`/v1/usage/export`)**, Agent Self-Signup Claim Flow + embedded `/claim` Approval UI, `/app` Cloud Console (**with in-browser WebSocket Terminal, Templates panel & Live Activity Stream**) & **zero-CDN interactive OpenAPI Explorer (`GET /docs`)**, full live multi-node Sandbox Gateway proxy (USTAR `/archive`, `/stats`, **RFC 6455 WebSocket Terminal & CDP tunnels**), **Hybrid Blood Browser Control Plane** (26 MB zero-Chromium engine: `/v1/browser/*` + `/v1/sandboxes/{id}/browser/*`, org-namespaced sessions, SSRF guard, ephemeral Ed25519 `sbcdp_v1` CDP tokens, microdollar metering), **per-org token-bucket rate limiter** (`X-RateLimit-*`, `429`), Prometheus `GET /metrics`, Ed25519 SSH CA (`sbssh_v1...`), verified idempotent Stripe billing webhook, immutable SQLite audit logs, async retrying HMAC-SHA256 webhooks, AES-256-GCM Org Secrets vault, Hosted Streamable HTTP MCP (`/mcp`) & `/llms.txt` |
| **Multi-Harness Runner (`smortbox-runner`)** | [`rust/runner`](rust/runner) · [`docs/RUNNER.md`](docs/RUNNER.md) | Durable session journal & real-time `?follow=1` broadcast SSE running **Claude Code, Codex, OpenCode, Pi, Gemini, Cursor & Hermes** with encrypted BYOS Credential Vault ($0 AI markup), Local / Git Worktree / live Cloud Sandbox modes, **Checkpoints & Instant Rollback (`/checkpoints`, `workspace_bundle` & Cloud `vm_snapshot`)**, **First-Class Thread Forking (`/fork` across Git worktrees & CoW-forked Cloud VMs)**, **Unified Workspace File Browser (`/files` & `/files/content` with traversal guards)**, **Prometheus `GET /metrics`**, **native Blood Browser tool** (`/browse` & `BROWSE:` directive), thread rename/archive (`PATCH /v1/threads/{id}`), full-text search (`/v1/threads/search`), Markdown/JSON export (`/export`), **Live Local ↔ Cloud Teleport** (chat transcript + uncommitted Git diff + `/work` file sync), Side Chats, VM-forked Zerg multi-agent swarms, Scheduled Loops + persisted run history (`/automations/{id}/runs`), persisted Command Guard approvals + `/exec`, and Local + Cloud Sandbox Git `/diff` & Host-Only Ed25519 SSH Commit Signing (`git verify-commit`) |
| **Native Cockpit (`smortbox-desktop`)** | [`rust/desktop`](rust/desktop) · [`docs/DESKTOP.md`](docs/DESKTOP.md) | Native macOS/Linux desktop cockpit built on **[Mail-0/BloodUI](https://github.com/Mail-0/BloodUI)** (`third_party/BloodUI`). 7 tabs (**Chat, Terminal, Diffs, Computer + Blood Browser, Fleet, Loops, Cloud**), fuzzy **Command Palette (`Cmd/Ctrl+K`)**, **8 keyboard-editable inputs** (`composer`, `terminal`, `side-chat`, `commit-msg`, `claim-code`, `browser-url`, `palette`, `thread-search`), **Checkpoints & Fork bar**, **Thread Search & Archive controls**, **Live 3-Service Metrics Strip** (Node + Cloud + Runner), **Org Templates 1-click launch panel**, live HTTP sync (`LIVE` / `LOCAL DEMO`), one-click Teleport, Zerg 3x swarm, live Command Guard approval/block resolution, **selective per-file Git Diff staging** + Sign & Commit, **Markdown export**, **BYOS Credential Vault UI**, Blood Browser daemon Start/Stop toggle + live render & CDP token minter, Streamer Mode redaction & `--headless` / `--headless-live` verification |
| **Templates, SDKs, CLI, Deploy & Pricing** | [`images/`](images), [`sdk/`](sdk), [`deploy/`](deploy), [`website/`](website) | First-party `default`, ultra-light **`blood-browser`** (~30 MB, zero X11/Chromium/Playwright), `agent-browser` (Blood Browser + optional X11/noVNC), `android`, and `ci` templates; zero-dep Python (`Smortbox`, `CloudClient`, `RunnerClient`, **44-tool unified MCP**) & TypeScript SDKs; `npx smortbox` unified CLI (`sh`, `login`, `status`, `cloud`, `runner`, `skills`, `mcp`, `browser`, `ssh`, `claim`, `org`, `teleport`, `swarm`, `doctor`); `deploy/install.sh [--with-blood-browser]`, `deploy/compose.yml` (with hardened `blood-browser` service), `systemd` units & `Caddyfile.example`; landing & [`website/pricing.html`](website/pricing.html) |

## Architecture

```
Desktop Cockpit (BloodUI) / Web / CLI (`npx smortbox`) / SDKs / MCP / CI
                          │ HTTPS + API Key (`sbk_...`)
┌─────────────────────────▼──────────────────────────────┐
│ smortbox-cloud (Control Plane)                         │
│  Orgs · Scoped Keys · Agent Claim · Fleet Scheduler    │
│  AES-256-GCM Vault · Billing/Credits · Hosted MCP      │
└─────────────────────────┬──────────────────────────────┘
                          │ mTLS / HTTP / Auto-Wake
┌─────────────────────────▼──────────────────────────────┐
│ smortbox-node (Bare-Metal Linux KVM Host / Self-Host)  │
│  Firecracker v1.19 · XFS CoW Fork · Outbound Proxy     │
│  ┌──────────────────────┐  ┌────────────────────────┐  │
│  │ MicroVM Sandbox      │  │ MicroVM Cloud Thread   │  │
│  │  smortbox-agent      │  │  smortbox-agent        │  │
│  │  Desktop/Chromium/ADB│  │  smortbox-runner (BYOS)│  │
│  └──────────────────────┘  └────────────────────────┘  │
└────────────────────────────────────────────────────────┘
```

## How fast is it?

Measured with real Firecracker microVMs on 4 vCPU / 16 GB Linux KVM servers (30-round medians):

| Operation | Latency / Footprint |
|---|---|
| Run a command in a running microVM | **2 to 3 ms** |
| Resume a paused microVM (RAM + processes intact) | **80 to 180 ms** |
| Create a microVM (XFS reflink) | **0.7 to 0.8 s** |
| CoW-fork a running microVM (XFS reflink) | **1.5 to 2.2 s** |
| Idle memory of a 512 MB microVM | **61 to 63 MB** |
| Server RSS | **15 to 20 MB** |

Measure your own server with [`scripts/bench.py`](scripts/bench.py).

## Try it

You need [rustup](https://rustup.rs), Git, and a C compiler. This starts the node server locally with the fake backend (no KVM required):

```sh
git clone https://github.com/smolboon/smortbox && cd smortbox/rust
export SMORTBOX_API_KEY="$(openssl rand -hex 32)" && echo "$SMORTBOX_API_KEY"
cargo run -p smortbox
```

Open <http://127.0.0.1:8080/app> and sign in with the key, scrape Prometheus telemetry at `GET /metrics`, or run the interactive TUI with `cargo run -p smortbox -- top`.

### Run the Multi-Tenant Control Plane, Multi-Harness Runner & BloodUI Cockpit

```sh
# 1. Multi-tenant control plane (Console /app, Interactive API Explorer /docs, /metrics, WS Terminal & CDP)
cargo run --manifest-path rust/cloud/Cargo.toml -- serve --port 8090

# 2. Multi-harness coding agent runner (Local / Worktree / Cloud + /browse + Search/Export + Live Teleport)
cargo run --manifest-path rust/runner/Cargo.toml -- serve --port 8095

# 3. Quick full-stack status check via unified CLI
npx smortbox@latest status

# 4. Native desktop cockpit on Mail-0/BloodUI (requires Blood 0.0.25 + submodule)
git submodule update --init --recursive
(cd third_party/BloodUI && blood pkg fetch)
cargo run --manifest-path rust/desktop/Cargo.toml           # native macOS/Linux window
cargo run --manifest-path rust/desktop/Cargo.toml -- --headless  # headless verification
```

**For real Firecracker microVMs on Linux with KVM, follow [`docs/DEPLOY.md`](docs/DEPLOY.md)** (add `--with-blood-browser` to `sudo deploy/install.sh` to also enable the loopback Blood Browser pool on `127.0.0.1:9223`).

## Test it

| Suite | Command |
|---|---|
| Core node & guest agent (`smortbox` + `smortbox-agent`) | `cd rust && cargo test --workspace` |
| Control plane (`smortbox-cloud`) | `cargo test --manifest-path rust/cloud/Cargo.toml` |
| Multi-harness runner & Teleport (`smortbox-runner`) | `cargo test --manifest-path rust/runner/Cargo.toml` |
| BloodUI Desktop Cockpit (`smortbox-desktop`) | `cargo test --manifest-path rust/desktop/Cargo.toml` |
| Python SDK + MCP & TypeScript SDK | `sdk/test.sh rust/target/debug/smortbox` |
| Node CLI wrapper & skill installer (`npx smortbox`) | `node --test sdk/cli/test/cli.test.mjs` |
| HTTP API contract & chaos stress | `scripts/contract.sh rust/target/debug/smortbox` / `scripts/stress.py` |
| Live 4-service full-stack E2E (`cloud` + `node` + `runner` + `desktop`) | `python3 scripts/e2e-platform.py` |
| Full stack Docker Compose | `docker compose -f deploy/compose.yml up` |
| Real KVM / Docker E2E | `scripts/e2e.sh firecracker` or `scripts/e2e.sh docker` |

## License

MIT
