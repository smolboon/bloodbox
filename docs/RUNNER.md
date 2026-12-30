# Smortbox Runner (`smortbox-runner`)

`smortbox-runner` (`rust/runner`, `#![forbid(unsafe_code)]`) is Smortbox's multi-harness AI coding agent runtime and Live Teleport server. It manages durable agent threads in SQLite, runs 7 native coding agent CLIs with Bring-Your-Own-Subscription (**BYOS · $0 AI markup**), enforces Command Guard policies, teleports live sessions between Local, Git Worktrees, and Cloud Firecracker microVMs, fans out VM-forked Zerg swarms, and signs Git commits exclusively on the host with Ed25519.

---

## Starting the Server

```sh
smortbox-runner serve \
  --host 127.0.0.1 \
  --port 8095 \
  --db ./smortbox-runner.sqlite \
  --workspace /path/to/repo \
  --smortbox-url http://127.0.0.1:8080
```

Flags & environment fallbacks:
- `--smortbox-url` / `SMORTBOX_URL` — `smortbox` node or `smortbox-cloud` gateway URL used for `cloud` threads and VM-forked swarms.
- `--smortbox-api-key` / `SMORTBOX_API_KEY` — API key for sandbox operations.
- `--blood-browser-url` / `SMORTBOX_BLOOD_BROWSER_URL` — optional direct Blood Browser pool URL for local/worktree `/browse` requests.
- `--blood-browser-token` / `SMORTBOX_BLOOD_BROWSER_TOKEN` — optional bearer token for the Blood Browser pool.
- `--runner-token` / `SMORTBOX_RUNNER_TOKEN` — optional bearer token (`Authorization: Bearer` or `X-Runner-Token`) protecting all `/v1/*` routes and `GET /metrics` (`/healthz` stays open).
- `--worktrees-dir` — directory for isolated `git worktree` checkouts.
- `--signing-key` — path to host-only PKCS#8 Ed25519 Git commit signing key.
- `--sandbox-auth-dir` — directory containing transient sandbox BYOS auth files wiped by `prepare-sleep`.
- `--simulate-harnesses` — deterministic simulation mode for CI/testing without invoking external LLM CLIs.

---

## Supported Coding Agent Harnesses (7 + Mock)

Query live binary availability via `GET /v1/harnesses`:

| Harness ID | Display Name | Binary | Default Model | BYOS Auth Paths |
|---|---|---|---|---|
| `claude_code` | Claude Code | `claude` | `claude-sonnet-4-6` | `.claude.json`, `.claude/.credentials.json` |
| `codex` | Codex | `codex` | `gpt-5.3-codex` | `.codex/auth.json` |
| `opencode` | OpenCode | `opencode` | `anthropic/claude-sonnet-4-6` | `.config/opencode/auth.json`, `.local/share/opencode/auth.json` |
| `pi` | Pi | `pi` | `claude-sonnet-4-6` | `.pi/agent/auth.json` |
| `gemini` | Gemini CLI | `gemini` | `gemini-2.5-pro` | `.gemini/oauth_creds.json`, `.gemini/google_accounts.json` |
| `cursor` | Cursor Agent | `cursor-agent` | `claude-sonnet-4-6` | `.cursor/auth.json` |
| `hermes` | Hermes | `hermes` | `hermes-3-llama-3.1-70b` | `.hermes/auth.json` |
| `mock` | Mock Harness | `mock` | `mock-deterministic-v1` | `.mock/auth.json` |

Every spawned harness child process automatically strips runner control-plane and host signing environment variables (`SMORTBOX_CONTROL_TOKEN`, `SMORTBOX_ADMIN_TOKEN`, `SMORTBOX_RUNNER_TOKEN`, `SMORTBOX_API_TOKEN`, `SMORTBOX_SIGNING_KEY`, `SMORTBOX_SIGNING_KEY_PATH`, `SMORTBOX_MASTER_KEY`, `RUNNER_ADMIN_SECRET`).

### Execution Modes

- `local` — runs directly in the repository working tree.
- `worktree` — creates an isolated `git worktree` and dedicated branch per thread (cleaned up on close unless `keep_worktree: true`).
- `cloud` — runs inside an isolated Firecracker microVM via `smortbox` / `smortbox-cloud`.

---

## BYOS Credential Vault & Sleep Hygiene

Smortbox never resells LLM tokens or marks up AI usage. Store provider subscriptions encrypted at rest in the runner vault:

- `GET /v1/credentials` — lists configured provider metadata (never raw secrets).
- `POST /v1/credentials` — stores AES-256-GCM encrypted credentials (`{"provider": "claude_code", "credentials": {...}, "label": "work"}`).
- `DELETE /v1/credentials/{provider}` — deletes stored credentials for a provider.

Before pausing or snapshotting a cloud thread, call `POST /v1/threads/{id}/prepare-sleep` to transition the thread to `paused` and securely wipe transient BYOS auth files from tmpfs/sandbox mounts so no OAuth tokens are persisted into VM snapshots.

Named Cloud Environments (`GET/POST /v1/environments`) similarly store AES-256-GCM encrypted environment variables (always returned as `***REDACTED***`) plus default `computer_access` and execution `mode`.

---

## Command Guard & Interactive Approval Workflow

Command Guard (`rust/runner/src/guard.rs`) evaluates shell commands against four `computer_access` policy levels:

| `computer_access` | Read-only commands | Mutating dev commands | Catastrophic commands (`rm -rf /`, disk wipes, fork bombs, etc.) |
|---|---|---|---|
| `off` | Block | Block | **Block** |
| `read` | Allow | Block | **Block** |
| `ask` *(default)* | Allow | **Ask** (human approval) | **Block** |
| `full` | Allow | Allow | **Block** |

Catastrophic commands are unconditionally blocked even under `computer_access: "full"`.

Endpoints:
- `POST /v1/guard/check` — dry-run evaluate `{command, computer_access}` -> `{verdict: "allow"|"ask"|"block", reason, matched_rule}`.
- `POST /v1/threads/{id}/prompts` — runs a prompt turn (evaluating optional `command_preview` via Command Guard before execution).
- `POST /v1/threads/{id}/exec` — runs a guarded shell command directly inside the thread's workspace or cloud sandbox (`{command, workdir?, smortbox_url?, smortbox_api_key?}`).
- `GET /v1/threads/{id}/approvals` — lists pending/resolved Command Guard approval items for a thread.
- `POST /v1/threads/{id}/approvals/{approval_id}` — resolves a pending approval with `{"decision": "approve" | "deny"}`.

---

## Live Local ↔ Cloud Teleport

Freeze any active thread and move it seamlessly between your laptop (`local` / `worktree`) and an isolated Firecracker microVM (`cloud`), or across remote runner hosts:

```sh
smortbox teleport <thread-id> --to cloud
# or teleport back to your laptop:
smortbox teleport <thread-id> --to local --workspace /path/to/repo
```

API endpoints:
- `POST /v1/threads/{id}/teleport` — freezes the source thread (`state: "teleported"`), captures:
  - Full ordered SQLite event journal
  - Native harness session ID (for seamless resume)
  - Complete `WorkspacePatch`: current branch, base commit SHA, staged Git diff, unstaged Git diff, and base64-encoded untracked files (preserving executable bits)
  - Optionally imports directly into the destination mode/sandbox/remote `target_url`, or returns the portable bundle when `export_only: true`.
- `POST /v1/threads/import` — imports a `TeleportBundle` into `local`, `worktree`, or `cloud` mode and reapplies the Git patch.

---

## VM-Forked Zerg Swarms & Side Chats

### Parallel Zerg Swarms (`POST /v1/swarms`)

Fan out a single prompt across multiple harnesses and/or modes concurrently:

```sh
smortbox swarm "Fix race condition in auth middleware and add tests" \
  --harnesses claude_code,codex,opencode \
  --mode cloud \
  --fork-from <warm-sandbox-id>
```

When `source_sandbox_id` (`--fork-from`) is supplied, `smortbox-runner` live CoW-forks the warm microVM (preserving RAM, dev servers, databases, and browser state) in ~1.5 s on XFS so every harness races from the exact same warm state on isolated branches.

### Advisory Side Chats (`POST /v1/threads/{id}/side-chat`)

Fork a read-only advisory conversation from any sequence number (`up_to_seq`) of a thread—optionally using a different harness or model—to review code or explore an alternative hypothesis without mutating the parent thread's transcript.

---

## Host-Only Ed25519 Commit Signing

Private signing keys live exclusively on the runner host and never enter execution sandboxes (`rust/runner/src/signing.rs`). Signatures use standard OpenSSH `SSHSIG` v1 format (default namespace `"git"`).

- `GET /v1/threads/{id}/diff` — inspect `{branch, head, clean, files, unified_diff}`.
- `POST /v1/threads/{id}/commit` — stages selected paths (or all tracked/untracked changes) and creates a host-signed Ed25519 Git commit (`{commit_sha, branch, message, public_key_fingerprint}`).
- `GET /v1/git/public-key` — retrieve host `ssh-ed25519` public key and `SHA256:...` fingerprint (add to GitHub/GitLab SSH signing keys).
- `POST /v1/git/sign` & `POST /v1/git/verify` — sign and verify arbitrary OpenSSH `SSHSIG` payloads.

---

## Native Blood Browser Tool (`/browse` & `BROWSE:` Directive)

Threads can invoke Blood Browser directly without spawning Chromium or external browser plugins:

- **`POST /v1/threads/{id}/browse`**: runs any supported Blood Browser operation (`markdown`, `html`, `text`, `links`, `metadata`, `tables`, `extract`, `evaluate`, `screenshot`, `pdf`, `render`) with `{op, url?, html?, spec?, script?, selector?, smortbox_url?, smortbox_api_key?}`.
  - Cloud-mode threads route automatically through the thread's bound `smortbox` / `smortbox-cloud` sandbox (`POST /v1/sandboxes/{sandbox_id}/browser/{op}`); local/worktree threads fall back to `--blood-browser-url`.
  - Non-`http(s)://` URLs (such as `file://`) are rejected with HTTP `400`, `evaluate` is blocked (`403`) when `computer_access` is `off`, and every call records durable `tool.call` / `tool.result` journal events (binary screenshots/PDFs return base64 + `bytes_len`).
- **Inline Prompt Directive (`BROWSE:`)**: prompts containing `BROWSE: <op> <url>` (e.g. `BROWSE: markdown https://example.com`) execute the native Blood Browser tool inline during the turn and stream the tool result into the thread transcript.

---

## Checkpoints & Instant Rollback

Every thread supports durable point-in-time checkpoints and instant workspace rollback (`POST/GET /v1/threads/{id}/checkpoints`, `POST /v1/threads/{id}/checkpoints/{checkpoint_id}/restore`):

- **Local & Git Worktree Threads (`kind: "workspace_bundle"`)**: captures a bounded snapshot of all workspace files (`files_count`). Restoring overwrites modified files and removes extra files created after the checkpoint so the workspace matches the exact checkpointed state.
- **Cloud Sandbox Threads (`kind: "vm_snapshot"`)**: triggers a live Firecracker snapshot (`POST /v1/sandboxes/{sandbox_id}/snapshot`) through the thread's bound `smortbox` / `smortbox-cloud` client and records the snapshot ID (`ref_value`). Restoring invokes in-place VM snapshot restore (`POST /v1/sandboxes/{sandbox_id}/restore`).
- Every save and restore appends durable `checkpoint.created` / `checkpoint.restored` events to the thread journal.

---

## First-Class Thread Forking (`POST /v1/threads/{id}/fork`)

Unlike read-only Side Chats (`is_side_chat: true`), `POST /v1/threads/{id}/fork` spawns a **full independent child thread** (`is_side_chat: false`, `parent_thread_id: <source_id>`):

- Copies durable journal events from the parent thread (optionally truncated at `up_to_event_id`) and returns `{thread, copied_events, forked_from}`.
- **Cloud Threads**: live CoW-forks the parent's Firecracker microVM via `POST /v1/sandboxes/{sandbox_id}/fork` so the new thread owns an isolated running sandbox cloned from the exact warm VM state.
- **Local / Worktree Threads**: creates a brand-new isolated `git worktree` (carrying over staged, unstaged, and untracked edits via `WorkspacePatch`) or clones the directory if not a Git repo.
- Optional overrides: `title`, `harness`, `model`, `effort`, `up_to_event_id`.

---

## Unified Workspace File Browser & Prometheus `/metrics`

### Unified Workspace File Browser

Inspect files consistently across both Local/Worktree and Cloud Firecracker threads:
- **`GET /v1/threads/{id}/files[?path=...]`** — lists directory entries (`{path, entries: [{name, path, is_dir, size}]}`), sorted directories-first.
- **`GET /v1/threads/{id}/files/content?path=...`** — reads UTF-8 text (`content`) or base64-encoded binary (`base64`, `is_binary: true`) with `bytes_len`.
- **Security Guards**: enforces strict path-jailed traversal and symlink-escape checks (`400 Bad Request` / `403 Forbidden` on `..` escapes or out-of-root symlinks) and caps reads at `MAX_FILE_READ_BYTES`.

### Prometheus Observability (`GET /metrics`)

`GET /metrics` exposes Prometheus 0.0.4 text metrics (`text/plain; version=0.0.4; charset=utf-8`):
- `smortbox_runner_threads_total{mode="local|worktree|cloud"}`
- `smortbox_runner_archived_threads_total`
- `smortbox_runner_checkpoints_total`
- `smortbox_runner_approvals_pending`
- `smortbox_runner_automations_total` & `smortbox_runner_automation_runs_total`
- `smortbox_runner_http_requests_total` & `smortbox_runner_uptime_seconds`

---

## Thread Organization, Search, Export & Automation History

- **Rename, Reconfigure & Archive (`PATCH /v1/threads/{id}`)**: update `title`, `model`, `effort`, `computer_access`, or `archived` (`true`/`false`). Archived threads are hidden from `GET /v1/threads` by default and shown when `?include_archived=true` is passed.
- **Full-Text Search (`GET /v1/threads/search?q=<query>&include_archived=false&limit=25`)**: searches thread titles, git branches, models, and durable event payloads, returning `{thread, matched_fields, matching_events_count, snippet}` hits.
- **Session Export (`GET /v1/threads/{id}/export?format=markdown|json`)**: exports a clean `text/markdown` transcript (`?format=markdown`, default) or a structured JSON bundle (`?format=json` containing `thread`, `events`, `approvals`, and `exported_at`).
- **Event Stream**: `GET /v1/threads/{id}/events?after_seq=0&follow=1` streams live durable journal events over Server-Sent Events (SSE) in real time until the thread closes; omit `follow` (or pass `follow=false`) to fetch a JSON array snapshot.
- **Lifecycle Controls**: `POST /v1/threads/{id}/interrupt` cancels an in-flight turn (`state: "paused"`); `POST /v1/threads/{id}/close` closes a thread; `DELETE /v1/threads/{id}` removes it and cleans up any worktree.
- **Scheduled Automations & Persisted Run History**: `GET/POST /v1/automations`, `DELETE /v1/automations/{id}`, `POST /v1/automations/{id}/run`, and `GET /v1/automations/{id}/runs?limit=50` run recurring or manual agent loops on a configurable `interval_seconds` schedule and persist every execution record (`id`, `automation_id`, `thread_id`, `trigger: "manual"|"scheduled"`, `status: "ok"|"failed"`, `error`, `started_at`, `finished_at`).

See also `RunnerClient` in [sdk/python/smortbox/runner.py](../sdk/python/smortbox/runner.py), [sdk/typescript/src/platform.ts](../sdk/typescript/src/platform.ts), and the 8 Runner MCP tools in [sdk/python/smortbox/mcp.py](../sdk/python/smortbox/mcp.py).
