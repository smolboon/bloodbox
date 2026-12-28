import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import readline from "node:readline/promises";
import { fileURLToPath } from "node:url";

const __dirname = path.dirname(fileURLToPath(import.meta.url));

export const DEFAULT_SKILL_TARGETS = [
  {
    agent: "claude",
    label: "Claude Code",
    detectDir: ".claude",
    relDir: path.join(".claude", "skills", "smortbox"),
  },
  {
    agent: "agents",
    label: "Codex / OpenCode (.agents)",
    detectDir: ".agents",
    relDir: path.join(".agents", "skills", "smortbox"),
  },
  {
    agent: "antigravity",
    label: "Antigravity / Gemini CLI",
    detectDir: ".gemini",
    relDir: path.join(".gemini", "config", "skills", "smortbox"),
  },
];

const FALLBACK_SKILL_MD = `---
name: smortbox
description: >-
  Use Smortbox Cloud Computers (Firecracker microVMs with sub-200ms resume,
  1.5s live CoW fork, desktop/Android templates, preview ports, zero-secret
  outbound proxy), Multi-Harness Runner (threads, teleport, side-chat, swarms),
  and Agent Self-Signup (login --agent).
---

# Smortbox Agent Skill

Full agent reference: https://smortbox.dev/llms.txt
Cloud API base URL: https://api.smortbox.dev

## Quick Commands

- \`smortbox login --agent\` — autonomous agent self-signup (returns \`sbk_...\` key + human claim URL)
- \`smortbox create --name dev --image default --cpus 2 --memory 2048 --pause-on-timeout\`
- \`smortbox exec <id> --stream "<cmd>"\`
- \`smortbox fork <id> --count 4\`
- \`smortbox pause <id>\` / \`smortbox resume <id>\`
- \`smortbox snapshot save <id> --name golden\`
- \`smortbox share <id> 3000\`
- \`smortbox mcp init <claude|cursor|codex|opencode|antigravity> --hosted\`
`;

export function expandHome(inputPath, homeDir = os.homedir()) {
  if (!inputPath) return inputPath;
  if (inputPath === "~") return homeDir;
  if (inputPath.startsWith("~/") || inputPath.startsWith("~\\")) {
    return path.join(homeDir, inputPath.slice(2));
  }
  return inputPath;
}

export function resolveSkillSource(explicitPath) {
  const candidates = [];
  if (explicitPath) {
    candidates.push(path.resolve(explicitPath));
  } else {
    // 1. Bundled inside package (if packed for npm)
    candidates.push(path.resolve(__dirname, "..", "skills", "smortbox", "SKILL.md"));
    // 2. Monorepo canonical location: <repo>/skills/smortbox/SKILL.md
    candidates.push(path.resolve(__dirname, "..", "..", "..", "skills", "smortbox", "SKILL.md"));
  }

  for (const candidate of candidates) {
    if (fs.existsSync(candidate) && fs.statSync(candidate).isFile()) {
      return {
        sourcePath: candidate,
        content: fs.readFileSync(candidate, "utf8"),
      };
    }
  }

  if (explicitPath) {
    throw new Error(`skill file not found: ${explicitPath}`);
  }

  return {
    sourcePath: "embedded:smortbox/SKILL.md",
    content: FALLBACK_SKILL_MD,
  };
}

export function detectSkillTargets({ homeDir = os.homedir(), dirs = [], all = false } = {}) {
  const resolvedHome = path.resolve(homeDir);

  if (dirs.length > 0) {
    const seen = new Set();
    const targets = [];
    for (const rawDir of dirs) {
      const expanded = path.resolve(expandHome(rawDir, resolvedHome));
      const skillDir = path.basename(expanded) === "smortbox"
        ? expanded
        : path.join(expanded, "smortbox");
      if (seen.has(skillDir)) continue;
      seen.add(skillDir);
      targets.push({
        agent: "custom",
        label: "Custom directory",
        dir: skillDir,
        filePath: path.join(skillDir, "SKILL.md"),
        detected: true,
      });
    }
    return targets;
  }

  const evaluated = DEFAULT_SKILL_TARGETS.map((entry) => {
    const detectPath = path.join(resolvedHome, entry.detectDir);
    const skillDir = path.join(resolvedHome, entry.relDir);
    return {
      agent: entry.agent,
      label: entry.label,
      dir: skillDir,
      filePath: path.join(skillDir, "SKILL.md"),
      detected: fs.existsSync(detectPath),
    };
  });

  if (all) {
    return evaluated;
  }

  const detectedOnly = evaluated.filter((item) => item.detected);
  // If no harness home folders exist yet (e.g., fresh machine), install into all standard locations.
  return detectedOnly.length > 0 ? detectedOnly : evaluated;
}

export async function installSkills({
  homeDir = os.homedir(),
  dirs = [],
  all = false,
  yes = false,
  skillFile,
  dryRun = false,
  stdout = process.stdout,
  stderr = process.stderr,
  stdin = process.stdin,
} = {}) {
  const { sourcePath, content } = resolveSkillSource(skillFile);
  const targets = detectSkillTargets({ homeDir, dirs, all });

  if (!yes && !dryRun && stdin && stdin.isTTY) {
    stdout.write("Smortbox skill will be installed to:\n");
    for (const target of targets) {
      stdout.write(`  - ${target.filePath} (${target.label})\n`);
    }
    const rl = readline.createInterface({ input: stdin, output: stdout });
    try {
      const answer = (await rl.question("Proceed? [Y/n] ")).trim().toLowerCase();
      if (answer === "n" || answer === "no") {
        stderr.write("smortbox: skill installation cancelled\n");
        return { sourcePath, dryRun, cancelled: true, targets: [] };
      }
    } finally {
      rl.close();
    }
  }

  const results = [];
  for (const target of targets) {
    let status = "installed";
    if (fs.existsSync(target.filePath)) {
      const existing = fs.readFileSync(target.filePath, "utf8");
      status = existing === content ? "unchanged" : "updated";
    }

    if (!dryRun && status !== "unchanged") {
      fs.mkdirSync(target.dir, { recursive: true });
      fs.writeFileSync(target.filePath, content, "utf8");
    }

    const record = { ...target, status };
    results.push(record);
    const prefix = dryRun ? "[dry-run] " : "";
    stdout.write(`${prefix}${status.padEnd(9)} ${target.filePath}\n`);
  }

  return { sourcePath, dryRun, cancelled: false, targets: results };
}

export function skillsHelpText() {
  return `Usage: smortbox skills <command> [options]

Commands:
  install     Install skills/smortbox/SKILL.md into detected agent skill folders
  list        Show detected agent skill folders and installation status

Install options:
  -y, --yes             Skip confirmation prompt
  --all                 Install into all default agent skill folders
  --dir <path>          Install into a custom skills directory (repeatable)
  --home <path>         Override home directory (useful for testing)
  --skill-file <path>   Use a specific SKILL.md source file
  --dry-run             Preview target paths without writing files
  -h, --help            Show this help

Default agent skill folders:
  ~/.claude/skills/smortbox
  ~/.agents/skills/smortbox
  ~/.gemini/config/skills/smortbox
`;
}

function takeValue(args, index, flag) {
  const value = args[index + 1];
  if (value === undefined || value.startsWith("-")) {
    throw new Error(`${flag} requires a value`);
  }
  return value;
}

export async function runSkillsCommand(args, io = {}) {
  const stdout = io.stdout ?? process.stdout;
  const stderr = io.stderr ?? process.stderr;
  const stdin = io.stdin ?? process.stdin;

  if (args.length === 0 || args[0] === "-h" || args[0] === "--help" || args[0] === "help") {
    stdout.write(skillsHelpText());
    return 0;
  }

  const subcommand = args[0];
  const rest = args.slice(1);

  if (subcommand === "list" || subcommand === "status") {
    let homeDir = os.homedir();
    for (let i = 0; i < rest.length; i += 1) {
      const arg = rest[i];
      if (arg === "-h" || arg === "--help") {
        stdout.write(skillsHelpText());
        return 0;
      }
      if (arg === "--home") {
        homeDir = takeValue(rest, i, "--home");
        i += 1;
      } else if (arg.startsWith("--home=")) {
        homeDir = arg.slice("--home=".length);
      } else {
        throw new Error(`unknown option for skills list: ${arg}`);
      }
    }
    const targets = detectSkillTargets({ homeDir, all: true });
    for (const target of targets) {
      const installed = fs.existsSync(target.filePath);
      const state = installed ? "installed" : target.detected ? "detected " : "absent   ";
      stdout.write(`${state}  ${target.filePath}\n`);
    }
    return 0;
  }

  if (subcommand !== "install") {
    throw new Error(`unknown skills subcommand: ${subcommand} (expected "install" or "list")`);
  }

  const options = {
    homeDir: os.homedir(),
    dirs: [],
    all: false,
    yes: false,
    skillFile: undefined,
    dryRun: false,
    stdout,
    stderr,
    stdin,
  };

  for (let i = 0; i < rest.length; i += 1) {
    const arg = rest[i];
    if (arg === "-h" || arg === "--help") {
      stdout.write(skillsHelpText());
      return 0;
    }
    if (arg === "-y" || arg === "--yes") {
      options.yes = true;
    } else if (arg === "--all") {
      options.all = true;
    } else if (arg === "--dry-run") {
      options.dryRun = true;
    } else if (arg === "--dir") {
      options.dirs.push(takeValue(rest, i, "--dir"));
      i += 1;
    } else if (arg.startsWith("--dir=")) {
      options.dirs.push(arg.slice("--dir=".length));
    } else if (arg === "--home") {
      options.homeDir = takeValue(rest, i, "--home");
      i += 1;
    } else if (arg.startsWith("--home=")) {
      options.homeDir = arg.slice("--home=".length);
    } else if (arg === "--skill-file") {
      options.skillFile = takeValue(rest, i, "--skill-file");
      i += 1;
    } else if (arg.startsWith("--skill-file=")) {
      options.skillFile = arg.slice("--skill-file=".length);
    } else {
      throw new Error(`unknown option for skills install: ${arg}`);
    }
  }

  await installSkills(options);
  return 0;
}
