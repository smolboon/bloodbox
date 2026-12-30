#!/usr/bin/env node
import { spawnSync } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import readline from "node:readline/promises";
import { fileURLToPath } from "node:url";

import { DEFAULT_API_URL, runMcpCommand } from "../src/mcp-init.mjs";
import {
  DEFAULT_LOCAL_CLOUD_URL,
  DEFAULT_RUNNER_URL,
  runBrowserCommand,
  runClaimCommand,
  runCloudCommand,
  runDoctorCommand,
  runOrgCommand,
  runRunnerCommand,
  runSshCommand,
  runStatusCommand,
  runSwarmCommand,
  runTeleportCommand,
  runTemplateCommand,
} from "../src/platform-cli.mjs";
import { installSkills, runSkillsCommand } from "../src/skills.mjs";

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
const PKG_PATH = path.resolve(__dirname, "..", "package.json");
const PKG = JSON.parse(fs.readFileSync(PKG_PATH, "utf8"));

export function rootHelpText() {
  return `smortbox ${PKG.version} — Cloud computers & multi-harness AI coding agents

Usage:
  smortbox <command> [options]

Onboarding & Agent Setup (built-in, zero dependencies):
  sh [options]                 Guided onboarding: check/provision auth, install
                               agent skills, and spawn/connect to a sandbox
  login [--agent]              Authenticate or run autonomous agent self-signup
  skills install [options]     Install skills/smortbox/SKILL.md into agent skill dirs
  mcp init <client> [options]  Write/merge MCP JSON config for claude, cursor,
                               codex, opencode, or antigravity

Cloud Control Plane & Multi-Harness Runner (built-in, zero dependencies):
  status [options]             Show live reachability & telemetry for Cloud, Node, & Runner
  cloud <subcmd> [options]     Cloud ops (metrics, health, rotate-key, usage-export, drain-node)
  template <subcmd> [options]  Manage reusable org sandbox templates (list, create, get, delete)
  browser <op> [url] [opts]    Drive Blood Browser (render, markdown, screenshot, pdf, extract, eval, cdp, cdp-discovery, cdp-url)
  runner <subcmd> [options]    Drive runner (exec, approvals, credentials, browse, update, search, export, runs, threads, checkpoint, checkpoints, restore, fork, files, file, metrics)
  ssh <sandbox-id> [options]   Mint ephemeral Ed25519 SSH token & ssh command
  claim <code> [options]       Approve or deny an agent self-signup claim code
  org <subcmd> [options]       Manage org usage, credits, audit, keys, & members
  teleport <id> --to <mode>    Live Local <-> Cloud Teleport of a runner thread
  swarm "<prompt>" [options]   Spawn a parallel Zerg multi-harness (or forked) swarm
  doctor [options]             Diagnose credentials, skills, binary, & /healthz

Cloud Computers & Local Node (forwarded to native \`smortbox\` binary when installed):
  create, ls, exec, shell, fork, pause, resume, snapshot, ports, share,
  start, ps, logs, stop, cp, extend, rm, top, secrets, threads,
  side-chat, swarms, serve

Global options:
  -h, --help                   Show this help
  -v, --version                Show CLI wrapper version

Environment:
  SMORTBOX_API_KEY             API key (sbk_... or self-hosted admin key)
  SMORTBOX_URL                 Node/API base URL (default: ${DEFAULT_API_URL})
  SMORTBOX_CLOUD_URL           Cloud control plane URL (default: ${DEFAULT_API_URL}; local ${DEFAULT_LOCAL_CLOUD_URL})
  SMORTBOX_RUNNER_URL          Multi-harness runner URL (default: ${DEFAULT_RUNNER_URL})
  SMORTBOX_BIN                 Explicit path to the native smortbox binary

Docs: https://smortbox.dev/llms.txt
`;
}

function shHelpText() {
  return `Usage: smortbox sh [options]

Guided Smortbox onboarding:
  1. Checks SMORTBOX_API_KEY (or saved credentials), or runs \`--agent\` claim flow
  2. Installs agent skills into ~/.claude/skills/smortbox, ~/.agents/skills/smortbox,
     and ~/.gemini/config/skills/smortbox (unless --no-skills)
  3. Spawns or connects to a Smortbox Firecracker microVM

Options:
  --agent                 Run autonomous agent self-signup (issues sbk_... + claim URL)
  --no-skills             Skip installing agent skills
  --id <sandbox-id>       Connect to an existing sandbox instead of creating one
  --name <name>           Sandbox name (default: smortbox-sh)
  --template <name>       Template/image: default, agent-browser, android, ci
  --image <name>          Alias for --template
  --cpus <n>              vCPU count (default: 2)
  --memory-mb <mb>        Memory in MB (default: 2048)
  --url <url>             Smortbox API base URL (default: ${DEFAULT_API_URL})
  --home <path>           Override home directory (useful for testing)
  --dry-run               Run checks and print onboarding plan without network calls
  -y, --yes               Non-interactive mode
  -h, --help              Show this help
`;
}

function loginHelpText() {
  return `Usage: smortbox login [options]

Authenticate with Smortbox Cloud or self-hosted server.

Options:
  --agent                 Autonomous agent self-signup (returns sbk_... + claim URL)
  --agent-name <name>     Identifier for the calling agent (default: smortbox-cli)
  --api-key <key>         Save an existing API key to ~/.config/smortbox/credentials.json
  --url <url>             API base URL (default: ${DEFAULT_API_URL})
  --home <path>           Override home directory
  --dry-run               Print signup request details without sending network traffic
  -h, --help              Show this help
`;
}

function takeValue(args, index, flag) {
  const value = args[index + 1];
  if (value === undefined || value.startsWith("-")) {
    throw new Error(`${flag} requires a value`);
  }
  return value;
}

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

function saveCredentials(homeDir, payload) {
  const filePath = credentialsFilePath(homeDir);
  fs.mkdirSync(path.dirname(filePath), { recursive: true });
  fs.writeFileSync(filePath, `${JSON.stringify(payload, null, 2)}\n`, {
    encoding: "utf8",
    mode: 0o600,
  });
  try {
    fs.chmodSync(filePath, 0o600);
  } catch {
    // Best effort on non-POSIX filesystems.
  }
  return filePath;
}

function isExecutableFile(filePath) {
  try {
    const stat = fs.statSync(filePath);
    if (!stat.isFile()) return false;
    fs.accessSync(filePath, fs.constants.X_OK);
    return true;
  } catch {
    return false;
  }
}

function safeRealpath(filePath) {
  try {
    return fs.realpathSync(filePath);
  } catch {
    return path.resolve(filePath);
  }
}

/**
 * Finds the native `smortbox` executable on PATH (or SMORTBOX_BIN) while
 * excluding this Node wrapper script so forwarding can never recurse.
 */
export function findNativeBinary(env = process.env) {
  const selfReal = safeRealpath(__filename);

  if (env.SMORTBOX_BIN) {
    const explicit = path.resolve(env.SMORTBOX_BIN);
    if (isExecutableFile(explicit) && safeRealpath(explicit) !== selfReal) {
      return explicit;
    }
    return null;
  }

  const pathEnv = env.PATH || "";
  const candidateNames = process.platform === "win32"
    ? ["smortbox.exe", "smortbox.cmd", "smortbox"]
    : ["smortbox"];

  for (const dir of pathEnv.split(path.delimiter)) {
    if (!dir) continue;
    for (const name of candidateNames) {
      const candidate = path.join(dir, name);
      if (!isExecutableFile(candidate)) continue;
      if (safeRealpath(candidate) === selfReal) continue;
      return candidate;
    }
  }
  return null;
}

async function performAgentSignup({ baseUrl, agentName, homeDir, dryRun, stdout }) {
  const endpoint = `${baseUrl.replace(/\/+$/, "")}/v1/auth/agent-signup`;
  const idempotencyKey = crypto.randomUUID();

  if (dryRun) {
    stdout.write(`[dry-run] POST ${endpoint} (agent_name=${agentName}, Idempotency-Key=${idempotencyKey})\n`);
    return {
      api_key: "sbk_dry_run_preview",
      claim_url: "https://smortbox.dev/claim/DRY-RUN",
      claim_code: "DRY-RUN",
    };
  }

  const response = await fetch(endpoint, {
    method: "POST",
    headers: {
      "Content-Type": "application/json",
      "Idempotency-Key": idempotencyKey,
    },
    body: JSON.stringify({
      agent_name: agentName,
      capabilities: ["sandboxes", "exec", "fork"],
    }),
  });

  const text = await response.text();
  let data = {};
  try {
    data = text ? JSON.parse(text) : {};
  } catch {
    data = { message: text };
  }

  if (!response.ok) {
    throw new Error(
      `agent signup failed (${response.status}): ${data.message || response.statusText}`,
    );
  }

  if (data.api_key) {
    const savedAt = saveCredentials(homeDir, {
      api_key: data.api_key,
      url: baseUrl,
      agent_id: data.agent_id ?? null,
      claim_url: data.claim_url ?? null,
      claim_code: data.claim_code ?? null,
      created_at: new Date().toISOString(),
    });
    stdout.write(`Agent key saved to ${savedAt}\n`);
  }
  if (data.claim_url) {
    stdout.write(`Claim URL:  ${data.claim_url}\n`);
  }
  if (data.claim_code) {
    stdout.write(`Claim Code: ${data.claim_code}\n`);
  }
  return data;
}

async function runLoginCommand(args, io) {
  const { stdout, env } = io;
  let agent = false;
  let agentName = "smortbox-cli";
  let apiKey;
  let baseUrl = env.SMORTBOX_URL || DEFAULT_API_URL;
  let homeDir = os.homedir();
  let dryRun = false;

  for (let i = 0; i < args.length; i += 1) {
    const arg = args[i];
    if (arg === "-h" || arg === "--help") {
      stdout.write(loginHelpText());
      return 0;
    }
    if (arg === "--agent") {
      agent = true;
    } else if (arg === "--dry-run") {
      dryRun = true;
    } else if (arg === "--agent-name") {
      agentName = takeValue(args, i, "--agent-name");
      i += 1;
    } else if (arg === "--api-key") {
      apiKey = takeValue(args, i, "--api-key");
      i += 1;
    } else if (arg === "--url") {
      baseUrl = takeValue(args, i, "--url");
      i += 1;
    } else if (arg === "--home") {
      homeDir = takeValue(args, i, "--home");
      i += 1;
    } else {
      throw new Error(`unknown option for login: ${arg}`);
    }
  }

  if (agent) {
    await performAgentSignup({ baseUrl, agentName, homeDir, dryRun, stdout });
    return 0;
  }

  const keyToSave = apiKey || env.SMORTBOX_API_KEY;
  if (!keyToSave) {
    throw new Error(
      "provide --api-key <key>, set SMORTBOX_API_KEY, or run `smortbox login --agent`",
    );
  }

  if (dryRun) {
    stdout.write(`[dry-run] would save credentials to ${credentialsFilePath(homeDir)}\n`);
    return 0;
  }

  const savedAt = saveCredentials(homeDir, {
    api_key: keyToSave,
    url: baseUrl,
    updated_at: new Date().toISOString(),
  });
  stdout.write(`Saved Smortbox credentials to ${savedAt}\n`);
  return 0;
}

async function createSandboxViaApi({ baseUrl, apiKey, name, template, cpus, memoryMb }) {
  const response = await fetch(`${baseUrl.replace(/\/+$/, "")}/v1/sandboxes`, {
    method: "POST",
    headers: {
      "Content-Type": "application/json",
      Authorization: `Bearer ${apiKey}`,
      "X-API-Key": apiKey,
      "Idempotency-Key": crypto.randomUUID(),
    },
    body: JSON.stringify({
      name,
      image: template,
      cpus,
      memory_mb: memoryMb,
      pause_on_timeout: true,
    }),
  });
  const text = await response.text();
  let data = {};
  try {
    data = text ? JSON.parse(text) : {};
  } catch {
    data = { message: text };
  }
  if (!response.ok) {
    throw new Error(
      `failed to create sandbox (${response.status}): ${data.message || response.statusText}`,
    );
  }
  return data;
}

async function runHttpExecRepl({ baseUrl, apiKey, sandboxId, stdout, stderr, stdin }) {
  stdout.write(`Connected to sandbox ${sandboxId} (HTTP exec mode; type "exit" to disconnect)\n`);
  const rl = readline.createInterface({ input: stdin, output: stdout });
  try {
    while (true) {
      const line = await rl.question(`smortbox:${sandboxId.slice(0, 8)}$ `);
      const trimmed = line.trim();
      if (!trimmed) continue;
      if (trimmed === "exit" || trimmed === "quit") break;

      const response = await fetch(
        `${baseUrl.replace(/\/+$/, "")}/v1/sandboxes/${encodeURIComponent(sandboxId)}/exec`,
        {
          method: "POST",
          headers: {
            "Content-Type": "application/json",
            Authorization: `Bearer ${apiKey}`,
            "X-API-Key": apiKey,
          },
          body: JSON.stringify({ command: line }),
        },
      );
      const data = await response.json();
      if (!response.ok) {
        stderr.write(`smortbox: ${data.message || response.statusText}\n`);
        continue;
      }
      if (data.stdout) stdout.write(data.stdout);
      if (data.stderr) stderr.write(data.stderr);
    }
  } finally {
    rl.close();
  }
}

async function runShCommand(args, io) {
  const { stdout, stderr, stdin, env } = io;
  let agent = false;
  let noSkills = false;
  let sandboxId;
  let name = "smortbox-sh";
  let template = "default";
  let cpus = 2;
  let memoryMb = 2048;
  let baseUrl = env.SMORTBOX_URL || DEFAULT_API_URL;
  let homeDir = os.homedir();
  let dryRun = false;

  for (let i = 0; i < args.length; i += 1) {
    const arg = args[i];
    if (arg === "-h" || arg === "--help") {
      stdout.write(shHelpText());
      return 0;
    }
    if (arg === "--agent") {
      agent = true;
    } else if (arg === "--no-skills") {
      noSkills = true;
    } else if (arg === "--dry-run") {
      dryRun = true;
    } else if (arg === "-y" || arg === "--yes") {
      // Non-interactive mode is already the default for `smortbox sh`.
    } else if (arg === "--id") {
      sandboxId = takeValue(args, i, "--id");
      i += 1;
    } else if (arg === "--name") {
      name = takeValue(args, i, "--name");
      i += 1;
    } else if (arg === "--template" || arg === "--image") {
      template = takeValue(args, i, arg);
      i += 1;
    } else if (arg === "--cpus") {
      cpus = Number.parseInt(takeValue(args, i, "--cpus"), 10);
      i += 1;
    } else if (arg === "--memory-mb" || arg === "--memory") {
      memoryMb = Number.parseInt(takeValue(args, i, arg), 10);
      i += 1;
    } else if (arg === "--url") {
      baseUrl = takeValue(args, i, "--url");
      i += 1;
    } else if (arg === "--home") {
      homeDir = takeValue(args, i, "--home");
      i += 1;
    } else {
      throw new Error(`unknown option for sh: ${arg}`);
    }
  }

  // Step 1: Credentials check or --agent self-signup flow
  let apiKey = env.SMORTBOX_API_KEY;
  const saved = !apiKey ? readSavedCredentials(homeDir) : null;
  if (!apiKey && saved?.api_key) {
    apiKey = saved.api_key;
    if (!env.SMORTBOX_URL && saved.url) {
      baseUrl = saved.url;
    }
  }

  if (!apiKey && agent) {
    const signup = await performAgentSignup({
      baseUrl,
      agentName: "smortbox-sh",
      homeDir,
      dryRun,
      stdout,
    });
    apiKey = signup.api_key;
  }

  // Step 2: Install agent skills unless --no-skills
  if (!noSkills) {
    await installSkills({
      homeDir,
      yes: true,
      dryRun,
      stdout,
      stderr,
      stdin,
    });
  }

  if (!apiKey) {
    stderr.write(
      "smortbox: no SMORTBOX_API_KEY configured.\n"
      + "  - Run `npx smortbox@latest sh --agent` for autonomous agent self-signup + human claim link\n"
      + "  - Or export SMORTBOX_API_KEY=sbk_... and re-run `npx smortbox@latest sh`\n",
    );
    return 1;
  }

  // Step 3: Spawn or connect to a sandbox
  const nativeBin = findNativeBinary(env);
  if (dryRun) {
    stdout.write(
      `[dry-run] auth=ok url=${baseUrl} template=${template} name=${name} native_bin=${nativeBin ?? "none"}\n`,
    );
    return 0;
  }

  const childEnv = {
    ...env,
    SMORTBOX_API_KEY: apiKey,
    SMORTBOX_URL: baseUrl,
  };

  if (nativeBin) {
    let targetId = sandboxId;
    if (!targetId) {
      const created = spawnSync(
        nativeBin,
        [
          "create",
          "--name",
          name,
          "--image",
          template,
          "--cpus",
          String(cpus),
          "--memory",
          String(memoryMb),
          "--pause-on-timeout",
        ],
        { encoding: "utf8", env: childEnv },
      );
      if (created.status !== 0) {
        if (created.stderr) stderr.write(created.stderr);
        return created.status ?? 1;
      }
      targetId = created.stdout.trim();
      stdout.write(`Created sandbox ${targetId}\n`);
    }
    const shellProc = spawnSync(nativeBin, ["shell", targetId], {
      stdio: "inherit",
      env: childEnv,
    });
    return shellProc.status ?? 0;
  }

  const targetId = sandboxId
    ?? (await createSandboxViaApi({ baseUrl, apiKey, name, template, cpus, memoryMb })).id;
  stdout.write(`Sandbox ready: ${targetId}\n`);

  if (stdin && stdin.isTTY) {
    await runHttpExecRepl({ baseUrl, apiKey, sandboxId: targetId, stdout, stderr, stdin });
  }
  return 0;
}

function forwardToNative(args, io) {
  const { stderr, env } = io;
  const nativeBin = findNativeBinary(env);
  if (!nativeBin) {
    const cmd = args[0] || "<command>";
    stderr.write(
      `smortbox: native \`smortbox\` binary not found on PATH for \`smortbox ${cmd}\`.\n`
      + "Install the native binary from https://github.com/smolboon/smortbox/releases\n"
      + "or set SMORTBOX_BIN=/path/to/smortbox.\n"
      + "Built-in wrapper commands available now: sh, login, skills install, mcp init, status, cloud, template, browser, runner, ssh, claim, org, teleport, swarm, doctor.\n",
    );
    return 127;
  }

  const result = spawnSync(nativeBin, args, {
    stdio: "inherit",
    env,
  });
  if (result.error) {
    stderr.write(`smortbox: failed to execute ${nativeBin}: ${result.error.message}\n`);
    return 1;
  }
  return result.status ?? (result.signal ? 128 : 0);
}

export async function main(argv = process.argv.slice(2), io = {}) {
  const resolvedIo = {
    stdout: io.stdout ?? process.stdout,
    stderr: io.stderr ?? process.stderr,
    stdin: io.stdin ?? process.stdin,
    env: io.env ?? process.env,
  };

  if (
    argv.length === 0
    || argv[0] === "-h"
    || argv[0] === "--help"
    || argv[0] === "help"
  ) {
    resolvedIo.stdout.write(rootHelpText());
    return 0;
  }

  if (argv[0] === "-v" || argv[0] === "--version") {
    resolvedIo.stdout.write(`${PKG.version}\n`);
    return 0;
  }

  const [command, ...rest] = argv;
  try {
    switch (command) {
      case "sh":
        return await runShCommand(rest, resolvedIo);
      case "login":
        return await runLoginCommand(rest, resolvedIo);
      case "skills":
        return await runSkillsCommand(rest, resolvedIo);
      case "mcp":
        return runMcpCommand(rest, resolvedIo);
      case "status":
        return await runStatusCommand(rest, resolvedIo);
      case "cloud":
        return await runCloudCommand(rest, resolvedIo);
      case "template":
        return await runTemplateCommand(rest, resolvedIo);
      case "browser":
        return await runBrowserCommand(rest, resolvedIo);
      case "runner":
        return await runRunnerCommand(rest, resolvedIo);
      case "ssh":
        return await runSshCommand(rest, resolvedIo);
      case "claim":
        return await runClaimCommand(rest, resolvedIo);
      case "org":
        return await runOrgCommand(rest, resolvedIo);
      case "teleport":
        return await runTeleportCommand(rest, resolvedIo);
      case "swarm":
        return await runSwarmCommand(rest, resolvedIo);
      case "doctor":
        return await runDoctorCommand(rest, { ...resolvedIo, findNativeBinary });
      default:
        return forwardToNative(argv, resolvedIo);
    }
  } catch (error) {
    resolvedIo.stderr.write(`smortbox: ${error.message}\n`);
    return 1;
  }
}

const isEntrypoint = process.argv[1]
  && safeRealpath(process.argv[1]) === safeRealpath(__filename);

if (isEntrypoint) {
  const exitCode = await main();
  process.exit(exitCode);
}
