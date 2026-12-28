import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import fs from "node:fs";
import http from "node:http";
import os from "node:os";
import path from "node:path";
import { describe, it } from "node:test";
import { fileURLToPath } from "node:url";

import { DEFAULT_HOSTED_MCP_URL, DEFAULT_STDIO_COMMAND, SUPPORTED_CLIENTS } from "../src/mcp-init.mjs";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const CLI_BIN = path.resolve(__dirname, "..", "bin", "smortbox.mjs");
const CANONICAL_SKILL = path.resolve(__dirname, "..", "..", "..", "skills", "smortbox", "SKILL.md");

function makeTmpDir(prefix = "smortbox-cli-test-") {
  return fs.mkdtempSync(path.join(os.tmpdir(), prefix));
}

function runCli(args, { env = {}, cwd } = {}) {
  const mergedEnv = {
    ...process.env,
    SMORTBOX_BIN: "",
    ...env,
  };
  if (mergedEnv.SMORTBOX_BIN === "") {
    delete mergedEnv.SMORTBOX_BIN;
  }
  return spawnSync(process.execPath, [CLI_BIN, ...args], {
    encoding: "utf8",
    env: mergedEnv,
    cwd,
  });
}

function runCliAsync(args, { env = {}, cwd } = {}) {
  const mergedEnv = {
    ...process.env,
    SMORTBOX_BIN: "",
    ...env,
  };
  if (mergedEnv.SMORTBOX_BIN === "") {
    delete mergedEnv.SMORTBOX_BIN;
  }
  return new Promise((resolve, reject) => {
    const child = spawn(process.execPath, [CLI_BIN, ...args], {
      env: mergedEnv,
      cwd,
    });
    let stdout = "";
    let stderr = "";
    child.stdout.on("data", (chunk) => {
      stdout += chunk;
    });
    child.stderr.on("data", (chunk) => {
      stderr += chunk;
    });
    child.on("error", reject);
    child.on("close", (status) => resolve({ status, stdout, stderr }));
  });
}

describe("smortbox CLI --help and --version", () => {
  it("prints root help for --help, -h, and empty args", () => {
    for (const args of [["--help"], ["-h"], []]) {
      const res = runCli(args);
      assert.equal(res.status, 0, `expected exit 0 for ${JSON.stringify(args)}: ${res.stderr}`);
      assert.match(res.stdout, /smortbox \d+\.\d+\.\d+/);
      assert.match(res.stdout, /sh \[options\]/);
      assert.match(res.stdout, /skills install/);
      assert.match(res.stdout, /mcp init/);
      assert.match(res.stdout, /browser <op>/);
      assert.match(res.stdout, /ssh <sandbox-id>/);
      assert.match(res.stdout, /claim <code>/);
      assert.match(res.stdout, /org <subcmd>/);
      assert.match(res.stdout, /teleport <id>/);
      assert.match(res.stdout, /swarm "<prompt>"/);
      assert.match(res.stdout, /doctor \[options\]/);
      assert.match(res.stdout, /https:\/\/smortbox\.dev\/llms\.txt/);
    }
  });

  it("prints subcommand help for sh, skills, mcp, login, and Wave 3 platform commands", () => {
    for (const args of [
      ["sh", "--help"],
      ["skills", "--help"],
      ["skills", "install", "--help"],
      ["mcp", "--help"],
      ["mcp", "init", "--help"],
      ["login", "--help"],
      ["browser", "--help"],
      ["ssh", "--help"],
      ["claim", "--help"],
      ["org", "--help"],
      ["teleport", "--help"],
      ["swarm", "--help"],
      ["doctor", "--help"],
    ]) {
      const res = runCli(args);
      assert.equal(res.status, 0, `expected exit 0 for ${args.join(" ")}: ${res.stderr}`);
      assert.match(res.stdout, /Usage: smortbox/);
    }
  });

  it("prints version for --version", () => {
    const res = runCli(["--version"]);
    assert.equal(res.status, 0);
    assert.equal(res.stdout.trim(), "0.1.0");
  });
});

describe("smortbox skills install", () => {
  const canonicalContent = fs.readFileSync(CANONICAL_SKILL, "utf8");

  it("installs canonical SKILL.md into all 3 default agent dirs in a fresh --home", () => {
    const tmpHome = makeTmpDir();
    try {
      const res = runCli(["skills", "install", "-y", "--home", tmpHome]);
      assert.equal(res.status, 0, res.stderr);

      const expectedFiles = [
        path.join(tmpHome, ".claude", "skills", "smortbox", "SKILL.md"),
        path.join(tmpHome, ".agents", "skills", "smortbox", "SKILL.md"),
        path.join(tmpHome, ".gemini", "config", "skills", "smortbox", "SKILL.md"),
      ];

      for (const file of expectedFiles) {
        assert.ok(fs.existsSync(file), `missing installed skill at ${file}`);
        assert.equal(fs.readFileSync(file, "utf8"), canonicalContent);
      }

      // Second run is idempotent and reports unchanged.
      const res2 = runCli(["skills", "install", "-y", "--home", tmpHome]);
      assert.equal(res2.status, 0, res2.stderr);
      assert.match(res2.stdout, /unchanged/);
    } finally {
      fs.rmSync(tmpHome, { recursive: true, force: true });
    }
  });

  it("installs only into detected agent dirs when some exist, and into all with --all", () => {
    const tmpHome = makeTmpDir();
    try {
      fs.mkdirSync(path.join(tmpHome, ".claude"), { recursive: true });

      const res = runCli(["skills", "install", "-y", "--home", tmpHome]);
      assert.equal(res.status, 0, res.stderr);

      const claudeSkill = path.join(tmpHome, ".claude", "skills", "smortbox", "SKILL.md");
      const agentsSkill = path.join(tmpHome, ".agents", "skills", "smortbox", "SKILL.md");
      const geminiSkill = path.join(tmpHome, ".gemini", "config", "skills", "smortbox", "SKILL.md");

      assert.ok(fs.existsSync(claudeSkill));
      assert.ok(!fs.existsSync(agentsSkill));
      assert.ok(!fs.existsSync(geminiSkill));

      const resAll = runCli(["skills", "install", "-y", "--all", "--home", tmpHome]);
      assert.equal(resAll.status, 0, resAll.stderr);
      assert.ok(fs.existsSync(agentsSkill));
      assert.ok(fs.existsSync(geminiSkill));
    } finally {
      fs.rmSync(tmpHome, { recursive: true, force: true });
    }
  });

  it("supports custom --dir (both parent skills dir and direct smortbox dir)", () => {
    const tmpDir = makeTmpDir();
    try {
      const customParent = path.join(tmpDir, "custom-skills");
      const directSkillDir = path.join(tmpDir, "direct", "smortbox");

      const res = runCli([
        "skills",
        "install",
        "-y",
        "--dir",
        customParent,
        "--dir",
        directSkillDir,
      ]);
      assert.equal(res.status, 0, res.stderr);

      assert.equal(
        fs.readFileSync(path.join(customParent, "smortbox", "SKILL.md"), "utf8"),
        canonicalContent,
      );
      assert.equal(
        fs.readFileSync(path.join(directSkillDir, "SKILL.md"), "utf8"),
        canonicalContent,
      );
    } finally {
      fs.rmSync(tmpDir, { recursive: true, force: true });
    }
  });
});

describe("smortbox mcp init across all 5 clients", () => {
  const clientExpectations = {
    claude: {
      relPath: ".claude.json",
      rootKey: "mcpServers",
      envRef: "${SMORTBOX_API_KEY}",
      hostedType: "http",
      stdioType: "stdio",
    },
    cursor: {
      relPath: path.join(".cursor", "mcp.json"),
      rootKey: "mcpServers",
      envRef: "${env:SMORTBOX_API_KEY}",
    },
    codex: {
      relPath: path.join(".codex", "mcp.json"),
      rootKey: "mcpServers",
      envRef: "${SMORTBOX_API_KEY}",
      hostedType: "http",
      stdioType: "stdio",
    },
    opencode: {
      relPath: path.join(".config", "opencode", "opencode.json"),
      rootKey: "mcp",
      envRef: "{env:SMORTBOX_API_KEY}",
      hostedType: "remote",
      stdioType: "local",
    },
    antigravity: {
      relPath: path.join(".gemini", "config", "mcp_config.json"),
      rootKey: "mcpServers",
      envRef: "${SMORTBOX_API_KEY}",
    },
  };

  it("covers all 5 required clients", () => {
    assert.deepEqual(
      SUPPORTED_CLIENTS,
      ["claude", "cursor", "codex", "opencode", "antigravity"],
    );
  });

  for (const client of SUPPORTED_CLIENTS) {
    const spec = clientExpectations[client];

    it(`writes hosted MCP config for ${client}`, () => {
      const tmpHome = makeTmpDir();
      try {
        const res = runCli(["mcp", "init", client, "--hosted", "--home", tmpHome]);
        assert.equal(res.status, 0, res.stderr);

        const cfgPath = path.join(tmpHome, spec.relPath);
        assert.ok(fs.existsSync(cfgPath), `missing config at ${cfgPath}`);
        const parsed = JSON.parse(fs.readFileSync(cfgPath, "utf8"));
        const entry = parsed[spec.rootKey]?.smortbox;
        assert.ok(entry, `missing ${spec.rootKey}.smortbox`);
        assert.equal(entry.url, DEFAULT_HOSTED_MCP_URL);
        assert.equal(entry.headers.Authorization, `Bearer ${spec.envRef}`);
        if (spec.hostedType) {
          assert.equal(entry.type, spec.hostedType);
        }
        if (client === "opencode") {
          assert.equal(entry.enabled, true);
        }
      } finally {
        fs.rmSync(tmpHome, { recursive: true, force: true });
      }
    });

    it(`writes local stdio MCP config for ${client}`, () => {
      const tmpHome = makeTmpDir();
      try {
        const res = runCli(["mcp", "init", client, "--home", tmpHome]);
        assert.equal(res.status, 0, res.stderr);

        const cfgPath = path.join(tmpHome, spec.relPath);
        const parsed = JSON.parse(fs.readFileSync(cfgPath, "utf8"));
        const entry = parsed[spec.rootKey]?.smortbox;
        assert.ok(entry, `missing ${spec.rootKey}.smortbox`);

        if (client === "opencode") {
          assert.equal(entry.type, "local");
          assert.deepEqual(entry.command, [DEFAULT_STDIO_COMMAND]);
          assert.equal(entry.environment.SMORTBOX_API_KEY, spec.envRef);
          assert.equal(entry.environment.SMORTBOX_URL, "https://api.smortbox.dev");
          assert.equal(entry.enabled, true);
        } else {
          assert.equal(entry.command, DEFAULT_STDIO_COMMAND);
          assert.deepEqual(entry.args, []);
          assert.equal(entry.env.SMORTBOX_API_KEY, spec.envRef);
          assert.equal(entry.env.SMORTBOX_URL, "https://api.smortbox.dev");
          if (spec.stdioType) {
            assert.equal(entry.type, spec.stdioType);
          }
        }
      } finally {
        fs.rmSync(tmpHome, { recursive: true, force: true });
      }
    });
  }

  it("merges idempotently without clobbering existing top-level keys or sibling MCP servers", () => {
    const tmpDir = makeTmpDir();
    try {
      const customPath = path.join(tmpDir, "existing-mcp.json");
      const initial = {
        theme: "dark",
        telemetry: false,
        mcpServers: {
          github: {
            command: "github-mcp",
            args: ["--stdio"],
          },
          postgres: {
            url: "https://pg.internal/mcp",
          },
        },
      };
      fs.writeFileSync(customPath, `${JSON.stringify(initial, null, 2)}\n`, "utf8");

      const first = runCli(["mcp", "init", "claude", "--hosted", "--config-path", customPath]);
      assert.equal(first.status, 0, first.stderr);
      assert.match(first.stdout, /^updated /);

      const afterFirstText = fs.readFileSync(customPath, "utf8");
      const afterFirst = JSON.parse(afterFirstText);
      assert.equal(afterFirst.theme, "dark");
      assert.equal(afterFirst.telemetry, false);
      assert.deepEqual(afterFirst.mcpServers.github, initial.mcpServers.github);
      assert.deepEqual(afterFirst.mcpServers.postgres, initial.mcpServers.postgres);
      assert.equal(afterFirst.mcpServers.smortbox.url, DEFAULT_HOSTED_MCP_URL);

      // Re-running with the exact same options is byte-for-byte idempotent.
      const second = runCli(["mcp", "init", "claude", "--hosted", "--config-path", customPath]);
      assert.equal(second.status, 0, second.stderr);
      assert.match(second.stdout, /^unchanged /);
      assert.equal(fs.readFileSync(customPath, "utf8"), afterFirstText);
    } finally {
      fs.rmSync(tmpDir, { recursive: true, force: true });
    }
  });

  it("preserves existing opencode mcp entries and top-level settings", () => {
    const tmpDir = makeTmpDir();
    try {
      const ocPath = path.join(tmpDir, "opencode.json");
      const initial = {
        $schema: "https://opencode.ai/config.json",
        model: "anthropic/claude-sonnet-4",
        mcp: {
          linear: { type: "remote", url: "https://mcp.linear.app/mcp", enabled: true },
        },
      };
      fs.writeFileSync(ocPath, `${JSON.stringify(initial, null, 2)}\n`, "utf8");

      const res = runCli([
        "mcp",
        "init",
        "opencode",
        "--hosted",
        "--inline-key",
        "--config-path",
        ocPath,
      ], {
        env: { SMORTBOX_API_KEY: "sbk_test_inline_12345" },
      });
      assert.equal(res.status, 0, res.stderr);

      const merged = JSON.parse(fs.readFileSync(ocPath, "utf8"));
      assert.equal(merged.$schema, initial.$schema);
      assert.equal(merged.model, initial.model);
      assert.deepEqual(merged.mcp.linear, initial.mcp.linear);
      assert.equal(merged.mcp.smortbox.headers.Authorization, "Bearer sbk_test_inline_12345");
    } finally {
      fs.rmSync(tmpDir, { recursive: true, force: true });
    }
  });

  it("refuses to overwrite corrupt JSON and rejects missing inline key or unknown client", () => {
    const tmpDir = makeTmpDir();
    try {
      const brokenPath = path.join(tmpDir, "broken.json");
      fs.writeFileSync(brokenPath, "{ not valid json", "utf8");

      const badJson = runCli(["mcp", "init", "claude", "--config-path", brokenPath]);
      assert.notEqual(badJson.status, 0);
      assert.match(badJson.stderr, /invalid JSON/);
      assert.equal(fs.readFileSync(brokenPath, "utf8"), "{ not valid json");

      const missingKey = runCli(["mcp", "init", "cursor", "--hosted", "--inline-key", "--home", tmpDir], {
        env: { SMORTBOX_API_KEY: "" },
      });
      assert.notEqual(missingKey.status, 0);
      assert.match(missingKey.stderr, /--inline-key requires/);

      const unknownClient = runCli(["mcp", "init", "vscode-unknown", "--home", tmpDir]);
      assert.notEqual(unknownClient.status, 0);
      assert.match(unknownClient.stderr, /unsupported MCP client/);
    } finally {
      fs.rmSync(tmpDir, { recursive: true, force: true });
    }
  });
});

describe("smortbox sh onboarding and native binary forwarding", () => {
  it("runs guided sh onboarding with --agent --dry-run and respects --no-skills", () => {
    const tmpHome = makeTmpDir();
    try {
      const res = runCli(["sh", "--agent", "--dry-run", "--home", tmpHome], {
        env: { SMORTBOX_API_KEY: "" },
      });
      assert.equal(res.status, 0, res.stderr);
      assert.match(res.stdout, /\/v1\/auth\/agent-signup/);
      assert.match(res.stdout, /auth=ok/);

      const noSkills = runCli(["sh", "--no-skills", "--dry-run", "--home", tmpHome], {
        env: { SMORTBOX_API_KEY: "sbk_test_key" },
      });
      assert.equal(noSkills.status, 0, noSkills.stderr);
      assert.doesNotMatch(noSkills.stdout, /SKILL\.md/);
      assert.match(noSkills.stdout, /auth=ok/);
    } finally {
      fs.rmSync(tmpHome, { recursive: true, force: true });
    }
  });

  it("forwards unknown subcommands cleanly to native smortbox binary and skips self-recursion", () => {
    const tmpDir = makeTmpDir();
    try {
      const fakeBin = path.join(tmpDir, "smortbox");
      fs.writeFileSync(
        fakeBin,
        `#!/bin/sh\nprintf 'native-forwarded:%s\\n' "$*"\nexit 42\n`,
        { mode: 0o755 },
      );

      const forwarded = runCli(["exec", "sb_123", "--stream", "echo hi"], {
        env: { SMORTBOX_BIN: fakeBin },
      });
      assert.equal(forwarded.status, 42);
      assert.equal(forwarded.stdout.trim(), "native-forwarded:exec sb_123 --stream echo hi");

      // Self-symlink on PATH must not cause infinite recursion; returns exit 127 when no native binary exists.
      const selfDir = makeTmpDir("smortbox-self-path-");
      try {
        fs.symlinkSync(CLI_BIN, path.join(selfDir, "smortbox"));
        const missing = runCli(["top"], {
          env: { PATH: selfDir },
        });
        assert.equal(missing.status, 127);
        assert.match(missing.stderr, /native `smortbox` binary not found/);
      } finally {
        fs.rmSync(selfDir, { recursive: true, force: true });
      }
    } finally {
      fs.rmSync(tmpDir, { recursive: true, force: true });
    }
  });

  it("completes sh --agent claim signup, installs skills, and creates sandbox against mock API", async () => {
    const tmpHome = makeTmpDir("smortbox-sh-api-");
    const seen = [];
    const server = http.createServer((req, res) => {
      let body = "";
      req.on("data", (chunk) => {
        body += chunk;
      });
      req.on("end", () => {
        seen.push({
          method: req.method,
          url: req.url,
          headers: req.headers,
          body: body ? JSON.parse(body) : null,
        });
        if (req.url === "/v1/auth/agent-signup" && req.method === "POST") {
          res.writeHead(201, { "Content-Type": "application/json" });
          res.end(JSON.stringify({
            api_key: "sbk_agent_mock_99999",
            agent_id: "agt_mock_1",
            claim_url: "https://smortbox.dev/claim/MOCK-1234",
            claim_code: "MOCK-1234",
          }));
          return;
        }
        if (req.url === "/v1/sandboxes" && req.method === "POST") {
          res.writeHead(201, { "Content-Type": "application/json" });
          res.end(JSON.stringify({ id: "0123456789abcdef0123456789abcdef", state: "running" }));
          return;
        }
        res.writeHead(404);
        res.end();
      });
    });

    await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
    const { port } = server.address();
    try {
      const res = await runCliAsync(
        ["sh", "--agent", "--template", "agent-browser", "--url", `http://127.0.0.1:${port}`, "--home", tmpHome],
        { env: { SMORTBOX_API_KEY: "", PATH: "" } },
      );
      assert.equal(res.status, 0, res.stderr);
      assert.match(res.stdout, /Claim URL:\s+https:\/\/smortbox\.dev\/claim\/MOCK-1234/);
      assert.match(res.stdout, /Sandbox ready: 0123456789abcdef0123456789abcdef/);

      assert.equal(seen.length, 2);
      assert.equal(seen[0].url, "/v1/auth/agent-signup");
      assert.ok(seen[0].headers["idempotency-key"]);
      assert.equal(seen[1].url, "/v1/sandboxes");
      assert.equal(seen[1].headers.authorization, "Bearer sbk_agent_mock_99999");
      assert.equal(seen[1].headers["x-api-key"], "sbk_agent_mock_99999");
      assert.ok(seen[1].headers["idempotency-key"]);
      assert.equal(seen[1].body.image, "agent-browser");

      const creds = JSON.parse(
        fs.readFileSync(path.join(tmpHome, ".config", "smortbox", "credentials.json"), "utf8"),
      );
      assert.equal(creds.api_key, "sbk_agent_mock_99999");
      assert.ok(fs.existsSync(path.join(tmpHome, ".claude", "skills", "smortbox", "SKILL.md")));
    } finally {
      server.close();
      fs.rmSync(tmpHome, { recursive: true, force: true });
    }
  });
});

describe("Wave 3 unified platform CLI commands (ssh, claim, org, teleport, swarm, doctor)", () => {
  it("handles ssh, claim, org, teleport, and swarm cleanly against mock Cloud & Runner servers", async () => {
    const seen = [];
    const server = http.createServer((req, res) => {
      let body = "";
      req.on("data", (chunk) => {
        body += chunk;
      });
      req.on("end", () => {
        const parsedUrl = new URL(req.url, "http://127.0.0.1");
        const jsonBody = body ? JSON.parse(body) : null;
        seen.push({
          method: req.method,
          pathname: parsedUrl.pathname,
          query: Object.fromEntries(parsedUrl.searchParams.entries()),
          headers: req.headers,
          body: jsonBody,
        });

        const send = (status, payload) => {
          res.writeHead(status, { "Content-Type": "application/json" });
          res.end(JSON.stringify(payload));
        };

        if (req.method === "GET" && parsedUrl.pathname === "/healthz") {
          return send(200, { status: "ok", service: "mock-platform" });
        }
        if (req.method === "POST" && parsedUrl.pathname === "/v1/sandboxes/sbx_42/ssh-token") {
          return send(201, {
            token: "sbssh_v1.mockpayload.mocksig",
            expires_at: "2026-12-28T23:00:00Z",
            ssh_command: "ssh -o StrictHostKeyChecking=accept-new root@sbx_42.node.smortbox.dev",
            connect_url: "wss://node.smortbox.dev/v1/sandboxes/sbx_42/terminal?token=sbssh_v1.mockpayload.mocksig",
            sandbox_id: "sbx_42",
            principal: jsonBody?.principal ?? "root",
          });
        }
        if (req.method === "POST" && parsedUrl.pathname === "/v1/agent-auth/claim") {
          return send(200, {
            claim_id: "clm_99",
            code: jsonBody.code,
            status: jsonBody.decision === "deny" ? "denied" : "approved",
            org_id: "org_acme",
            granted_scopes: jsonBody.decision === "deny" ? [] : (jsonBody.scopes ?? ["machines:read"]),
          });
        }
        if (req.method === "GET" && parsedUrl.pathname === "/v1/usage") {
          return send(200, {
            org_id: "org_acme",
            plan: "builder",
            credit_balance_usd: 110.5,
            running_machines: 3,
            total_machines: 7,
            totals: { total_cost_usd: 4.125 },
            recent_ledger: [{ created_at: "2026-12-28T20:00:00Z", kind: "grant", delta_usd: 110.0, description: "Plan credits" }],
          });
        }
        if (req.method === "POST" && parsedUrl.pathname === "/v1/billing/credits") {
          return send(201, {
            entry: { id: "led_2", delta_usd: jsonBody.amount_usd },
            balance_usd: 135.5,
          });
        }
        if (req.method === "GET" && parsedUrl.pathname === "/v1/orgs/org_acme/audit-logs") {
          return send(200, {
            org_id: "org_acme",
            audit_logs: [
              { id: "aud_1", action: parsedUrl.searchParams.get("action") ?? "sandbox.created", actor: "usr_1", target_id: "sbx_42", created_at: "2026-12-28T21:00:00Z" },
            ],
          });
        }
        if (req.method === "GET" && parsedUrl.pathname === "/v1/keys") {
          return send(200, {
            keys: [{ id: "key_1", name: "default-admin", scopes: ["*"], revoked_at: null }],
          });
        }
        if (req.method === "POST" && parsedUrl.pathname === "/v1/keys") {
          return send(201, {
            api_key: "sbk_created_test_123",
            key: { id: "key_2", name: jsonBody.name, scopes: jsonBody.scopes },
          });
        }
        if (req.method === "DELETE" && parsedUrl.pathname === "/v1/keys/key_2") {
          return send(200, { revoked: true, key: { id: "key_2" } });
        }
        if (req.method === "GET" && parsedUrl.pathname === "/v1/orgs/org_acme/members") {
          return send(200, {
            org_id: "org_acme",
            members: [{ user_id: "usr_1", email: "alice@acme.dev", name: "Alice", role: "owner" }],
          });
        }
        if (req.method === "POST" && parsedUrl.pathname === "/v1/orgs/org_acme/members") {
          return send(201, {
            user_id: "usr_2",
            email: jsonBody.email,
            name: jsonBody.name ?? "Bob",
            org_id: "org_acme",
            role: jsonBody.role,
          });
        }
        if (req.method === "POST" && parsedUrl.pathname === "/v1/threads/thr_7/teleport") {
          return send(200, {
            bundle: { version: 1, thread: { id: "thr_7", state: "teleported" }, events: [] },
            target_thread: jsonBody.export_only
              ? null
              : { id: "thr_7_cloud", mode: jsonBody.target_mode, state: "idle", sandbox_id: "sbx_42" },
          });
        }
        if (req.method === "POST" && parsedUrl.pathname === "/v1/swarms") {
          return send(201, {
            swarm_id: "swm_88",
            name: jsonBody.name ?? "Zerg",
            source_sandbox_id: jsonBody.source_sandbox_id ?? null,
            forked_sandbox_ids: jsonBody.source_sandbox_id ? ["sbx_fork_1", "sbx_fork_2"] : [],
            results: jsonBody.targets.map((t, i) => ({
              harness: t.harness,
              mode: t.mode ?? jsonBody.mode ?? "local",
              thread: { id: `thr_swm_${i}` },
              guard_blocked: false,
            })),
          });
        }

        return send(404, { error: { code: "not_found", message: `unhandled ${req.method} ${parsedUrl.pathname}` } });
      });
    });

    await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
    const { port } = server.address();
    const baseUrl = `http://127.0.0.1:${port}`;
    const env = { SMORTBOX_API_KEY: "sbk_cli_valid" };

    try {
      // 1. smortbox ssh
      const sshRes = await runCliAsync(
        ["ssh", "sbx_42", "--cloud-url", baseUrl, "--ttl", "900", "--principal", "root", "--print-only"],
        { env },
      );
      assert.equal(sshRes.status, 0, sshRes.stderr);
      assert.match(sshRes.stdout, /sbssh_v1\.mockpayload\.mocksig/);
      assert.match(sshRes.stdout, /2026-12-28T23:00:00Z/);
      assert.match(sshRes.stdout, /ssh -o StrictHostKeyChecking=accept-new root@sbx_42\.node\.smortbox\.dev/);
      assert.deepEqual(seen.at(-1).body, { ttl_seconds: 900, principal: "root" });

      // 2. smortbox claim (--approve with scopes and --deny)
      const claimApprove = await runCliAsync(
        ["claim", "ABCD-EFGH", "--approve", "--scopes", "machines:read,machines:write", "--cloud-url", baseUrl],
        { env },
      );
      assert.equal(claimApprove.status, 0, claimApprove.stderr);
      assert.match(claimApprove.stdout, /Status:\s+approved/);
      assert.match(claimApprove.stdout, /machines:read, machines:write/);
      assert.deepEqual(seen.at(-1).body, {
        code: "ABCD-EFGH",
        decision: "approve",
        scopes: ["machines:read", "machines:write"],
      });

      const claimDeny = await runCliAsync(
        ["claim", "DENY-9999", "--deny", "--cloud-url", baseUrl],
        { env },
      );
      assert.equal(claimDeny.status, 0, claimDeny.stderr);
      assert.match(claimDeny.stdout, /Status:\s+denied/);
      assert.equal(seen.at(-1).body.decision, "deny");

      // 3. smortbox org <usage|credits|audit|keys|members>
      const usageRes = await runCliAsync(["org", "usage", "--cloud-url", baseUrl], { env });
      assert.equal(usageRes.status, 0, usageRes.stderr);
      assert.match(usageRes.stdout, /org_acme/);
      assert.match(usageRes.stdout, /\$110\.50/);

      const creditsView = await runCliAsync(["org", "credits", "--cloud-url", baseUrl], { env });
      assert.equal(creditsView.status, 0, creditsView.stderr);
      assert.match(creditsView.stdout, /Balance:\s+\$110\.50/);

      const creditsAdd = await runCliAsync(
        ["org", "credits", "--amount-usd", "25", "--description", "Sprint top-up", "--cloud-url", baseUrl],
        { env },
      );
      assert.equal(creditsAdd.status, 0, creditsAdd.stderr);
      assert.match(creditsAdd.stdout, /Added Credits:\s+\$25\.00/);
      assert.match(creditsAdd.stdout, /New Balance:\s+\$135\.50/);

      const auditRes = await runCliAsync(
        ["org", "audit", "--action", "sandbox.created", "--limit", "10", "--cloud-url", baseUrl],
        { env },
      );
      assert.equal(auditRes.status, 0, auditRes.stderr);
      assert.match(auditRes.stdout, /Audit Logs \(org_acme\): 1 entries/);
      assert.match(auditRes.stdout, /sandbox\.created/);

      const keysList = await runCliAsync(["org", "keys", "--cloud-url", baseUrl], { env });
      assert.equal(keysList.status, 0, keysList.stderr);
      assert.match(keysList.stdout, /default-admin/);

      const keysCreate = await runCliAsync(
        ["org", "keys", "create", "--name", "ci-bot", "--scopes", "machines:read", "--cloud-url", baseUrl],
        { env },
      );
      assert.equal(keysCreate.status, 0, keysCreate.stderr);
      assert.match(keysCreate.stdout, /sbk_created_test_123/);

      const keysRevoke = await runCliAsync(
        ["org", "keys", "revoke", "key_2", "--cloud-url", baseUrl],
        { env },
      );
      assert.equal(keysRevoke.status, 0, keysRevoke.stderr);
      assert.match(keysRevoke.stdout, /Revoked key key_2/);

      const membersList = await runCliAsync(["org", "members", "--org", "org_acme", "--cloud-url", baseUrl], { env });
      assert.equal(membersList.status, 0, membersList.stderr);
      assert.match(membersList.stdout, /alice@acme\.dev/);

      const membersAdd = await runCliAsync(
        ["org", "members", "add", "--org", "org_acme", "--email", "bob@acme.dev", "--name", "Bob", "--role", "admin", "--cloud-url", baseUrl],
        { env },
      );
      assert.equal(membersAdd.status, 0, membersAdd.stderr);
      assert.match(membersAdd.stdout, /bob@acme\.dev.*role=admin/);

      // 4. smortbox teleport
      const teleportRes = await runCliAsync(
        ["teleport", "thr_7", "--to", "cloud", "--runner-url", baseUrl],
        { env },
      );
      assert.equal(teleportRes.status, 0, teleportRes.stderr);
      assert.match(teleportRes.stdout, /Target Thread: thr_7_cloud \(mode=cloud, state=idle\)/);
      assert.equal(seen.at(-1).pathname, "/v1/threads/thr_7/teleport");
      assert.equal(seen.at(-1).body.target_mode, "cloud");

      // 5. smortbox swarm
      const swarmRes = await runCliAsync(
        ["swarm", "Fix race condition", "--harnesses", "claude_code,codex", "--mode", "cloud", "--fork-from", "sbx_42", "--runner-url", baseUrl],
        { env },
      );
      assert.equal(swarmRes.status, 0, swarmRes.stderr);
      assert.match(swarmRes.stdout, /Swarm ID: swm_88/);
      assert.match(swarmRes.stdout, /sbx_fork_1, sbx_fork_2/);
      assert.match(swarmRes.stdout, /claude_code \(cloud\)/);
      assert.match(swarmRes.stdout, /codex \(cloud\)/);
      assert.equal(seen.at(-1).body.source_sandbox_id, "sbx_42");
      assert.equal(seen.at(-1).body.targets.length, 2);

      // 6. smortbox doctor (live /healthz probes)
      const tmpHome = makeTmpDir("smortbox-doctor-live-");
      try {
        const fakeBin = path.join(tmpHome, "smortbox");
        fs.writeFileSync(fakeBin, "#!/bin/sh\nexit 0\n", { mode: 0o755 });
        runCli(["skills", "install", "-y", "--home", tmpHome]);

        const docLive = await runCliAsync(
          ["doctor", "--home", tmpHome, "--url", baseUrl, "--cloud-url", baseUrl, "--runner-url", baseUrl],
          { env: { ...env, SMORTBOX_BIN: fakeBin } },
        );
        assert.equal(docLive.status, 0, docLive.stderr);
        assert.match(docLive.stdout, /\[PASS\] credentials/);
        assert.match(docLive.stdout, /\[PASS\] skills/);
        assert.match(docLive.stdout, /\[PASS\] binary/);
        assert.match(docLive.stdout, /\[PASS\] node/);
        assert.match(docLive.stdout, /\[PASS\] cloud/);
        assert.match(docLive.stdout, /\[PASS\] runner/);
        assert.match(docLive.stdout, /Summary: 6 passed, 0 warnings, 0 skipped/);
      } finally {
        fs.rmSync(tmpHome, { recursive: true, force: true });
      }
    } finally {
      server.close();
    }
  });

  it("runs smortbox doctor --offline without network calls and prints crisp pass/warn summary", () => {
    const tmpHome = makeTmpDir("smortbox-doctor-offline-");
    try {
      const res = runCli(["doctor", "--offline", "--home", tmpHome], {
        env: { SMORTBOX_API_KEY: "", PATH: "" },
      });
      assert.equal(res.status, 0, res.stderr);
      assert.match(res.stdout, /\[WARN\] credentials/);
      assert.match(res.stdout, /\[WARN\] skills/);
      assert.match(res.stdout, /\[WARN\] binary/);
      assert.match(res.stdout, /\[SKIP\] node/);
      assert.match(res.stdout, /\[SKIP\] cloud/);
      assert.match(res.stdout, /\[SKIP\] runner/);
      assert.match(res.stdout, /Summary: 0 passed, 3 warnings, 3 skipped/);
    } finally {
      fs.rmSync(tmpHome, { recursive: true, force: true });
    }
  });

  it("validates Wave 3 CLI flags, enforces HTTPS for remote URLs, and rejects conflicting options", () => {
    const conflict = runCli(["claim", "ABCD-1234", "--approve", "--deny"]);
    assert.notEqual(conflict.status, 0);
    assert.match(conflict.stderr, /cannot specify both --approve and --deny/);

    const badMode = runCli(["teleport", "thr_1", "--to", "invalid-mode"]);
    assert.notEqual(badMode.status, 0);
    assert.match(badMode.stderr, /invalid --to mode/);

    const badOrg = runCli(["org", "unknown-cmd"]);
    assert.notEqual(badOrg.status, 0);
    assert.match(badOrg.stderr, /unknown org subcommand/);

    const insecureUrl = runCli(["ssh", "sbx_1", "--cloud-url", "http://api.smortbox.dev"], {
      env: { SMORTBOX_API_KEY: "sbk_test" },
    });
    assert.notEqual(insecureUrl.status, 0);
    assert.match(insecureUrl.stderr, /https:\/\//);
  });
});

describe("Wave 4 Blood Browser CLI (smortbox browser)", () => {
  it("supports all Blood Browser subcommands, flags, binary -o writes, and CDP tokens", async () => {
    const seen = [];
    const pngBytes = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x01]);
    const pdfBytes = Buffer.from("%PDF-1.4\n%CLI_MOCK_PDF\n", "utf8");

    const server = http.createServer((req, res) => {
      let body = "";
      req.on("data", (chunk) => {
        body += chunk;
      });
      req.on("end", () => {
        const parsedUrl = new URL(req.url, "http://127.0.0.1");
        const jsonBody = body ? JSON.parse(body) : null;
        seen.push({
          method: req.method,
          pathname: parsedUrl.pathname,
          headers: req.headers,
          body: jsonBody,
        });

        const sendJson = (status, payload) => {
          res.writeHead(status, { "Content-Type": "application/json" });
          res.end(JSON.stringify(payload));
        };

        if (req.method === "GET" && parsedUrl.pathname === "/v1/browser/health") {
          return sendJson(200, { status: "ok", pool_configured: true, pool_healthy: true, version: "0.1.1" });
        }
        if (req.method === "POST" && parsedUrl.pathname === "/v1/browser/render") {
          return sendJson(200, {
            markdown: "# Rendered\n",
            outputs: jsonBody.outputs,
            session: jsonBody.session,
            sandbox_id: jsonBody.sandbox_id,
          });
        }
        if (req.method === "POST" && parsedUrl.pathname === "/v1/browser/markdown") {
          res.writeHead(200, { "Content-Type": "text/markdown; charset=utf-8" });
          res.end("# Example Heading\n");
          return;
        }
        if (req.method === "POST" && parsedUrl.pathname === "/v1/browser/html") {
          res.writeHead(200, { "Content-Type": "text/html; charset=utf-8" });
          res.end("<h1>Rendered HTML</h1>");
          return;
        }
        if (req.method === "POST" && parsedUrl.pathname === "/v1/browser/text") {
          res.writeHead(200, { "Content-Type": "text/plain; charset=utf-8" });
          res.end("Visible text only");
          return;
        }
        if (req.method === "POST" && parsedUrl.pathname === "/v1/browser/links") {
          return sendJson(200, [{ url: "https://example.com/about", text: "About", internal: true }]);
        }
        if (req.method === "POST" && parsedUrl.pathname === "/v1/browser/metadata") {
          return sendJson(200, { title: "Example Title", description: "Meta desc" });
        }
        if (req.method === "POST" && parsedUrl.pathname === "/v1/browser/tables") {
          if (jsonBody.format === "csv") {
            res.writeHead(200, { "Content-Type": "text/csv; charset=utf-8" });
            res.end("a,b\n1,2\n");
            return;
          }
          return sendJson(200, [[{ a: "1", b: "2" }]]);
        }
        if (req.method === "POST" && parsedUrl.pathname === "/v1/browser/extract") {
          return sendJson(200, { spec: jsonBody.spec, data: { title: "Example" } });
        }
        if (req.method === "POST" && parsedUrl.pathname === "/v1/browser/evaluate") {
          return sendJson(200, { result: `eval:${jsonBody.script}` });
        }
        if (req.method === "POST" && parsedUrl.pathname === "/v1/browser/screenshot") {
          if (jsonBody.json) {
            return sendJson(200, { content_type: "image/png", base64: pngBytes.toString("base64"), width: jsonBody.width });
          }
          res.writeHead(200, { "Content-Type": "image/png" });
          res.end(pngBytes);
          return;
        }
        if (req.method === "POST" && parsedUrl.pathname === "/v1/browser/pdf") {
          res.writeHead(200, { "Content-Type": "application/pdf" });
          res.end(pdfBytes);
          return;
        }
        if (req.method === "POST" && parsedUrl.pathname === "/v1/sandboxes/sbx_42/browser/cdp-token") {
          return sendJson(201, {
            token: "sbcdp_v1.climock.sig",
            expires_at: "2026-12-28T23:30:00Z",
            cdp_url: "ws://node.smortbox.dev/v1/sandboxes/sbx_42/cdp?token=sbcdp_v1.climock.sig",
            sandbox_id: "sbx_42",
          });
        }
        return sendJson(404, { error: { code: "not_found", message: `unhandled ${req.method} ${parsedUrl.pathname}` } });
      });
    });

    await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
    const { port } = server.address();
    const baseUrl = `http://127.0.0.1:${port}`;
    const env = { SMORTBOX_API_KEY: "sbk_cli_valid" };
    const tmpDir = makeTmpDir("smortbox-browser-cli-");

    try {
      const health = await runCliAsync(["browser", "health", "--cloud-url", baseUrl], { env });
      assert.equal(health.status, 0, health.stderr);
      assert.match(health.stdout, /Blood Browser:\s+ok/);
      assert.match(health.stdout, /Pool:\s+ready/);

      const render = await runCliAsync(
        [
          "browser",
          "render",
          "https://example.com",
          "--outputs",
          "markdown,screenshot",
          "--session",
          "s1",
          "--sandbox",
          "sbx_42",
          "--dark",
          "--cloud-url",
          baseUrl,
        ],
        { env },
      );
      assert.equal(render.status, 0, render.stderr);
      const renderedJson = JSON.parse(render.stdout);
      assert.deepEqual(renderedJson.outputs, ["markdown", "screenshot"]);
      assert.equal(renderedJson.session, "s1");
      assert.equal(renderedJson.sandbox_id, "sbx_42");
      assert.equal(seen.at(-1).body.dark, true);

      const mdPath = path.join(tmpDir, "out.md");
      const md = await runCliAsync(
        ["browser", "markdown", "https://example.com", "--selector", "article", "--main-only", "-o", mdPath, "--cloud-url", baseUrl],
        { env },
      );
      assert.equal(md.status, 0, md.stderr);
      assert.match(md.stdout, /Wrote \d+ bytes/);
      assert.equal(fs.readFileSync(mdPath, "utf8"), "# Example Heading\n");

      const htmlRes = await runCliAsync(["browser", "html", "--html", "<h1>Hi</h1>", "--cloud-url", baseUrl], { env });
      assert.equal(htmlRes.status, 0, htmlRes.stderr);
      assert.equal(htmlRes.stdout.trim(), "<h1>Rendered HTML</h1>");
      assert.equal(seen.at(-1).body.html, "<h1>Hi</h1>");

      const textRes = await runCliAsync(["browser", "text", "--url", "https://example.com", "--cloud-url", baseUrl], { env });
      assert.equal(textRes.status, 0, textRes.stderr);
      assert.equal(textRes.stdout.trim(), "Visible text only");

      const linksRes = await runCliAsync(["browser", "links", "https://example.com", "--cloud-url", baseUrl], { env });
      assert.equal(linksRes.status, 0, linksRes.stderr);
      assert.equal(JSON.parse(linksRes.stdout)[0].url, "https://example.com/about");

      const metaRes = await runCliAsync(["browser", "metadata", "https://example.com", "--cloud-url", baseUrl], { env });
      assert.equal(metaRes.status, 0, metaRes.stderr);
      assert.equal(JSON.parse(metaRes.stdout).title, "Example Title");

      const tablesCsv = await runCliAsync(
        ["browser", "tables", "https://example.com", "--format", "csv", "--cloud-url", baseUrl],
        { env },
      );
      assert.equal(tablesCsv.status, 0, tablesCsv.stderr);
      assert.equal(tablesCsv.stdout, "a,b\n1,2\n");

      const extractRes = await runCliAsync(
        ["browser", "extract", "https://example.com", "--spec", '{"title":"h1"}', "--cloud-url", baseUrl],
        { env },
      );
      assert.equal(extractRes.status, 0, extractRes.stderr);
      assert.deepEqual(JSON.parse(extractRes.stdout).spec, { title: "h1" });

      const evalRes = await runCliAsync(
        ["browser", "eval", "https://example.com", "--script", "document.title", "--cloud-url", baseUrl],
        { env },
      );
      assert.equal(evalRes.status, 0, evalRes.stderr);
      assert.equal(JSON.parse(evalRes.stdout).result, "eval:document.title");
      assert.equal(seen.at(-1).pathname, "/v1/browser/evaluate");

      const pngPath = path.join(tmpDir, "shot.png");
      const shotRes = await runCliAsync(
        [
          "browser",
          "screenshot",
          "https://example.com",
          "--full-page",
          "--width",
          "1280",
          "--height",
          "800",
          "--dark",
          "--out",
          pngPath,
          "--cloud-url",
          baseUrl,
        ],
        { env },
      );
      assert.equal(shotRes.status, 0, shotRes.stderr);
      assert.deepEqual(fs.readFileSync(pngPath), pngBytes);
      assert.equal(seen.at(-1).body.full_page, true);
      assert.equal(seen.at(-1).body.width, 1280);
      assert.equal(seen.at(-1).body.height, 800);

      const shotJson = await runCliAsync(
        ["browser", "screenshot", "https://example.com", "--width", "640", "--json", "--cloud-url", baseUrl],
        { env },
      );
      assert.equal(shotJson.status, 0, shotJson.stderr);
      assert.equal(JSON.parse(shotJson.stdout).width, 640);

      const pdfPath = path.join(tmpDir, "page.pdf");
      const pdfRes = await runCliAsync(
        ["browser", "pdf", "https://example.com", "--paper", "A4", "--landscape", "-o", pdfPath, "--cloud-url", baseUrl],
        { env },
      );
      assert.equal(pdfRes.status, 0, pdfRes.stderr);
      assert.deepEqual(fs.readFileSync(pdfPath), pdfBytes);

      const cdpRes = await runCliAsync(
        ["browser", "cdp", "sbx_42", "--ttl", "600", "--print-only", "--cloud-url", baseUrl],
        { env },
      );
      assert.equal(cdpRes.status, 0, cdpRes.stderr);
      assert.match(cdpRes.stdout, /sbcdp_v1\.climock\.sig/);
      assert.match(cdpRes.stdout, /connectOverCDP/);
      assert.match(cdpRes.stdout, /print-only mode/);
      assert.equal(seen.at(-1).body.ttl_seconds, 600);
    } finally {
      server.close();
      fs.rmSync(tmpDir, { recursive: true, force: true });
    }
  });

  it("validates browser subcommands, required inputs, JSON spec, and remote HTTPS", () => {
    const missingUrl = runCli(["browser", "markdown"], { env: { SMORTBOX_API_KEY: "sbk_test" } });
    assert.notEqual(missingUrl.status, 0);
    assert.match(missingUrl.stderr, /requires a <url>/);

    const badSpec = runCli(["browser", "extract", "https://example.com", "--spec", "{bad"], {
      env: { SMORTBOX_API_KEY: "sbk_test" },
    });
    assert.notEqual(badSpec.status, 0);
    assert.match(badSpec.stderr, /invalid JSON for --spec/);

    const missingScript = runCli(["browser", "eval", "https://example.com"], {
      env: { SMORTBOX_API_KEY: "sbk_test" },
    });
    assert.notEqual(missingScript.status, 0);
    assert.match(missingScript.stderr, /requires --script/);

    const badSub = runCli(["browser", "bogus-op"], { env: { SMORTBOX_API_KEY: "sbk_test" } });
    assert.notEqual(badSub.status, 0);
    assert.match(badSub.stderr, /unknown browser subcommand/);

    const insecure = runCli(["browser", "health", "--cloud-url", "http://api.smortbox.dev"], {
      env: { SMORTBOX_API_KEY: "sbk_test" },
    });
    assert.notEqual(insecure.status, 0);
    assert.match(insecure.stderr, /https:\/\//);
  });
});
