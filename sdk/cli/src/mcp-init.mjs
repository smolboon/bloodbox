import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { expandHome } from "./skills.mjs";

export const DEFAULT_API_URL = "https://api.smortbox.dev";
export const DEFAULT_HOSTED_MCP_URL = "https://api.smortbox.dev/mcp";
export const DEFAULT_STDIO_COMMAND = "smortbox-mcp";

export const MCP_CLIENTS = {
  claude: {
    name: "claude",
    label: "Claude Code",
    rootKey: "mcpServers",
    envRef: "${SMORTBOX_API_KEY}",
    defaultPath: (homeDir) => path.join(homeDir, ".claude.json"),
    buildEntry({ hosted, hostedUrl, apiUrl, command, tokenValue }) {
      if (hosted) {
        return {
          type: "http",
          url: hostedUrl,
          headers: {
            Authorization: `Bearer ${tokenValue}`,
          },
        };
      }
      return {
        type: "stdio",
        command,
        args: [],
        env: {
          SMORTBOX_URL: apiUrl,
          SMORTBOX_API_KEY: tokenValue,
        },
      };
    },
  },
  cursor: {
    name: "cursor",
    label: "Cursor",
    rootKey: "mcpServers",
    envRef: "${env:SMORTBOX_API_KEY}",
    defaultPath: (homeDir) => path.join(homeDir, ".cursor", "mcp.json"),
    buildEntry({ hosted, hostedUrl, apiUrl, command, tokenValue }) {
      if (hosted) {
        return {
          url: hostedUrl,
          headers: {
            Authorization: `Bearer ${tokenValue}`,
          },
        };
      }
      return {
        command,
        args: [],
        env: {
          SMORTBOX_URL: apiUrl,
          SMORTBOX_API_KEY: tokenValue,
        },
      };
    },
  },
  codex: {
    name: "codex",
    label: "Codex",
    rootKey: "mcpServers",
    envRef: "${SMORTBOX_API_KEY}",
    defaultPath: (homeDir) => path.join(homeDir, ".codex", "mcp.json"),
    buildEntry({ hosted, hostedUrl, apiUrl, command, tokenValue }) {
      if (hosted) {
        return {
          type: "http",
          url: hostedUrl,
          headers: {
            Authorization: `Bearer ${tokenValue}`,
          },
        };
      }
      return {
        type: "stdio",
        command,
        args: [],
        env: {
          SMORTBOX_URL: apiUrl,
          SMORTBOX_API_KEY: tokenValue,
        },
      };
    },
  },
  opencode: {
    name: "opencode",
    label: "OpenCode",
    rootKey: "mcp",
    envRef: "{env:SMORTBOX_API_KEY}",
    defaultPath: (homeDir) => path.join(homeDir, ".config", "opencode", "opencode.json"),
    buildEntry({ hosted, hostedUrl, apiUrl, command, tokenValue }) {
      if (hosted) {
        return {
          type: "remote",
          url: hostedUrl,
          headers: {
            Authorization: `Bearer ${tokenValue}`,
          },
          enabled: true,
        };
      }
      return {
        type: "local",
        command: [command],
        environment: {
          SMORTBOX_URL: apiUrl,
          SMORTBOX_API_KEY: tokenValue,
        },
        enabled: true,
      };
    },
  },
  antigravity: {
    name: "antigravity",
    label: "Antigravity",
    rootKey: "mcpServers",
    envRef: "${SMORTBOX_API_KEY}",
    defaultPath: (homeDir) => path.join(homeDir, ".gemini", "config", "mcp_config.json"),
    buildEntry({ hosted, hostedUrl, apiUrl, command, tokenValue }) {
      if (hosted) {
        return {
          url: hostedUrl,
          headers: {
            Authorization: `Bearer ${tokenValue}`,
          },
        };
      }
      return {
        command,
        args: [],
        env: {
          SMORTBOX_URL: apiUrl,
          SMORTBOX_API_KEY: tokenValue,
        },
      };
    },
  },
};

export const SUPPORTED_CLIENTS = Object.keys(MCP_CLIENTS);

function isPlainObject(value) {
  return value !== null && typeof value === "object" && !Array.isArray(value);
}

function normalizeHostedUrl(rawUrl) {
  if (!rawUrl) return DEFAULT_HOSTED_MCP_URL;
  const trimmed = rawUrl.replace(/\/+$/, "");
  return trimmed.endsWith("/mcp") ? trimmed : `${trimmed}/mcp`;
}

export function initMcpConfig({
  client,
  hosted = false,
  inlineKey = false,
  configPath,
  homeDir = os.homedir(),
  url,
  apiKey,
  command = DEFAULT_STDIO_COMMAND,
  env = process.env,
  dryRun = false,
} = {}) {
  const normalizedClient = String(client || "").toLowerCase();
  const spec = MCP_CLIENTS[normalizedClient];
  if (!spec) {
    throw new Error(
      `unsupported MCP client "${client || ""}" (supported: ${SUPPORTED_CLIENTS.join(", ")})`,
    );
  }

  let tokenValue = spec.envRef;
  if (inlineKey) {
    const resolvedKey = apiKey || env.SMORTBOX_API_KEY;
    if (!resolvedKey) {
      throw new Error(
        "--inline-key requires SMORTBOX_API_KEY in the environment or --api-key <key>",
      );
    }
    tokenValue = resolvedKey;
  }

  const resolvedHome = path.resolve(homeDir);
  const targetPath = configPath
    ? path.resolve(expandHome(configPath, resolvedHome))
    : spec.defaultPath(resolvedHome);

  const apiUrl = (url || env.SMORTBOX_URL || DEFAULT_API_URL).replace(/\/+$/, "");
  const hostedUrl = normalizeHostedUrl(url);

  const entry = spec.buildEntry({
    hosted,
    hostedUrl,
    apiUrl,
    command,
    tokenValue,
  });

  let existingText = null;
  let existing = {};
  if (fs.existsSync(targetPath)) {
    existingText = fs.readFileSync(targetPath, "utf8");
    if (existingText.trim().length > 0) {
      try {
        existing = JSON.parse(existingText);
      } catch (error) {
        throw new Error(
          `refusing to overwrite invalid JSON in ${targetPath}: ${error.message}`,
        );
      }
      if (!isPlainObject(existing)) {
        throw new Error(
          `refusing to overwrite non-object JSON in ${targetPath}`,
        );
      }
    }
  }

  const existingServers = existing[spec.rootKey];
  if (existingServers !== undefined && !isPlainObject(existingServers)) {
    throw new Error(
      `expected "${spec.rootKey}" to be a JSON object in ${targetPath}`,
    );
  }

  const merged = {
    ...existing,
    [spec.rootKey]: {
      ...(existingServers ?? {}),
      smortbox: entry,
    },
  };

  const nextText = `${JSON.stringify(merged, null, 2)}\n`;
  let status = "created";
  if (existingText !== null) {
    status = existingText === nextText ? "unchanged" : "updated";
  }

  if (!dryRun && status !== "unchanged") {
    fs.mkdirSync(path.dirname(targetPath), { recursive: true });
    fs.writeFileSync(targetPath, nextText, {
      encoding: "utf8",
      mode: inlineKey ? 0o600 : 0o644,
    });
    if (inlineKey) {
      try {
        fs.chmodSync(targetPath, 0o600);
      } catch {
        // Best effort on platforms that ignore POSIX file modes.
      }
    }
  }

  return {
    client: normalizedClient,
    label: spec.label,
    mode: hosted ? "hosted" : "stdio",
    configPath: targetPath,
    rootKey: spec.rootKey,
    entry,
    status,
    config: merged,
    dryRun,
  };
}

export function mcpHelpText() {
  return `Usage: smortbox mcp <command> [options]

Commands:
  init <client>     Write or merge Smortbox MCP JSON config for an AI client
  list              List supported MCP clients and their default config paths

Clients:
  claude            ~/.claude.json (mcpServers.smortbox)
  cursor            ~/.cursor/mcp.json (mcpServers.smortbox)
  codex             ~/.codex/mcp.json (mcpServers.smortbox)
  opencode          ~/.config/opencode/opencode.json (mcp.smortbox)
  antigravity       ~/.gemini/config/mcp_config.json (mcpServers.smortbox)

Init options:
  --hosted              Use hosted Streamable HTTP MCP (https://api.smortbox.dev/mcp)
                        instead of local stdio (smortbox-mcp)
  --inline-key          Embed SMORTBOX_API_KEY directly instead of an env placeholder
  --api-key <key>       Explicit API key to embed with --inline-key
  --url <url>           Override Smortbox API or hosted MCP URL
  --command <bin>       Override local stdio binary (default: smortbox-mcp)
  --config-path <path>  Write to a custom JSON config file path
  --home <path>         Override home directory (useful for testing)
  --dry-run             Print resulting config without writing to disk
  -h, --help            Show this help
`;
}

function takeValue(args, index, flag) {
  const value = args[index + 1];
  if (value === undefined || value.startsWith("-")) {
    throw new Error(`${flag} requires a value`);
  }
  return value;
}

export function runMcpCommand(args, io = {}) {
  const stdout = io.stdout ?? process.stdout;
  const env = io.env ?? process.env;

  if (args.length === 0 || args[0] === "-h" || args[0] === "--help" || args[0] === "help") {
    stdout.write(mcpHelpText());
    return 0;
  }

  const subcommand = args[0];
  const rest = args.slice(1);

  if (subcommand === "list") {
    let homeDir = os.homedir();
    for (let i = 0; i < rest.length; i += 1) {
      const arg = rest[i];
      if (arg === "-h" || arg === "--help") {
        stdout.write(mcpHelpText());
        return 0;
      }
      if (arg === "--home") {
        homeDir = takeValue(rest, i, "--home");
        i += 1;
      } else if (arg.startsWith("--home=")) {
        homeDir = arg.slice("--home=".length);
      } else {
        throw new Error(`unknown option for mcp list: ${arg}`);
      }
    }
    const resolvedHome = path.resolve(homeDir);
    for (const spec of Object.values(MCP_CLIENTS)) {
      stdout.write(`${spec.name.padEnd(12)} ${spec.rootKey.padEnd(11)} ${spec.defaultPath(resolvedHome)}\n`);
    }
    return 0;
  }

  if (subcommand !== "init") {
    throw new Error(`unknown mcp subcommand: ${subcommand} (expected "init" or "list")`);
  }

  const options = {
    client: undefined,
    hosted: false,
    inlineKey: false,
    configPath: undefined,
    homeDir: os.homedir(),
    url: undefined,
    apiKey: undefined,
    command: DEFAULT_STDIO_COMMAND,
    env,
    dryRun: false,
  };

  for (let i = 0; i < rest.length; i += 1) {
    const arg = rest[i];
    if (arg === "-h" || arg === "--help") {
      stdout.write(mcpHelpText());
      return 0;
    }
    if (arg === "--hosted") {
      options.hosted = true;
    } else if (arg === "--inline-key") {
      options.inlineKey = true;
    } else if (arg === "--dry-run") {
      options.dryRun = true;
    } else if (arg === "--config-path") {
      options.configPath = takeValue(rest, i, "--config-path");
      i += 1;
    } else if (arg.startsWith("--config-path=")) {
      options.configPath = arg.slice("--config-path=".length);
    } else if (arg === "--home") {
      options.homeDir = takeValue(rest, i, "--home");
      i += 1;
    } else if (arg.startsWith("--home=")) {
      options.homeDir = arg.slice("--home=".length);
    } else if (arg === "--url") {
      options.url = takeValue(rest, i, "--url");
      i += 1;
    } else if (arg.startsWith("--url=")) {
      options.url = arg.slice("--url=".length);
    } else if (arg === "--api-key") {
      options.apiKey = takeValue(rest, i, "--api-key");
      i += 1;
    } else if (arg.startsWith("--api-key=")) {
      options.apiKey = arg.slice("--api-key=".length);
    } else if (arg === "--command") {
      options.command = takeValue(rest, i, "--command");
      i += 1;
    } else if (arg.startsWith("--command=")) {
      options.command = arg.slice("--command=".length);
    } else if (arg.startsWith("-")) {
      throw new Error(`unknown option for mcp init: ${arg}`);
    } else if (!options.client) {
      options.client = arg;
    } else {
      throw new Error(`unexpected argument for mcp init: ${arg}`);
    }
  }

  if (!options.client) {
    throw new Error(`missing client name (expected one of: ${SUPPORTED_CLIENTS.join(", ")})`);
  }

  const result = initMcpConfig(options);
  const prefix = result.dryRun ? "[dry-run] " : "";
  stdout.write(
    `${prefix}${result.status} ${result.label} (${result.mode}) MCP config at ${result.configPath}\n`,
  );
  if (result.dryRun) {
    stdout.write(`${JSON.stringify(result.config, null, 2)}\n`);
  }
  return 0;
}
