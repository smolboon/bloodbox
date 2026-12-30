# Smortbox Desktop Cockpit (`smortbox-desktop`)

`smortbox-desktop` (`rust/desktop`) is Smortbox's GPU-accelerated native desktop cockpit built on [Mail-0/BloodUI](https://github.com/Mail-0/BloodUI) (vendored in `third_party/BloodUI`, exposing a `gpui`-compatible retained scene graph and input system). It unifies multi-harness local/worktree/cloud coding agents, interactive terminals, Git diff review with host-signed commits, live graphical desktop/Android sandboxes, Firecracker fleet controls, scheduled automation loops, and the Smortbox Cloud control plane in one fast native window.

---

## Architecture & BloodUI Foundation

- **Framework**: `Mail-0/BloodUI` (`third_party/BloodUI`) provides GPU-accelerated retained layout, styled divs, focus handles, action keybindings (`key_context("Cockpit")`), and deterministic headless testing (`TestAppContext`).
- **Source Layout**:
  - `rust/desktop/src/main.rs` — CLI entry point (`--headless`, `--headless-live`, `--smoke`, and interactive GPU window) plus headless verification scenarios.
  - `rust/desktop/src/state.rs` — cockpit state machine, live HTTP sync adapters (`smortbox-runner`, `smortbox` node, `smortbox-cloud`), and offline Local Demo fallback.
  - `rust/desktop/src/ui.rs` — BloodUI view tree, sidebar, command bar, 7 workspace tabs, inline Command Guard banners, text input handlers, and keyboard shortcuts.
- **Zero-Markup Local Cockpit**: Running Local and Git Worktree threads in `smortbox-desktop` is MIT open source and free forever with Bring-Your-Own-Subscription (BYOS) across all 7 harnesses (`Claude Code`, `Codex`, `OpenCode`, `Pi`, `Gemini`, `Cursor`, `Hermes`).

---

## The 7 Workspace Tabs

| Tab | Element ID | Purpose |
|---|---|---|
| **Chat** | `tab-chat` | Multi-harness thread timeline, real keyboard prompt composer, Side-Chat split pane, **Checkpoints & Fork Bar** (`checkpoint-fork-bar`: `checkpoint-save-btn`, `checkpoint-restore-btn`, `thread-fork-btn`), sidebar **Thread Search & Archive** (`thread-search-input`, `archive-thread-btn`, `toggle-archived-btn`), Streamer Mode secret redaction, 1-click Local ↔ Cloud Teleport, **Export Markdown** (`export-thread-btn` + `export-preview-bar`), and 3x Zerg Swarm launch |
| **Terminal** | `tab-terminal` | Interactive command runner for the active thread/sandbox with inline Command Guard `Block` and `Ask` (Approve / Dismiss) banners |
| **Diffs** | `tab-diffs` | Working-tree changed file list with **selective per-file staging checkboxes** (`diff-file-{i}` `[x]`/`[ ]`), **Checkpoints & Fork Bar**, unified diff inspection, keyboard-editable `commit-msg-input`, and 1-click host-only Ed25519 **Sign & Commit** (`diff-commit`, committing only staged paths) |
| **Computer** | `tab-computer` | Live graphical desktop, Android (`scrcpy`), and **Blood Browser** card (`blood-browser-card`): Start Desktop, Screenshot capture, **Take Control** toggle, live **Blood Browser daemon Start/Stop toggle** (`browser-daemon-toggle`), keyboard-editable `browser-url-input`, URL render, and `sbcdp_v1` CDP token minter |
| **Fleet** | `tab-fleet` | Live Firecracker microVM inventory with ~100 ms **Pause / Resume**, ~1.5 s XFS **Live CoW Fork**, **Live 3-Service Metrics Strip** (`cluster-metrics-strip` scraping Node, Cloud & Runner `/metrics`), and **Org Templates Launch Panel** (`cloud-templates-panel`, `template-launch-{idx}`) |
| **Loops** | `tab-loops` | Scheduled Automation loops list, cadence/harness metadata, run counts, and immediate **Run Now** trigger |
| **Cloud** | `tab-cloud` | Smortbox Cloud control plane dashboard: org plan & microdollar credit balance, **Org Templates Launch Panel**, scoped API keys, keyboard-editable `claim-code-input` for autonomous agent claim approvals, **BYOS Credential Vault UI** (`byos-vault-panel` — list/store/revoke provider keys via `/v1/credentials` without exposing plaintext secrets), fleet nodes, and immutable audit logs |

---

## Keyboard Controls & Shortcuts

### BloodUI Command Palette (`Cmd/Ctrl+K`)

Press **`Cmd+K`** (macOS) or **`Ctrl+K`** (Linux/Windows)—or click `palette-btn` in the top bar—from any tab or input to open the fuzzy **Command Palette**:
- Type to filter tabs and cockpit actions (e.g., `teleport`, `fleet`, `export`, `streamer`).
- Press **`Enter`** (or click `palette-item-0`) to execute the top matching command and close the palette.
- Press **`Escape`** to clear the search query first, and **`Escape`** again (or `Cmd/Ctrl+K`) to close the palette.

### Global Cockpit Shortcuts

Active whenever no text input or the Command Palette is focused (`key_context("Cockpit")`):

| Key | Action | Description |
|---|---|---|
| `Cmd/Ctrl+K` | `ToggleCommandPalette` | Open or close the fuzzy BloodUI Command Palette from anywhere |
| `Enter` | `SendPrompt` | Submit the current prompt (Chat tab) or shell command (Terminal tab) |
| `t` | `TeleportThread` | Live Local ↔ Cloud Teleport for the active thread |
| `s` | `ToggleStreamerMode` | Toggle Streamer Mode to mask API keys and sensitive tokens on screen |
| `c` | `ToggleSideChat` | Open or close the advisory Side-Chat split pane |
| `h` | `CycleHarness` | Cycle the active thread's coding agent harness (`Claude Code → Codex → OpenCode → Pi → Gemini → Cursor → Hermes`) |
| `z` | `SpawnZergSwarm` | Spawn a 3x parallel multi-harness Zerg Swarm |

### Keyboard-Editable Input Controls (8 FocusHandles)

`smortbox-desktop` supports full native keyboard entry across all **8** editable inputs without triggering single-key global shortcuts while focused:
- `composer-input` (Chat prompt composer)
- `terminal-input` (Terminal shell runner)
- `side-chat-input` (Advisory Side-Chat composer)
- `commit-msg-input` (Diffs host-signed commit message)
- `claim-code-input` (Cloud agent self-signup claim code)
- `browser-url-input` (Computer Blood Browser URL bar)
- `palette-input` (Fuzzy Command Palette `Cmd/Ctrl+K`)
- `thread-search-input` (Sidebar live thread filter & search)

Click any input to focus keyboard entry:
- Printable characters and `Space` append directly to the active draft.
- `Backspace` deletes the last character.
- `Enter` / `Return` submits the active input (running Command Guard evaluation first in Terminal mode).
- `Escape` follows a progressive unwind:
  1. If a Command Guard banner is visible, dismisses it.
  2. Otherwise, if the current draft is non-empty, clears the draft.
  3. Otherwise, returns focus to the cockpit root so single-key shortcuts (`t`, `s`, `c`, `h`, `z`) become active again.

---

## Live Sync Configuration (Environment Variables)

On launch, `smortbox-desktop` attempts to sync with your running local or remote Smortbox services. When services are reachable, the status badge switches to **`LIVE`**; if none are reachable, the cockpit falls back cleanly to **Local Demo** mode so you can still explore the UI offline.

| Variable | Default | Purpose |
|---|---|---|
| `SMORTBOX_RUNNER_URL` | `http://127.0.0.1:8095` | `smortbox-runner` URL for threads, prompts, Teleport, swarms, diffs, signed commits, and loops |
| `SMORTBOX_URL` | `http://127.0.0.1:8080` | `smortbox` node API URL for Firecracker Fleet controls and Computer desktop sessions |
| `SMORTBOX_CLOUD_URL` | `http://127.0.0.1:8090` | `smortbox-cloud` control plane URL for the Cloud tab (usage, credits, keys, claims, audit logs) |
| `SMORTBOX_API_KEY` | *(optional)* | Bearer / `X-API-Key` credential for authenticated node, cloud, and runner endpoints |
| `SMORTBOX_RUNNER_TOKEN` | *(optional)* | Dedicated runner auth token (overrides `SMORTBOX_API_KEY` for runner calls) |

Launch interactively:
```sh
SMORTBOX_RUNNER_URL=http://127.0.0.1:8095 \
SMORTBOX_URL=http://127.0.0.1:8080 \
SMORTBOX_CLOUD_URL=http://127.0.0.1:8090 \
SMORTBOX_API_KEY=sbk_... \
cargo run --manifest-path rust/Cargo.toml -p smortbox-desktop
```

---

## Verification Modes (`--headless`, `--headless-live`, `--smoke`)

`smortbox-desktop` includes built-in headless verification harnesses powered by BloodUI's `TestAppContext` so CI and agents can exercise real layout bounds, mouse clicks, and keyboard events without an X11/Wayland/macOS display server:

- **Offline Headless E2E (`--headless`)**:
  ```sh
  cargo run --manifest-path rust/Cargo.toml -p smortbox-desktop -- --headless
  ```
  Boots the cockpit in deterministic mode, verifies scene batch/quad counts, clicks through every tab, tests all **8** keyboard-editable inputs (`composer`, `terminal`, `side-chat`, `commit-msg`, `claim-code`, `browser-url`, `palette`, `thread-search`), tests Command Guard `Block` (`rm -rf ~`) and `Ask` + Approve (`git push --force`), runs Local → Cloud → Local Teleport, triggers selective Diffs Sign & Commit, saves & restores Checkpoints and forks a thread, exercises Thread Search + Archive/Unarchive, spawns a 3x Zerg swarm, toggles Computer Start/Screenshot/Take Control & Blood Browser daemon, tests Fleet Pause/Resume/Fork, launches an Org Template, inspects the Live 3-Service Metrics Strip, and runs an Automation Loop.

- **Live-Synced Headless E2E (`--headless-live`)**:
  ```sh
  SMORTBOX_RUNNER_URL=http://127.0.0.1:8095 \
  SMORTBOX_URL=http://127.0.0.1:8080 \
  SMORTBOX_CLOUD_URL=http://127.0.0.1:8090 \
  SMORTBOX_API_KEY="$SMORTBOX_API_KEY" \
  cargo run --manifest-path rust/Cargo.toml -p smortbox-desktop -- --headless-live
  ```
  Boots against live running Smortbox services, asserts the `LIVE` connection badge, verifies synced threads and sandboxes, and exercises full tab navigation against real backend state.

- **GPU Window Smoke Test (`--smoke`)**:
  ```sh
  cargo run --manifest-path rust/Cargo.toml -p smortbox-desktop -- --smoke
  ```
  Opens the native GPU window, initializes the BloodUI scene, and exits cleanly.
