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
      assert.match(res.stdout, /status \[options\]/);
      assert.match(res.stdout, /cloud <subcmd>/);
      assert.match(res.stdout, /template <subcmd>/);
      assert.match(res.stdout, /browser <op>/);
      assert.match(res.stdout, /runner <subcmd>/);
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
      ["status", "--help"],
      ["cloud", "--help"],
      ["template", "--help"],
      ["browser", "--help"],
      ["runner", "--help"],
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

describe("Wave 5 unified CLI commands (status, cloud, browser cdp-discovery/cdp-url, runner)", () => {
  it("reports reachable and offline services cleanly via smortbox status [--json]", async () => {
    const server = http.createServer((req, res) => {
      const parsedUrl = new URL(req.url, "http://127.0.0.1");
      const sendJson = (status, payload) => {
        res.writeHead(status, { "Content-Type": "application/json" });
        res.end(JSON.stringify(payload));
      };
      if (req.method === "GET" && parsedUrl.pathname === "/healthz") {
        return sendJson(200, { status: "ok", service: "mock-service", version: "0.2.0" });
      }
      if (req.method === "GET" && parsedUrl.pathname === "/metrics") {
        if (req.headers["x-node-token"] !== "node_tok_status" && req.headers["x-api-key"] !== "sbk_cli_valid") {
          return sendJson(401, { error: { code: "unauthorized", message: "missing auth" } });
        }
        res.writeHead(200, { "Content-Type": "text/plain; version=0.0.4; charset=utf-8" });
        res.end("# TYPE smortbox_cloud_orgs_total gauge\nsmortbox_cloud_orgs_total 4\nsmortbox_cloud_requests_total 12\n");
        return;
      }
      if (req.method === "GET" && parsedUrl.pathname === "/v1/info") {
        return sendJson(200, {
          images: ["default", "agent-browser"],
          limits: { max_sandboxes: 16, cpus: 8, memory_mb: 16384 },
          used: { sandboxes: 2, cpus: 4, memory_mb: 4096 },
        });
      }
      if (req.method === "GET" && parsedUrl.pathname === "/v1/harnesses") {
        return sendJson(200, [
          { kind: "claude_code", available: true },
          { kind: "codex", available: false },
          { kind: "mock", available: true },
        ]);
      }
      return sendJson(404, { error: "not_found" });
    });

    // Reserve a closed ephemeral port to simulate an offline service deterministically.
    const deadServer = http.createServer();
    await new Promise((resolve) => deadServer.listen(0, "127.0.0.1", resolve));
    const deadPort = deadServer.address().port;
    await new Promise((resolve) => deadServer.close(resolve));

    await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
    const liveUrl = `http://127.0.0.1:${server.address().port}`;
    const offlineUrl = `http://127.0.0.1:${deadPort}`;

    try {
      // All 3 services online
      const allUp = await runCliAsync(
        [
          "status",
          "--cloud-url",
          liveUrl,
          "--url",
          liveUrl,
          "--runner-url",
          liveUrl,
          "--node-token",
          "node_tok_status",
        ],
        { env: { SMORTBOX_API_KEY: "sbk_cli_valid" } },
      );
      assert.equal(allUp.status, 0, allUp.stderr);
      assert.match(allUp.stdout, /cloud\s+\[REACHABLE\]/);
      assert.match(allUp.stdout, /metrics=2 samples/);
      assert.match(allUp.stdout, /node\s+\[REACHABLE\]/);
      assert.match(allUp.stdout, /sandboxes=2\/16/);
      assert.match(allUp.stdout, /runner\s+\[REACHABLE\]/);
      assert.match(allUp.stdout, /harnesses=2\/3 available/);
      assert.match(allUp.stdout, /Summary: 3\/3 services reachable, 0 offline/);

      // Partial offline (Node offline, Cloud & Runner online)
      const partialJson = await runCliAsync(
        [
          "status",
          "--json",
          "--cloud-url",
          liveUrl,
          "--url",
          offlineUrl,
          "--runner-url",
          liveUrl,
        ],
        { env: { SMORTBOX_API_KEY: "sbk_cli_valid" } },
      );
      assert.equal(partialJson.status, 0, partialJson.stderr);
      const parsed = JSON.parse(partialJson.stdout);
      assert.equal(parsed.services.cloud.reachable, true);
      assert.equal(parsed.services.cloud.metrics.available, true);
      assert.equal(parsed.services.node.reachable, false);
      assert.equal(parsed.services.node.status, "offline");
      assert.equal(parsed.services.runner.reachable, true);
      assert.equal(parsed.services.runner.harnesses.length, 3);
      assert.equal(parsed.services.runner.metrics.available, true);
      assert.equal(parsed.services.runner.metrics.sample_count, 2);
      assert.deepEqual(parsed.summary, { reachable: 2, offline: 1, total: 3 });
    } finally {
      server.close();
    }
  });

  it("supports smortbox cloud metrics and browser cdp-discovery / cdp-url", async () => {
    const seen = [];
    const server = http.createServer((req, res) => {
      const parsedUrl = new URL(req.url, "http://127.0.0.1");
      seen.push({ method: req.method, pathname: parsedUrl.pathname, headers: req.headers });
      const sendJson = (status, payload) => {
        res.writeHead(status, { "Content-Type": "application/json" });
        res.end(JSON.stringify(payload));
      };

      if (req.method === "GET" && parsedUrl.pathname === "/metrics") {
        const ok = req.headers["x-node-token"] === "ntok_secret" || req.headers["x-api-key"] === "sbk_cli_valid";
        if (!ok) return sendJson(401, { error: { code: "unauthorized", message: "denied" } });
        res.writeHead(200, { "Content-Type": "text/plain; version=0.0.4; charset=utf-8" });
        res.end(
          "# HELP smortbox_cloud_orgs_total Orgs\n"
          + "smortbox_cloud_orgs_total 7\n"
          + 'smortbox_cloud_nodes_total{status="online"} 3\n',
        );
        return;
      }
      if (req.method === "GET" && parsedUrl.pathname === "/v1/sandboxes/sbx_42/browser/cdp/json/version") {
        const ok = req.headers["x-cdp-token"] === "sbcdp_v1.cli.sig" || req.headers["x-api-key"] === "sbk_cli_valid";
        if (!ok) return sendJson(401, { error: { code: "unauthorized", message: "denied" } });
        return sendJson(200, {
          Browser: "BloodBrowser/0.2.0",
          "Protocol-Version": "1.3",
          webSocketDebuggerUrl: "ws://127.0.0.1/v1/sandboxes/sbx_42/browser/cdp",
        });
      }
      if (req.method === "GET" && parsedUrl.pathname === "/v1/sandboxes/sbx_42/browser/cdp/json/list") {
        const ok = req.headers["x-cdp-token"] === "sbcdp_v1.cli.sig" || req.headers["x-api-key"] === "sbk_cli_valid";
        if (!ok) return sendJson(401, { error: { code: "unauthorized", message: "denied" } });
        return sendJson(200, [
          {
            id: "tgt_1",
            type: "page",
            title: "Docs",
            url: "https://example.com/docs",
            webSocketDebuggerUrl: "ws://127.0.0.1/v1/sandboxes/sbx_42/browser/cdp",
          },
        ]);
      }
      return sendJson(404, { error: "not_found" });
    });

    await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
    const baseUrl = `http://127.0.0.1:${server.address().port}`;

    try {
      // cloud metrics with --node-token (no API key needed)
      const metricsNode = await runCliAsync(
        ["cloud", "metrics", "--node-token", "ntok_secret", "--cloud-url", baseUrl],
        { env: { SMORTBOX_API_KEY: "" } },
      );
      assert.equal(metricsNode.status, 0, metricsNode.stderr);
      assert.match(metricsNode.stdout, /smortbox_cloud_orgs_total 7/);
      assert.equal(seen.at(-1).headers["x-node-token"], "ntok_secret");
      assert.equal(seen.at(-1).headers["x-api-key"], undefined);

      const metricsJson = await runCliAsync(
        ["cloud", "metrics", "--json", "--cloud-url", baseUrl],
        { env: { SMORTBOX_API_KEY: "sbk_cli_valid" } },
      );
      assert.equal(metricsJson.status, 0, metricsJson.stderr);
      const parsedMetrics = JSON.parse(metricsJson.stdout);
      assert.equal(parsedMetrics.samples.length, 2);
      assert.equal(parsedMetrics.samples[0].value, 7);

      // browser cdp-discovery (version with API key, list with --cdp-token and no API key)
      const cdpVersion = await runCliAsync(
        ["browser", "cdp-discovery", "sbx_42", "--cloud-url", baseUrl],
        { env: { SMORTBOX_API_KEY: "sbk_cli_valid" } },
      );
      assert.equal(cdpVersion.status, 0, cdpVersion.stderr);
      assert.match(cdpVersion.stdout, /BloodBrowser\/0\.2\.0/);
      assert.match(cdpVersion.stdout, /\/v1\/sandboxes\/sbx_42\/browser\/cdp/);

      const cdpList = await runCliAsync(
        ["browser", "cdp-discovery", "sbx_42", "--list", "--cdp-token", "sbcdp_v1.cli.sig", "--cloud-url", baseUrl],
        { env: { SMORTBOX_API_KEY: "" } },
      );
      assert.equal(cdpList.status, 0, cdpList.stderr);
      assert.match(cdpList.stdout, /CDP Targets \(sbx_42\): 1/);
      assert.match(cdpList.stdout, /tgt_1/);
      assert.equal(seen.at(-1).headers["x-cdp-token"], "sbcdp_v1.cli.sig");
      assert.equal(seen.at(-1).headers["x-api-key"], undefined);

      // browser cdp-url (http -> ws, https -> wss, token URL-encoded)
      const wsLocal = runCli([
        "browser",
        "cdp-url",
        "sbx_42",
        "--cdp-token",
        "sbcdp_v1.a+b/c=1",
        "--cloud-url",
        "http://127.0.0.1:8090",
      ]);
      assert.equal(wsLocal.status, 0, wsLocal.stderr);
      assert.equal(
        wsLocal.stdout.trim(),
        "ws://127.0.0.1:8090/v1/sandboxes/sbx_42/browser/cdp?token=sbcdp_v1.a%2Bb%2Fc%3D1",
      );

      const wssRemote = runCli([
        "browser",
        "cdp-url",
        "sbx_42",
        "--cloud-url",
        "https://api.smortbox.dev",
        "--json",
      ]);
      assert.equal(wssRemote.status, 0, wssRemote.stderr);
      assert.deepEqual(JSON.parse(wssRemote.stdout), {
        sandbox_id: "sbx_42",
        ws_url: "wss://api.smortbox.dev/v1/sandboxes/sbx_42/browser/cdp",
        has_token: false,
      });
    } finally {
      server.close();
    }
  });

  it("supports all Wave 5 smortbox runner subcommands against a mock runner server", async () => {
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
          body: jsonBody,
        });
        const sendJson = (status, payload) => {
          res.writeHead(status, { "Content-Type": "application/json" });
          res.end(JSON.stringify(payload));
        };

        if (req.method === "GET" && parsedUrl.pathname === "/v1/threads") {
          const list = [{ id: "thr_1", title: "Main", harness: "claude_code", state: "idle", archived: false, is_side_chat: false }];
          if (parsedUrl.searchParams.get("include_archived") === "true") {
            list.push({ id: "thr_2", title: "Old", harness: "codex", state: "closed", archived: true, is_side_chat: false });
          }
          return sendJson(200, list);
        }
        if (req.method === "POST" && parsedUrl.pathname === "/v1/threads/thr_1/exec") {
          return sendJson(200, {
            ok: true,
            exit_code: 0,
            stdout: `ran: ${jsonBody.command}\n`,
            stderr: "",
            guard_blocked: false,
            approval_required: false,
          });
        }
        if (req.method === "GET" && parsedUrl.pathname === "/v1/threads/thr_1/approvals") {
          return sendJson(200, [
            { id: "apr_9", thread_id: "thr_1", command: "git push --force", status: "pending" },
          ]);
        }
        if (req.method === "GET" && parsedUrl.pathname === "/v1/threads/thr_2/approvals") {
          return sendJson(200, []);
        }
        if (req.method === "POST" && parsedUrl.pathname === "/v1/threads/thr_1/approvals/apr_9") {
          return sendJson(200, {
            approval: {
              id: "apr_9",
              thread_id: "thr_1",
              status: jsonBody.decision === "approve" ? "approved" : "denied",
            },
            stdout: jsonBody.decision === "approve" ? "pushed\n" : "",
            stderr: "",
            exit_code: jsonBody.decision === "approve" ? 0 : null,
            ok: jsonBody.decision === "approve",
          });
        }
        if (req.method === "GET" && parsedUrl.pathname === "/v1/credentials") {
          return sendJson(200, [
            { provider: "claude_code", label: "Work", updated_at: "2026-12-29T00:00:00Z" },
          ]);
        }
        if (req.method === "POST" && parsedUrl.pathname === "/v1/credentials") {
          return sendJson(201, {
            provider: jsonBody.provider,
            label: jsonBody.label ?? "Default",
            updated_at: "2026-12-29T00:00:00Z",
          });
        }
        if (req.method === "DELETE" && parsedUrl.pathname === "/v1/credentials/claude_code") {
          return sendJson(200, { deleted: true, provider: "claude_code" });
        }
        if (req.method === "POST" && parsedUrl.pathname === "/v1/threads/thr_1/browse") {
          return sendJson(200, {
            ok: true,
            op: jsonBody.op,
            content_type: "text/markdown; charset=utf-8",
            content: `# Browsed ${jsonBody.url ?? ""}`,
            base64: null,
            bytes_len: 28,
          });
        }
        if (req.method === "PATCH" && parsedUrl.pathname === "/v1/threads/thr_1") {
          return sendJson(200, {
            id: "thr_1",
            title: jsonBody.title ?? "Main",
            model: jsonBody.model ?? "claude-sonnet-4-6",
            effort: jsonBody.effort ?? "high",
            computer_access: jsonBody.computer_access ?? "full",
            archived: jsonBody.archived ?? false,
            state: "idle",
          });
        }
        if (req.method === "GET" && parsedUrl.pathname === "/v1/threads/search") {
          return sendJson(200, [
            {
              thread: { id: "thr_1", title: "Auth bug", archived: false },
              matched_fields: ["title", "events"],
              matching_events_count: 2,
              snippet: "Fixed auth bug in middleware",
            },
          ]);
        }
        if (req.method === "GET" && parsedUrl.pathname === "/v1/threads/thr_1/export") {
          const fmt = parsedUrl.searchParams.get("format") ?? "markdown";
          if (fmt === "json") {
            return sendJson(200, {
              thread: { id: "thr_1", title: "Main" },
              events: [{ seq: 1, kind: "user.prompt" }],
              approvals: [],
              exported_at: "2026-12-29T00:00:00Z",
            });
          }
          res.writeHead(200, { "Content-Type": "text/markdown; charset=utf-8" });
          res.end("# Main (`thr_1`)\n\nExported transcript\n");
          return;
        }
        if (req.method === "GET" && parsedUrl.pathname === "/v1/automations/auto_1/runs") {
          return sendJson(200, [
            {
              id: "arun_1",
              automation_id: "auto_1",
              thread_id: "thr_1",
              trigger: "manual",
              status: "ok",
              error: null,
              started_at: "2026-12-29T00:00:00Z",
              finished_at: "2026-12-29T00:00:02Z",
            },
          ]);
        }
        return sendJson(404, { error: `unhandled ${req.method} ${parsedUrl.pathname}` });
      });
    });

    await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
    const baseUrl = `http://127.0.0.1:${server.address().port}`;
    const env = { SMORTBOX_API_KEY: "sbk_cli_valid" };

    try {
      // 1. runner exec
      const execRes = await runCliAsync(
        ["runner", "exec", "thr_1", "cargo test", "--workdir", "/work", "--runner-url", baseUrl],
        { env },
      );
      assert.equal(execRes.status, 0, execRes.stderr);
      assert.match(execRes.stdout, /ran: cargo test/);
      assert.deepEqual(seen.at(-1).body, { command: "cargo test", workdir: "/work" });

      // 2. runner approvals list / approve / deny
      const aprListAll = await runCliAsync(["runner", "approvals", "list", "--runner-url", baseUrl], { env });
      assert.equal(aprListAll.status, 0, aprListAll.stderr);
      assert.match(aprListAll.stdout, /Approvals: 1/);
      assert.match(aprListAll.stdout, /apr_9/);

      const aprListOne = await runCliAsync(["runner", "approvals", "list", "thr_1", "--runner-url", baseUrl], { env });
      assert.equal(aprListOne.status, 0, aprListOne.stderr);
      assert.match(aprListOne.stdout, /git push --force/);

      const aprApprove = await runCliAsync(["runner", "approvals", "approve", "apr_9", "--runner-url", baseUrl], { env });
      assert.equal(aprApprove.status, 0, aprApprove.stderr);
      assert.match(aprApprove.stdout, /Approval apr_9 \(thr_1\): approved/);
      assert.equal(seen.at(-1).pathname, "/v1/threads/thr_1/approvals/apr_9");
      assert.equal(seen.at(-1).body.decision, "approve");

      const aprDeny = await runCliAsync(
        ["runner", "approvals", "deny", "apr_9", "--thread", "thr_1", "--runner-url", baseUrl],
        { env },
      );
      assert.equal(aprDeny.status, 0, aprDeny.stderr);
      assert.match(aprDeny.stdout, /Approval apr_9 \(thr_1\): denied/);
      assert.equal(seen.at(-1).body.decision, "deny");

      // 3. runner credentials list / set / delete
      const credList = await runCliAsync(["runner", "credentials", "list", "--runner-url", baseUrl], { env });
      assert.equal(credList.status, 0, credList.stderr);
      assert.match(credList.stdout, /claude_code \(Work\)/);

      const credSet = await runCliAsync(
        ["runner", "credentials", "set", "claude_code", "sk-super-secret", "--label", "Work", "--runner-url", baseUrl],
        { env },
      );
      assert.equal(credSet.status, 0, credSet.stderr);
      assert.match(credSet.stdout, /Stored credentials for claude_code \(Work\)/);
      assert.doesNotMatch(credSet.stdout, /sk-super-secret/);
      assert.deepEqual(seen.at(-1).body, {
        provider: "claude_code",
        credentials: { api_key: "sk-super-secret" },
        label: "Work",
      });

      const credDel = await runCliAsync(
        ["runner", "credentials", "delete", "claude_code", "--runner-url", baseUrl],
        { env },
      );
      assert.equal(credDel.status, 0, credDel.stderr);
      assert.match(credDel.stdout, /Deleted credentials for claude_code/);

      // 4. runner browse
      const browseRes = await runCliAsync(
        [
          "runner",
          "browse",
          "thr_1",
          "evaluate",
          "--url",
          "https://example.com",
          "--selector",
          "main",
          "--text",
          "hello",
          "--expression",
          "document.title",
          "--full-page",
          "--runner-url",
          baseUrl,
        ],
        { env },
      );
      assert.equal(browseRes.status, 0, browseRes.stderr);
      assert.match(browseRes.stdout, /# Browsed https:\/\/example\.com/);
      assert.deepEqual(seen.at(-1).body, {
        op: "evaluate",
        url: "https://example.com",
        selector: "main",
        text: "hello",
        script: "document.title",
        expression: "document.title",
        full_page: true,
      });

      // 5. runner update
      const updateRes = await runCliAsync(
        [
          "runner",
          "update",
          "thr_1",
          "--title",
          "Renamed CLI",
          "--model",
          "claude-opus-4-6",
          "--effort",
          "high",
          "--computer-access",
          "full",
          "--archived",
          "true",
          "--runner-url",
          baseUrl,
        ],
        { env },
      );
      assert.equal(updateRes.status, 0, updateRes.stderr);
      assert.match(updateRes.stdout, /Updated thread thr_1/);
      assert.match(updateRes.stdout, /Archived: true/);
      assert.equal(seen.at(-1).method, "PATCH");
      assert.deepEqual(seen.at(-1).body, {
        title: "Renamed CLI",
        model: "claude-opus-4-6",
        effort: "high",
        computer_access: "full",
        archived: true,
      });

      const unarchiveRes = await runCliAsync(
        ["runner", "update", "thr_1", "--archived", "false", "--runner-url", baseUrl],
        { env },
      );
      assert.equal(unarchiveRes.status, 0, unarchiveRes.stderr);
      assert.deepEqual(seen.at(-1).body, { archived: false });

      // 6. runner search
      const searchRes = await runCliAsync(
        ["runner", "search", "auth bug", "--include-archived", "--limit", "5", "--runner-url", baseUrl],
        { env },
      );
      assert.equal(searchRes.status, 0, searchRes.stderr);
      assert.match(searchRes.stdout, /Search "auth bug": 1 match/);
      assert.match(searchRes.stdout, /Fixed auth bug in middleware/);
      assert.deepEqual(seen.at(-1).query, { q: "auth bug", include_archived: "true", limit: "5" });

      // 7. runner export (markdown & json)
      const exportMd = await runCliAsync(
        ["runner", "export", "thr_1", "--format", "markdown", "--runner-url", baseUrl],
        { env },
      );
      assert.equal(exportMd.status, 0, exportMd.stderr);
      assert.match(exportMd.stdout, /Exported transcript/);

      const exportJson = await runCliAsync(
        ["runner", "export", "thr_1", "--format", "json", "--runner-url", baseUrl],
        { env },
      );
      assert.equal(exportJson.status, 0, exportJson.stderr);
      assert.equal(JSON.parse(exportJson.stdout).thread.id, "thr_1");

      // 8. runner runs
      const runsRes = await runCliAsync(
        ["runner", "runs", "auto_1", "--limit", "10", "--runner-url", baseUrl],
        { env },
      );
      assert.equal(runsRes.status, 0, runsRes.stderr);
      assert.match(runsRes.stdout, /Automation Runs \(auto_1\): 1/);
      assert.match(runsRes.stdout, /arun_1\s+\[ok\]/);
      assert.equal(seen.at(-1).query.limit, "10");

      // 9. runner threads
      const threadsRes = await runCliAsync(
        ["runner", "threads", "--include-archived", "--runner-url", baseUrl],
        { env },
      );
      assert.equal(threadsRes.status, 0, threadsRes.stderr);
      assert.match(threadsRes.stdout, /Threads: 2/);
      assert.match(threadsRes.stdout, /thr_2/);
    } finally {
      server.close();
    }
  });

  it("validates Wave 5 CLI flags and rejects invalid inputs", () => {
    const emptyUpdate = runCli(["runner", "update", "thr_1"]);
    assert.notEqual(emptyUpdate.status, 0);
    assert.match(emptyUpdate.stderr, /requires at least one of/);

    const badArchived = runCli(["runner", "update", "thr_1", "--archived", "maybe"]);
    assert.notEqual(badArchived.status, 0);
    assert.match(badArchived.stderr, /--archived must be true or false/);

    const badEffort = runCli(["runner", "update", "thr_1", "--effort", "turbo"]);
    assert.notEqual(badEffort.status, 0);
    assert.match(badEffort.stderr, /invalid --effort/);

    const badFormat = runCli(["runner", "export", "thr_1", "--format", "yaml"]);
    assert.notEqual(badFormat.status, 0);
    assert.match(badFormat.stderr, /invalid --format/);

    const badCloudSub = runCli(["cloud", "nope"]);
    assert.notEqual(badCloudSub.status, 0);
    assert.match(badCloudSub.stderr, /unknown cloud subcommand/);

    const badRunnerSub = runCli(["runner", "nope"]);
    assert.notEqual(badRunnerSub.status, 0);
    assert.match(badRunnerSub.stderr, /unknown runner subcommand/);

    const insecureStatus = runCli(["status", "--cloud-url", "http://api.smortbox.dev"]);
    assert.notEqual(insecureStatus.status, 0);
    assert.match(insecureStatus.stderr, /https:\/\//);
  });
});

describe("Wave 6 unified CLI commands (template, cloud rotate-key/usage-export/drain-node, runner checkpoints/fork/files/metrics)", () => {
  it("supports template CRUD and cloud rotate-key, usage-export, and drain-node", async () => {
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
        const sendJson = (status, payload) => {
          res.writeHead(status, { "Content-Type": "application/json" });
          res.end(JSON.stringify(payload));
        };

        if (req.method === "GET" && parsedUrl.pathname === "/v1/templates") {
          return sendJson(200, {
            templates: [
              { id: "tpl_cli_1", name: "web-agent", image: "agent-browser", cpus: 2, memory_mb: 2048, blood_browser: true },
            ],
          });
        }
        if (req.method === "POST" && parsedUrl.pathname === "/v1/templates") {
          return sendJson(201, {
            id: "tpl_cli_2",
            name: jsonBody.name,
            image: jsonBody.image,
            cpus: jsonBody.cpus ?? 1,
            memory_mb: jsonBody.memory_mb ?? 512,
            blood_browser: Boolean(jsonBody.blood_browser),
          });
        }
        if (req.method === "DELETE" && parsedUrl.pathname === "/v1/templates/tpl_cli_2") {
          return sendJson(200, { id: "tpl_cli_2", deleted: true });
        }
        if (req.method === "POST" && parsedUrl.pathname === "/v1/keys/key_old/rotate") {
          return sendJson(200, {
            rotated_from: "key_old",
            key: { id: "key_new", name: "prod-bot", scopes: ["machines:write"] },
            plaintext: "sbk_cli_rotated_secret",
            api_key: "sbk_cli_rotated_secret",
          });
        }
        if (req.method === "GET" && parsedUrl.pathname === "/v1/usage/export") {
          const fmt = parsedUrl.searchParams.get("format") ?? "csv";
          if (fmt === "json") {
            return sendJson(200, {
              org_id: "org_acme",
              count: 1,
              total_cost_microdollars: 4200,
              entries: [{ id: "u1", sandbox_id: "sbx_1", metric: "compute_seconds", quantity: 100, unit_microdollars: 42, cost_microdollars: 4200, created_at: "2026-12-29T00:00:00Z" }],
            });
          }
          res.writeHead(200, { "Content-Type": "text/csv; charset=utf-8" });
          res.end("id,sandbox_id,metric,quantity,unit_microdollars,cost_microdollars,created_at\r\nu1,sbx_1,compute_seconds,100,42,4200,2026-12-29T00:00:00Z\r\n");
          return;
        }
        if (req.method === "PATCH" && parsedUrl.pathname === "/v1/nodes/node-1") {
          const hasAuth = req.headers["x-node-token"] === "ntok_ops" || req.headers["x-api-key"] === "sbk_cli_valid";
          if (!hasAuth) return sendJson(401, { error: { code: "unauthorized", message: "denied" } });
          return sendJson(200, {
            id: "node-1",
            region: jsonBody.region ?? "us-east-1",
            status: jsonBody.status,
            effective_status: jsonBody.status,
          });
        }
        return sendJson(404, { error: { code: "not_found", message: `unhandled ${req.method} ${parsedUrl.pathname}` } });
      });
    });

    await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
    const baseUrl = `http://127.0.0.1:${server.address().port}`;
    const env = { SMORTBOX_API_KEY: "sbk_cli_valid" };
    const tmpDir = makeTmpDir("smortbox-wave6-cli-");

    try {
      // 1. template list / create / delete
      const tplList = await runCliAsync(["template", "list", "--cloud-url", baseUrl], { env });
      assert.equal(tplList.status, 0, tplList.stderr);
      assert.match(tplList.stdout, /Templates: 1/);
      assert.match(tplList.stdout, /web-agent/);
      assert.match(tplList.stdout, /\[blood-browser\]/);

      const tplCreate = await runCliAsync(
        [
          "template",
          "create",
          "--name",
          "ci-runner",
          "--image",
          "ci",
          "--cpus",
          "4",
          "--memory-mb",
          "4096",
          "--blood-browser",
          "--json",
          "--cloud-url",
          baseUrl,
        ],
        { env },
      );
      assert.equal(tplCreate.status, 0, tplCreate.stderr);
      const createdTpl = JSON.parse(tplCreate.stdout);
      assert.equal(createdTpl.id, "tpl_cli_2");
      assert.equal(createdTpl.blood_browser, true);
      assert.deepEqual(seen.at(-1).body, {
        name: "ci-runner",
        image: "ci",
        cpus: 4,
        memory_mb: 4096,
        blood_browser: true,
      });

      const tplDelete = await runCliAsync(["template", "delete", "tpl_cli_2", "--cloud-url", baseUrl], { env });
      assert.equal(tplDelete.status, 0, tplDelete.stderr);
      assert.match(tplDelete.stdout, /Deleted template tpl_cli_2/);

      // 2. cloud rotate-key
      const rotated = await runCliAsync(["cloud", "rotate-key", "key_old", "--cloud-url", baseUrl], { env });
      assert.equal(rotated.status, 0, rotated.stderr);
      assert.match(rotated.stdout, /Rotated Key: key_old -> key_new/);
      assert.match(rotated.stdout, /sbk_cli_rotated_secret/);

      // 3. cloud usage-export (csv to -o file, json to stdout)
      const csvFile = path.join(tmpDir, "usage.csv");
      const exportCsv = await runCliAsync(
        ["cloud", "usage-export", "--format", "csv", "-o", csvFile, "--cloud-url", baseUrl],
        { env },
      );
      assert.equal(exportCsv.status, 0, exportCsv.stderr);
      assert.match(exportCsv.stdout, /Wrote \d+ bytes/);
      assert.match(fs.readFileSync(csvFile, "utf8"), /id,sandbox_id,metric/);

      const exportJson = await runCliAsync(
        ["cloud", "usage-export", "--format", "json", "--cloud-url", baseUrl],
        { env },
      );
      assert.equal(exportJson.status, 0, exportJson.stderr);
      assert.equal(JSON.parse(exportJson.stdout).total_cost_microdollars, 4200);

      // 4. cloud drain-node (default draining with API key + healthy with --node-token)
      const drained = await runCliAsync(["cloud", "drain-node", "node-1", "--cloud-url", baseUrl], { env });
      assert.equal(drained.status, 0, drained.stderr);
      assert.match(drained.stdout, /Node node-1: status=draining/);
      assert.equal(seen.at(-1).method, "PATCH");
      assert.deepEqual(seen.at(-1).body, { status: "draining" });

      const healthy = await runCliAsync(
        ["cloud", "drain-node", "node-1", "--status", "healthy", "--node-token", "ntok_ops", "--cloud-url", baseUrl],
        { env: { SMORTBOX_API_KEY: "" } },
      );
      assert.equal(healthy.status, 0, healthy.stderr);
      assert.match(healthy.stdout, /status=healthy/);
      assert.equal(seen.at(-1).headers["x-node-token"], "ntok_ops");
      assert.equal(seen.at(-1).headers["x-api-key"], undefined);
    } finally {
      server.close();
      fs.rmSync(tmpDir, { recursive: true, force: true });
    }
  });

  it("supports runner checkpoint, checkpoints, restore, fork, files, file, and metrics", async () => {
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
        const sendJson = (status, payload) => {
          res.writeHead(status, { "Content-Type": "application/json" });
          res.end(JSON.stringify(payload));
        };

        if (req.method === "POST" && parsedUrl.pathname === "/v1/threads/thr_1/checkpoints") {
          return sendJson(201, {
            id: "chk_cli_1",
            thread_id: "thr_1",
            label: jsonBody?.label ?? "auto",
            kind: "workspace_bundle",
            files_count: 6,
            created_at: "2026-12-29T00:00:00Z",
          });
        }
        if (req.method === "GET" && parsedUrl.pathname === "/v1/threads/thr_1/checkpoints") {
          return sendJson(200, {
            checkpoints: [
              { id: "chk_cli_1", thread_id: "thr_1", label: "before-fix", kind: "workspace_bundle", files_count: 6, created_at: "2026-12-29T00:00:00Z" },
            ],
          });
        }
        if (req.method === "POST" && parsedUrl.pathname === "/v1/threads/thr_1/checkpoints/chk_cli_1/restore") {
          return sendJson(200, {
            restored: true,
            checkpoint: { id: "chk_cli_1", thread_id: "thr_1", label: "before-fix", kind: "workspace_bundle", files_count: 6 },
            files_restored: 6,
          });
        }
        if (req.method === "POST" && parsedUrl.pathname === "/v1/threads/thr_1/fork") {
          return sendJson(201, {
            thread: {
              id: "thr_fork_cli",
              title: jsonBody?.title ?? "Fork",
              harness: jsonBody?.harness ?? "codex",
              mode: "worktree",
              state: "idle",
            },
            copied_events: 5,
            forked_from: "thr_1",
          });
        }
        if (req.method === "GET" && parsedUrl.pathname === "/v1/threads/thr_1/files") {
          return sendJson(200, {
            path: parsedUrl.searchParams.get("path") ?? ".",
            entries: [
              { name: "src", path: "src", is_dir: true, size: 0 },
              { name: "main.rs", path: "src/main.rs", is_dir: false, size: 120 },
            ],
          });
        }
        if (req.method === "GET" && parsedUrl.pathname === "/v1/threads/thr_1/files/content") {
          const p = parsedUrl.searchParams.get("path") ?? "";
          if (p.endsWith(".bin")) {
            return sendJson(200, { path: p, content: null, base64: Buffer.from([1, 2, 3, 4]).toString("base64"), is_binary: true, bytes_len: 4 });
          }
          return sendJson(200, { path: p, content: "fn main() {}\n", base64: null, is_binary: false, bytes_len: 13 });
        }
        if (req.method === "GET" && parsedUrl.pathname === "/metrics") {
          res.writeHead(200, { "Content-Type": "text/plain; version=0.0.4; charset=utf-8" });
          res.end('# TYPE smortbox_runner_checkpoints_total gauge\nsmortbox_runner_checkpoints_total 11\nsmortbox_runner_http_requests_total 77\n');
          return;
        }
        return sendJson(404, { error: `unhandled ${req.method} ${parsedUrl.pathname}` });
      });
    });

    await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
    const baseUrl = `http://127.0.0.1:${server.address().port}`;
    const env = { SMORTBOX_API_KEY: "sbk_cli_valid" };
    const tmpDir = makeTmpDir("smortbox-wave6-runner-");

    try {
      const cpCreate = await runCliAsync(
        ["runner", "checkpoint", "thr_1", "--label", "before-fix", "--runner-url", baseUrl],
        { env },
      );
      assert.equal(cpCreate.status, 0, cpCreate.stderr);
      assert.match(cpCreate.stdout, /Checkpoint:\s+chk_cli_1/);
      assert.match(cpCreate.stdout, /Label:\s+before-fix/);
      assert.deepEqual(seen.at(-1).body, { label: "before-fix" });

      const cpList = await runCliAsync(
        ["runner", "checkpoints", "thr_1", "--limit", "10", "--runner-url", baseUrl],
        { env },
      );
      assert.equal(cpList.status, 0, cpList.stderr);
      assert.match(cpList.stdout, /Checkpoints \(thr_1\): 1/);
      assert.match(cpList.stdout, /chk_cli_1/);
      assert.equal(seen.at(-1).query.limit, "10");

      const cpRestore = await runCliAsync(
        ["runner", "restore", "thr_1", "chk_cli_1", "--runner-url", baseUrl],
        { env },
      );
      assert.equal(cpRestore.status, 0, cpRestore.stderr);
      assert.match(cpRestore.stdout, /Restored checkpoint chk_cli_1 on thread thr_1 \(files_restored=6\)/);

      const forkRes = await runCliAsync(
        ["runner", "fork", "thr_1", "--title", "Try Rust", "--harness", "codex", "--runner-url", baseUrl],
        { env },
      );
      assert.equal(forkRes.status, 0, forkRes.stderr);
      assert.match(forkRes.stdout, /Forked Thread: thr_fork_cli \(from thr_1\)/);
      assert.match(forkRes.stdout, /Harness:\s+codex/);
      assert.deepEqual(seen.at(-1).body, { title: "Try Rust", harness: "codex" });

      const filesRes = await runCliAsync(
        ["runner", "files", "thr_1", "--path", "src", "--runner-url", baseUrl],
        { env },
      );
      assert.equal(filesRes.status, 0, filesRes.stderr);
      assert.match(filesRes.stdout, /Files \(thr_1:src\): 2/);
      assert.match(filesRes.stdout, /main\.rs/);
      assert.equal(seen.at(-1).query.path, "src");

      const fileText = await runCliAsync(
        ["runner", "file", "thr_1", "src/main.rs", "--runner-url", baseUrl],
        { env },
      );
      assert.equal(fileText.status, 0, fileText.stderr);
      assert.equal(fileText.stdout, "fn main() {}\n");

      const binPath = path.join(tmpDir, "blob.bin");
      const fileBin = await runCliAsync(
        ["runner", "file", "thr_1", "blob.bin", "-o", binPath, "--runner-url", baseUrl],
        { env },
      );
      assert.equal(fileBin.status, 0, fileBin.stderr);
      assert.deepEqual(fs.readFileSync(binPath), Buffer.from([1, 2, 3, 4]));

      const metricsRaw = await runCliAsync(
        ["runner", "metrics", "--token", "rtok_cli", "--runner-url", baseUrl],
        { env: { SMORTBOX_API_KEY: "" } },
      );
      assert.equal(metricsRaw.status, 0, metricsRaw.stderr);
      assert.match(metricsRaw.stdout, /smortbox_runner_checkpoints_total 11/);
      assert.equal(seen.at(-1).headers["x-runner-token"], "rtok_cli");

      const metricsJson = await runCliAsync(
        ["runner", "metrics", "--json", "--runner-url", baseUrl],
        { env },
      );
      assert.equal(metricsJson.status, 0, metricsJson.stderr);
      const parsedMetrics = JSON.parse(metricsJson.stdout);
      assert.equal(parsedMetrics.samples.length, 2);
      assert.equal(parsedMetrics.samples[0].value, 11);
    } finally {
      server.close();
      fs.rmSync(tmpDir, { recursive: true, force: true });
    }
  });

  it("validates Wave 6 CLI flags and rejects invalid inputs", () => {
    const badStatus = runCli(["cloud", "drain-node", "node-1", "--status", "exploding"]);
    assert.notEqual(badStatus.status, 0);
    assert.match(badStatus.stderr, /invalid --status/);

    const badUsageFmt = runCli(["cloud", "usage-export", "--format", "xml"]);
    assert.notEqual(badUsageFmt.status, 0);
    assert.match(badUsageFmt.stderr, /invalid --format/);

    const missingTplName = runCli(["template", "create"], { env: { SMORTBOX_API_KEY: "sbk_test" } });
    assert.notEqual(missingTplName.status, 0);
    assert.match(missingTplName.stderr, /requires --name/);

    const badTplSub = runCli(["template", "unknown"]);
    assert.notEqual(badTplSub.status, 0);
    assert.match(badTplSub.stderr, /unknown template subcommand/);
  });
});
