---
name: smortbox
description: >-
  Use Smortbox Cloud Computers (Firecracker microVMs with sub-200ms resume,
  1.5s live CoW fork, desktop browser/Android templates, preview ports, and
  zero-secret outbound proxy), Multi-Harness Runner (threads, live Local <-> Cloud
  teleport, side-chat, VM-forked swarms), and Agent Self-Signup (login --agent).
  Activate whenever creating isolated sandboxes, running untrusted code, driving
  a browser or Android VM, forking parallel agent experiments, or orchestrating
  coding agent threads with Smortbox.
---

# Smortbox Agent Skill

Smortbox gives AI coding agents real, hardware-isolated Linux Firecracker
microVMs and a multi-harness orchestration layer (Claude Code, Codex, OpenCode,
Pi, Gemini CLI, Cursor, Antigravity, Hermes) with zero AI markup (BYOS).

Full machine-readable API reference: `https://smortbox.dev/llms.txt`
Default Cloud API base URL: `https://api.smortbox.dev` (override with `SMORTBOX_URL` for self-hosted servers).

---

## 1. Authentication & Agent Self-Signup

Smortbox accepts keys (`sbk_...`) via either header:
- `Authorization: Bearer $SMORTBOX_API_KEY`
- `X-API-Key: $SMORTBOX_API_KEY`

### Autonomous Agent Self-Signup (`login --agent`)

If `SMORTBOX_API_KEY` is not set yet, never ask the user to paste a raw secret
into chat. Provision an agent-scoped key and emit a claim link for the human:

```sh
# CLI (native or via npx smortbox@latest)
smortbox login --agent

# Or guided onboarding (auth + install skills + connect to a sandbox)
npx smortbox@latest sh --agent
```

HTTP equivalent:

```sh
curl -fsS -X POST https://api.smortbox.dev/v1/auth/agent-signup \
  -H "Content-Type: application/json" \
  -H "Idempotency-Key: $(uuidgen)" \
  -d '{"agent_name":"claude-code","capabilities":["sandboxes","exec","fork"]}'
```

The response returns:
- `api_key` (`sbk_...`) — usable immediately under sandboxed starter quotas.
- `claim_url` and `claim_code` — surface both to the human so they can claim
  the workspace, attach org secrets, and unlock higher quotas in their browser.

### One-Command MCP Setup

Configure Smortbox MCP for your harness without overwriting existing MCP entries:

```sh
# Hosted Streamable HTTP MCP (https://api.smortbox.dev/mcp)
smortbox mcp init claude --hosted
smortbox mcp init cursor --hosted
smortbox mcp init codex --hosted
smortbox mcp init opencode --hosted
smortbox mcp init antigravity --hosted

# Local stdio MCP (smortbox-mcp)
smortbox mcp init claude
```

---

## 2. Cloud Computers Lifecycle

### Create a Sandbox

Choose the smallest template that fits the job:
- `default` — Debian 13 + Python 3, Node.js, Git, build-essential, `jq`, `curl` (fast ~0.7–1.2s boot)
- `agent-browser` — adds Xvfb + openbox desktop, Chromium, x11vnc (`:5900`), noVNC (`:6080`), `xdotool`, `scrot`, `smortbox-desktop`, Docker, Go, Bun
- `android` — extends `agent-browser` with `adb`, `scrcpy`, and `smortbox-android` (Android 14 container on guest kernel, no nested VM)
- `ci` — extends `default` with `gh`, `jq`, `ripgrep`, `docker-cli`, `rsync`, `zstd`, `openssh-client`

```sh
# Create a standard coding sandbox with pause-on-timeout so work is never lost
id=$(smortbox create --name repo-dev --image default --cpus 2 --memory 2048 --minutes 60 --pause-on-timeout)

# Create a browser-automation sandbox
browser_id=$(smortbox create --name qa-ui --image agent-browser --cpus 4 --memory 8192 --pause-on-timeout)

# Create an offline sandbox or allowlist specific hosts
safe_id=$(smortbox create --name untrusted --no-internet)
pypi_id=$(smortbox create --name py-deps --allow-host pypi.org --allow-host files.pythonhosted.org)
```

### Execute Commands (`exec --stream`)

Commands run as UID `1000` (`sandbox`) in `/work`.

```sh
# Stream stdout/stderr live as it runs (preferred for builds & tests)
smortbox exec "$id" --stream "pytest -q"

# Set working directory, environment variables, and timeout (1..600s)
smortbox exec "$id" --cwd /work/app -e NODE_ENV=test --timeout 300 --stream "npm test"

# Multiple words are passed safely without extra shell splitting
smortbox exec "$id" python3 -c 'print(6 * 7)'
```

HTTP `POST /v1/sandboxes/{id}/exec` supports both shell strings and exact `argv`
arrays (avoiding shell injection/quoting issues), plus SSE streaming:

```json
{
  "argv": ["python3", "-c", "print(6 * 7)"],
  "cwd": "/work",
  "timeout_seconds": 120,
  "stream": true
}
```

### Background Servers & Files

Never run a long-lived server inside `exec` (it will block until timeout). Use
background processes (`start`, `ps`, `logs -f`, `stop`):

```sh
pid=$(smortbox start "$id" --cwd /work/app "npm run dev -- --host 0.0.0.0 --port 3000")
smortbox ps "$id"
smortbox logs "$id" "$pid" --follow
smortbox stop "$id" "$pid"

# Copy files in or out (up to 5 MB per HTTP call)
smortbox cp ./script.py "$id:/work/script.py"
smortbox cp "$id:/tmp/screenshot.png" ./screenshot.png
```

### Pause, Resume & Auto-Wake

Free compute without losing RAM, open terminals, or running dev servers.
Resuming takes **80–180 ms**.

```sh
smortbox pause "$id"
smortbox resume "$id" --minutes 60
smortbox extend "$id" 120
```

Sandboxes created with `--pause-on-timeout` pause automatically on idle instead
of being destroyed, and auto-wake transparently on incoming preview port HTTP
requests or `exec` calls.

### Live CoW Fork (`fork`)

Clone a warm, running sandbox—including RAM, disk, running databases, dev
servers, and browser tabs—into `N` independent microVMs in **~1.5 s** on XFS:

```sh
# Fork 4 parallel copies for A/B experiments or multi-agent racing
smortbox fork "$id" --count 4 --minutes 45
```

### Snapshots (`snapshot`)

Save reusable golden environments (pre-installed dependencies, seeded DBs, warm caches):

```sh
snap=$(smortbox snapshot save "$id" --name app-seeded)
smortbox snapshot ls
new_id=$(smortbox create --name trial-1 --snapshot "$snap" --minutes 60)
smortbox snapshot rm "$snap"
```

### Preview Ports (`ports` / `share`)

Expose an HTTP service running inside the microVM via a secret HTTPS URL:

```sh
# Expose port 3000 (or 6080 for noVNC desktop)
url=$(smortbox share "$id" 3000)
# Alias in Cloud CLI:
smortbox ports add "$id" 3000 --visibility private
smortbox ports ls "$id"
smortbox share "$id" 3000 --remove
```

---

## 3. Virtual Desktop & Android Automation (`desktop`)

### Browser & GUI Desktop (`agent-browser`)

Inside an `agent-browser` sandbox, control the desktop via `/usr/local/bin/smortbox-desktop`:

```sh
# 1. Start Xvfb (:99), openbox, x11vnc (:5900), noVNC (:6080), and Chromium
smortbox exec "$browser_id" "smortbox-desktop start --browser https://example.com"

# 2. Share noVNC so the user can watch or intervene live
smortbox share "$browser_id" 6080

# 3. Drive the UI deterministically
smortbox exec "$browser_id" "smortbox-desktop screenshot /tmp/page.png"
smortbox exec "$browser_id" "smortbox-desktop click 640 360"
smortbox exec "$browser_id" "smortbox-desktop type 'hello smortbox'"
smortbox exec "$browser_id" "smortbox-desktop key Return"

# 4. Retrieve screenshot for visual inspection
smortbox cp "$browser_id:/tmp/page.png" ./page.png

# 5. Stop desktop services cleanly
smortbox exec "$browser_id" "smortbox-desktop stop"
```

### Android 14 (`android`)

Inside an `android` sandbox, run Android 14 directly on the guest kernel (no nested KVM):

```sh
android_id=$(smortbox create --name mobile-qa --image android --cpus 4 --memory 8192 --pause-on-timeout)
smortbox exec "$android_id" --timeout 300 "smortbox-android start"
smortbox exec "$android_id" "smortbox-android mirror"
smortbox share "$android_id" 6080
smortbox exec "$android_id" "smortbox-android screenshot /tmp/android.png"
smortbox exec "$android_id" "adb -s 127.0.0.1:5555 install /work/app-debug.apk"
```

---

## 4. Zero-Secret Sandboxes (`secrets`)

Never copy raw production API keys or private SSH keys into a sandbox filesystem
or environment. Smortbox injects credentials on the **host outbound proxy** so
code inside the microVM never observes plaintext secrets.

### Org Secret Placeholders (`sbsec_...`)

Store secrets in the AES-256-GCM org vault and pass opaque `sbsec_...` tokens
into the sandbox. When outbound HTTP/HTTPS requests hit an allowlisted host,
the host proxy transparently replaces `sbsec_...` with the real secret:

```sh
# Manage org secrets from the host CLI
smortbox secrets set OPENAI_API_KEY --allow-host api.openai.com
smortbox secrets ls
# Use the returned placeholder (e.g. sbsec_9f2a...) inside the sandbox env:
smortbox exec "$id" -e OPENAI_API_KEY=sbsec_9f2a... "python3 run_eval.py"
```

### Per-Sandbox Header Injection

For self-hosted servers, attach host-scoped secret headers at creation time
(reading the value from a host environment variable so it stays out of shell
history):

```sh
export OPENAI_API_KEY="sk-..."
id=$(smortbox create \
  --allow-host api.openai.com \
  --secret api.openai.com:Authorization=OPENAI_API_KEY)

# Inside the sandbox, send requests through the local proxy endpoint:
# http://127.0.0.1:3128/api.openai.com/v1/responses
```

---

## 5. Multi-Harness Runner (`threads`, `teleport`, `side-chat`, `swarms`)

Smortbox orchestrates any coding agent harness (Claude Code, Codex, OpenCode,
Pi, Gemini CLI, Cursor, Hermes) using your own subscriptions (**BYOS · $0 AI markup**)
across Local, Git Worktrees, or Cloud microVMs.

### Threads (`threads`)

Start, inspect, and steer isolated agent threads:

```sh
# Launch a thread in a cloud microVM or local git worktree
smortbox threads create --harness claude --runtime cloud --template default --repo . --prompt "Implement caching layer with unit tests"
smortbox threads ls
smortbox threads logs <thread-id> --follow
smortbox threads send <thread-id> "Also add benchmark coverage"
```

### Live Local <-> Cloud Teleport (`teleport`)

Freeze a running agent thread, bundle its native session transcript + Git diff
(staged and unstaged changes), and resume live on the other side:

```sh
# Move a local laptop thread into an isolated cloud Firecracker microVM
smortbox teleport <thread-id> --to cloud --template agent-browser

# Pull a cloud thread back onto your local machine / BloodUI cockpit
smortbox teleport <thread-id> --to local
```

### Side-Chat (`side-chat`)

Open a read-only or advisory side conversation against an active thread or
sandbox (e.g., ask a second harness to review a diff, explain a stack trace, or
check security) without interrupting or polluting the main thread context:

```sh
smortbox side-chat <thread-id> --harness codex "Audit the current diff for race conditions"
```

### VM-Forked Zerg Swarms (`swarms`)

Warm one sandbox once (dependencies installed, DB migrated, dev server up),
then CoW-fork it into `N` parallel agent microVMs racing on independent
branches or strategies:

```sh
# Launch a 4-agent swarm forked from a warm sandbox
smortbox swarms launch \
  --from-sandbox "$id" \
  --count 4 \
  --harnesses claude,codex,opencode,gemini \
  --prompt "Fix flaky checkout test and ensure full test suite passes" \
  --verify "npm test"

smortbox swarms status <swarm-id>
smortbox swarms diff <swarm-id>
smortbox swarms pick <swarm-id> <winner-branch>
```

---

## 6. Reliability & Safety Rules for Agents

1. **Always send `Idempotency-Key`** on mutating HTTP `POST` requests (`create`,
   `fork`, `snapshot`, `exec`, `agent-signup`) so network retries never create
   duplicate VMs or double-run side effects.
2. **Always send `X-Confirm-Delete: <id>`** on destructive HTTP `DELETE`
   requests (`/v1/sandboxes/{id}`, `/v1/snapshots/{id}`). Never delete a
   sandbox without confirming its exact ID.
3. **Prefer `pause` over `rm`** when the user or downstream workflow may inspect
   artifacts, logs, or continue debugging—paused sandboxes consume zero compute
   and resume in <200 ms.
4. **Use `start` for servers, `exec --stream` for finite commands**—never leave
   a daemon blocking an `exec` request.
5. **Respect `interrupted` errors**—if a sandbox is forked or snapshotted while
   an `exec` request is in flight, verify command state before blindly retrying.
6. **Keep secrets out of the VM**—use `sbsec_...` placeholders or `--secret`
   proxy injection and `--allow-host` egress restrictions whenever handling
   credentials or untrusted code.
7. **Clean up ephemeral sandboxes** when a task is completely finished (`smortbox rm "$id"`).
