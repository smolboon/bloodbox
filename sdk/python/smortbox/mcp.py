"""Lets AI agents use smortbox through the Model Context Protocol, over stdin and stdout.

    {"mcpServers": {"smortbox": {"command": "smortbox-mcp", "env": {"SMORTBOX_API_KEY": "..."}}}}
"""

from __future__ import annotations

import base64
import json
import os
import sys
from collections.abc import Callable
from dataclasses import asdict
from http.client import HTTPException
from typing import Any, TextIO
from urllib.parse import quote

from . import Smortbox, SmortboxError, Sandbox
from .cloud import CloudClient
from .runner import RunnerClient

VERSIONS = ("2025-06-18", "2025-03-26", "2024-11-05")
INSTRUCTIONS = (
    "Sandboxes are isolated Linux machines. Create one, run commands in it, and delete it when you're done. "
    "Commands run as a normal user in /work. Start servers with start_program, not with run_command. "
    "When SMORTBOX_CLOUD_URL or SMORTBOX_RUNNER_URL are configured, you can also inspect Cloud org usage, "
    "mint ephemeral SSH/CDP tokens, view audit logs, drive the 26 MB Blood Browser (render, markdown, "
    "screenshot, extract, evaluate, pdf, links), run multi-harness threads, live-teleport sessions, spawn "
    "parallel Zerg swarms, and create host-signed Git commits."
)
ID = {"sandbox_id": {"type": "string", "description": "The sandbox's ID"}}
PATH = {"path": {"type": "string", "description": "An absolute path, such as /work/main.py"}}
BROWSER_COMMON: dict[str, Any] = {
    "url": {"type": "string", "description": "Target HTTP(S) URL to open"},
    "html": {"type": "string", "description": "Raw HTML document to render instead of fetching a URL"},
    "sandbox_id": {"type": "string", "description": "Optional sandbox ID to run Blood Browser inside an isolated microVM"},
    "session": {"type": "string", "description": "Optional org-namespaced session name for cookie/cache persistence"},
    "actions": {
        "type": "array",
        "items": {"type": "object"},
        "description": "Optional pre-capture page actions (click, type, press, wait, scroll)",
    },
    "wait_until": {"type": "string", "description": "Readiness trigger: settled, load, domcontentloaded, networkidle"},
    "wait_for": {"type": "string", "description": "CSS selector to wait for before capturing output"},
    "timeout_ms": {"type": "integer", "description": "Job timeout in milliseconds"},
}


def _describe(sandbox: Sandbox) -> dict[str, Any]:
    keep = ("id", "name", "state", "reason", "image", "cpus", "memory_mb", "internet", "allow_hosts", "expires_at", "pause_on_timeout")
    return {key: sandbox.data[key] for key in keep if key in sandbox.data}


def _create(server: Smortbox, args: dict[str, Any]) -> Any:
    return _describe(server.create(**args))


def _run(server: Smortbox, args: dict[str, Any]) -> Any:
    return asdict(server.get(args.pop("sandbox_id")).run(**args))


def _write(server: Smortbox, args: dict[str, Any]) -> Any:
    server.get(args["sandbox_id"]).write(args["path"], args["content"])
    return "written"


def _read(server: Smortbox, args: dict[str, Any]) -> Any:
    return server.get(args["sandbox_id"]).read(args["path"]).decode(errors="replace")


def _output(server: Smortbox, args: dict[str, Any]) -> Any:
    sandbox, program = server.get(args.pop("sandbox_id")), args.pop("program_id")
    return asdict(sandbox.output(program, **args))


def _delete(server: Smortbox, args: dict[str, Any]) -> Any:
    # Looking it up first would fail if an earlier try already deleted it.
    server.request("DELETE", f"/sandboxes/{quote(args['sandbox_id'], safe='')}")
    return "deleted"


def _cloud_client(server: Smortbox) -> CloudClient:
    url = os.environ.get("SMORTBOX_CLOUD_URL", "").strip()
    if not url:
        raise ValueError("SMORTBOX_CLOUD_URL is not configured for Smortbox Cloud MCP tools")
    api_key = os.environ.get("SMORTBOX_API_KEY") or getattr(server, "_key", None)
    return CloudClient(url=url, api_key=api_key)


def _runner_client(server: Smortbox) -> RunnerClient:
    url = os.environ.get("SMORTBOX_RUNNER_URL", "").strip()
    if not url:
        raise ValueError("SMORTBOX_RUNNER_URL is not configured for Smortbox Runner MCP tools")
    api_key = os.environ.get("SMORTBOX_RUNNER_TOKEN") or os.environ.get("SMORTBOX_API_KEY") or getattr(server, "_key", None)
    return RunnerClient(url=url, api_key=api_key)


def _cloud_usage(server: Smortbox, _: dict[str, Any]) -> Any:
    return _cloud_client(server).usage()


def _cloud_ssh_token(server: Smortbox, args: dict[str, Any]) -> Any:
    return _cloud_client(server).ssh_token(
        args["sandbox_id"],
        ttl_seconds=args.get("ttl_seconds"),
        principal=args.get("principal"),
    )


def _cloud_audit_logs(server: Smortbox, args: dict[str, Any]) -> Any:
    cloud = _cloud_client(server)
    org = args.get("org")
    if not org:
        usage = cloud.usage()
        org = usage.get("org_id")
        if not org:
            raise ValueError("pass org or configure an API key scoped to an organization")
    return cloud.audit_logs(org, action=args.get("action"), limit=args.get("limit"))


def _runner_create_thread(server: Smortbox, args: dict[str, Any]) -> Any:
    return _runner_client(server).create_thread(**args)


def _runner_prompt(server: Smortbox, args: dict[str, Any]) -> Any:
    thread_id = args.pop("thread_id")
    prompt = args.pop("prompt")
    return _runner_client(server).send_prompt(thread_id, prompt, **args)


def _runner_teleport(server: Smortbox, args: dict[str, Any]) -> Any:
    thread_id = args.pop("thread_id")
    return _runner_client(server).teleport(thread_id, **args)


def _runner_swarm(server: Smortbox, args: dict[str, Any]) -> Any:
    prompt = args.pop("prompt")
    harnesses = args.pop("harnesses")
    if not harnesses:
        raise ValueError("harnesses must contain at least one harness name")
    mode = args.get("mode")
    targets = [{"harness": h, **({"mode": mode} if mode else {})} for h in harnesses]
    return _runner_client(server).spawn_swarm(prompt, targets, **args)


def _runner_diff_commit(server: Smortbox, args: dict[str, Any]) -> Any:
    runner = _runner_client(server)
    thread_id = args.pop("thread_id")
    commit_message = args.pop("commit_message", None)
    if commit_message:
        return runner.commit(thread_id, commit_message, **args)
    return runner.diff(thread_id)


def _run_browser_op(server: Smortbox, op: str, args: dict[str, Any]) -> Any:
    if not args.get("url") and not args.get("html"):
        raise ValueError(f"smortbox_browser_{op} requires either url or html")
    cloud_url = os.environ.get("SMORTBOX_CLOUD_URL", "").strip()
    if cloud_url:
        return _cloud_client(server).browser_op(op, **args)
    sandbox_id = args.pop("sandbox_id", None)
    if sandbox_id:
        return server.get(sandbox_id).browser_op(op, **args)
    raise ValueError(
        "SMORTBOX_CLOUD_URL is not configured for Smortbox Blood Browser MCP tools (or pass sandbox_id)"
    )


def _browser_render(server: Smortbox, args: dict[str, Any]) -> Any:
    outputs = args.get("outputs")
    if not outputs:
        raise ValueError("outputs must contain at least one output type")
    return _run_browser_op(server, "render", args)


def _browser_markdown(server: Smortbox, args: dict[str, Any]) -> Any:
    return _run_browser_op(server, "markdown", args)


def _browser_screenshot(server: Smortbox, args: dict[str, Any]) -> Any:
    fmt = str(args.get("format") or "png").lower()
    result = _run_browser_op(server, "screenshot", args)
    if isinstance(result, bytes):
        content_type = "image/jpeg" if fmt in ("jpeg", "jpg") else "image/png"
        return {
            "content_type": content_type,
            "bytes": len(result),
            "base64": base64.b64encode(result).decode("ascii"),
        }
    return result


def _browser_extract(server: Smortbox, args: dict[str, Any]) -> Any:
    return _run_browser_op(server, "extract", args)


def _browser_evaluate(server: Smortbox, args: dict[str, Any]) -> Any:
    return _run_browser_op(server, "evaluate", args)


def _browser_pdf(server: Smortbox, args: dict[str, Any]) -> Any:
    result = _run_browser_op(server, "pdf", args)
    if isinstance(result, bytes):
        return {
            "content_type": "application/pdf",
            "bytes": len(result),
            "base64": base64.b64encode(result).decode("ascii"),
        }
    return result


def _browser_links(server: Smortbox, args: dict[str, Any]) -> Any:
    return _run_browser_op(server, "links", args)


def _browser_cdp_token(server: Smortbox, args: dict[str, Any]) -> Any:
    return _cloud_client(server).sandbox_cdp_token(
        args["sandbox_id"],
        ttl_seconds=args.get("ttl_seconds"),
    )


Tool = tuple[str, dict[str, Any], list[str], Callable[[Smortbox, dict[str, Any]], Any]]

TOOLS: dict[str, Tool] = {
    "create_sandbox": ("Start a new sandbox and return its ID", {
        "name": {"type": "string", "description": "Lowercase letters, digits and hyphens"},
        "image": {"type": "string"},
        "cpus": {"type": "integer"},
        "memory_mb": {"type": "integer"},
        "timeout_minutes": {"type": "integer", "description": "Minutes until it's deleted. 30 by default"},
        "pause_on_timeout": {"type": "boolean", "description": "Pause it instead of deleting it when its time is up"},
        "internet": {"type": "boolean"},
        "allow_hosts": {"type": "array", "items": {"type": "string"}, "description": "Only allow these hosts, such as *.pypi.org"},
        "snapshot": {"type": "string", "description": "Start from this snapshot's ID"},
    }, [], _create),
    "list_sandboxes": ("List all sandboxes", {}, [], lambda server, _: [_describe(found) for found in server.list()]),
    "run_command": ("Run a shell command and wait until it ends", {
        **ID,
        "command": {"type": "string"},
        "cwd": {"type": "string"},
        "timeout_seconds": {"type": "integer", "description": "60 by default, and at most 600"},
    }, ["sandbox_id", "command"], _run),
    "write_file": ("Create or replace a text file", {**ID, **PATH, "content": {"type": "string"}}, ["sandbox_id", "path", "content"], _write),
    "read_file": ("Read a text file", {**ID, **PATH}, ["sandbox_id", "path"], _read),
    "list_files": ("List a folder", {**ID, **PATH}, ["sandbox_id", "path"],
                   lambda server, args: [asdict(entry) for entry in server.get(args["sandbox_id"]).list_files(args["path"])]),
    "start_program": ("Start a program that keeps running, such as a web server", {**ID, "command": {"type": "string"}, "cwd": {"type": "string"}},
                      ["sandbox_id", "command"], lambda server, args: asdict(server.get(args.pop("sandbox_id")).start(**args))),
    "read_program_output": ("Read what a program from start_program printed", {
        **ID,
        "program_id": {"type": "integer"},
        "offset": {"type": "integer", "description": "The next_offset of the last answer"},
        "wait_seconds": {"type": "integer", "description": "Wait this long for new output, at most 30"},
    }, ["sandbox_id", "program_id"], _output),
    "stop_program": ("Stop a program and everything it started", {**ID, "program_id": {"type": "integer"}}, ["sandbox_id", "program_id"],
                     lambda server, args: asdict(server.get(args["sandbox_id"]).stop(args["program_id"]))),
    "share_port": ("Get a link to a web server in the sandbox. Anyone with the link can open it", {**ID, "port": {"type": "integer"}},
                   ["sandbox_id", "port"], lambda server, args: server.get(args["sandbox_id"]).share(args["port"])),
    "list_ports": ("List shared ports for a sandbox", ID, ["sandbox_id"],
                   lambda server, args: server.get(args["sandbox_id"]).ports()),
    "unshare_port": ("Remove a shared port link", {**ID, "port": {"type": "integer"}}, ["sandbox_id", "port"],
                     lambda server, args: (server.get(args["sandbox_id"]).unshare(args["port"]), "unshared")[1]),
    "extend_sandbox": ("Extend a running sandbox's timeout", {**ID, "minutes": {"type": "integer"}}, ["sandbox_id", "minutes"],
                       lambda server, args: _describe(server.get(args["sandbox_id"]).extend(args["minutes"]))),
    "resize_sandbox": ("Resize CPU or memory of a paused sandbox (or set restart=true)", {
        **ID, "cpus": {"type": "integer"}, "memory_mb": {"type": "integer"}, "restart": {"type": "boolean"},
    }, ["sandbox_id"], lambda server, args: _describe(server.get(args.pop("sandbox_id")).resize(**args))),
    "create_snapshot": ("Save a snapshot of a running sandbox", {**ID, "name": {"type": "string"}}, ["sandbox_id"],
                        lambda server, args: asdict(server.get(args["sandbox_id"]).snapshot(args.get("name")))),
    "list_snapshots": ("List all saved snapshots", {}, [],
                       lambda server, _: [asdict(s) for s in server.snapshots()]),
    "restore_sandbox": ("Restore a sandbox in place from a snapshot", {**ID, "snapshot": {"type": "string"}}, ["sandbox_id", "snapshot"],
                        lambda server, args: _describe(server.get(args["sandbox_id"]).restore(args["snapshot"]))),
    "desktop_start": ("Start graphical desktop session inside an agent-browser/android sandbox", {
        **ID, "width": {"type": "integer"}, "height": {"type": "integer"},
    }, ["sandbox_id"], lambda server, args: server.get(args.pop("sandbox_id")).desktop_start(**args)),
    "fork_sandbox": ("Copy a running sandbox, with its files and running programs", {**ID, "count": {"type": "integer"}}, ["sandbox_id"],
                     lambda server, args: [_describe(copy) for copy in server.get(args["sandbox_id"]).fork(args.get("count", 1))]),
    "pause_sandbox": ("Save a sandbox with its memory, and free its CPUs and memory", ID, ["sandbox_id"],
                      lambda server, args: _describe(server.get(args["sandbox_id"]).pause())),
    "resume_sandbox": ("Continue a paused sandbox", ID, ["sandbox_id"],
                       lambda server, args: _describe(server.get(args["sandbox_id"]).resume())),
    "delete_sandbox": ("Delete a sandbox and its files. This can't be undone", ID, ["sandbox_id"], _delete),
    "smortbox_cloud_usage": (
        "Inspect Smortbox Cloud organization plan limits, credit balance, and metered usage summary",
        {},
        [],
        _cloud_usage,
    ),
    "smortbox_cloud_ssh_token": (
        "Mint a short-lived Ed25519-signed SSH / Connect token for a cloud sandbox",
        {
            **ID,
            "ttl_seconds": {"type": "integer", "description": "Token lifetime in seconds (default 300, max 3600)"},
            "principal": {"type": "string", "description": "SSH principal username (default root)"},
        },
        ["sandbox_id"],
        _cloud_ssh_token,
    ),
    "smortbox_cloud_audit_logs": (
        "Inspect immutable tamper-evident Smortbox Cloud organization audit logs",
        {
            "org": {"type": "string", "description": "Organization ID or slug (defaults to authenticated org)"},
            "action": {"type": "string", "description": "Optional action filter such as sandbox.created or key.created"},
            "limit": {"type": "integer", "description": "Maximum number of audit log entries to return"},
        },
        [],
        _cloud_audit_logs,
    ),
    "smortbox_runner_create_thread": (
        "Create a durable multi-harness coding agent thread in local, worktree, or cloud mode",
        {
            "title": {"type": "string", "description": "Thread title"},
            "harness": {"type": "string", "description": "Harness: claude_code, codex, opencode, pi, gemini, cursor, hermes, or mock"},
            "mode": {"type": "string", "description": "Execution mode: local, worktree, or cloud"},
            "model": {"type": "string", "description": "Optional model override"},
            "effort": {"type": "string", "description": "Reasoning effort: low, medium, high, or max"},
            "workspace_path": {"type": "string", "description": "Workspace repository path"},
            "git_branch": {"type": "string", "description": "Optional Git branch name for worktree mode"},
            "sandbox_id": {"type": "string", "description": "Existing sandbox ID for cloud mode"},
            "environment_name": {"type": "string", "description": "Named cloud environment to attach"},
            "computer_access": {"type": "string", "description": "Command Guard level: off, read, ask, or full"},
        },
        [],
        _runner_create_thread,
    ),
    "smortbox_runner_prompt": (
        "Execute a prompt turn on a runner thread with Command Guard enforcement",
        {
            "thread_id": {"type": "string", "description": "The runner thread ID"},
            "prompt": {"type": "string", "description": "Prompt text to execute"},
            "command_preview": {"type": "string", "description": "Optional shell command preview checked by Command Guard"},
            "model": {"type": "string", "description": "Optional model override for this turn"},
            "effort": {"type": "string", "description": "Optional reasoning effort: low, medium, high, or max"},
        },
        ["thread_id", "prompt"],
        _runner_prompt,
    ),
    "smortbox_runner_teleport": (
        "Live Local <-> Cloud Teleport of a runner thread along with its journal and uncommitted Git patch",
        {
            "thread_id": {"type": "string", "description": "The source runner thread ID"},
            "target_mode": {"type": "string", "description": "Target mode: cloud, local, or worktree"},
            "target_workspace_path": {"type": "string", "description": "Optional destination workspace path"},
            "target_url": {"type": "string", "description": "Optional remote runner URL for cross-host teleport"},
            "target_sandbox_id": {"type": "string", "description": "Optional destination cloud sandbox ID"},
            "target_environment_name": {"type": "string", "description": "Optional destination named environment"},
            "export_only": {"type": "boolean", "description": "Export Teleport bundle without creating a target thread"},
        },
        ["thread_id"],
        _runner_teleport,
    ),
    "smortbox_runner_swarm": (
        "Spawn a parallel Zerg multi-harness swarm (optionally CoW-forked from a warm cloud sandbox)",
        {
            "prompt": {"type": "string", "description": "Shared prompt executed across all swarm workers"},
            "harnesses": {
                "type": "array",
                "items": {"type": "string"},
                "description": "List of harnesses to run in parallel (e.g. claude_code, codex)",
            },
            "name": {"type": "string", "description": "Optional swarm display name"},
            "mode": {"type": "string", "description": "Execution mode: cloud, worktree, or local"},
            "source_sandbox_id": {"type": "string", "description": "Warm sandbox ID to live CoW-fork per worker"},
            "workspace_path": {"type": "string", "description": "Optional workspace path"},
            "environment_name": {"type": "string", "description": "Optional named environment"},
            "computer_access": {"type": "string", "description": "Command Guard level: off, read, ask, or full"},
            "sandbox_image": {"type": "string", "description": "Sandbox template image for cloud workers"},
            "sandbox_cpus": {"type": "integer", "description": "vCPUs per cloud worker sandbox"},
            "sandbox_memory_mb": {"type": "integer", "description": "Memory in MB per cloud worker sandbox"},
        },
        ["prompt", "harnesses"],
        _runner_swarm,
    ),
    "smortbox_runner_diff_commit": (
        "Inspect a thread's Git diff, or create a host-only Ed25519-signed commit when commit_message is provided",
        {
            "thread_id": {"type": "string", "description": "The runner thread ID"},
            "commit_message": {"type": "string", "description": "Commit message; omit to inspect Git diff without committing"},
            "paths": {
                "type": "array",
                "items": {"type": "string"},
                "description": "Optional relative file paths to stage before committing",
            },
            "author_name": {"type": "string", "description": "Optional Git author name"},
            "author_email": {"type": "string", "description": "Optional Git author email"},
            "allow_empty": {"type": "boolean", "description": "Allow creating an empty signed commit"},
        },
        ["thread_id"],
        _runner_diff_commit,
    ),
    "smortbox_browser_render": (
        "Render a web page via Blood Browser and return multiple outputs (markdown, html, text, screenshot, data) in one load",
        {
            **BROWSER_COMMON,
            "outputs": {
                "type": "array",
                "items": {"type": "string"},
                "description": "1 to 5 outputs: markdown, html, text, screenshot, data",
            },
            "width": {"type": "integer", "description": "Viewport width in pixels"},
            "height": {"type": "integer", "description": "Viewport height in pixels"},
            "full_page": {"type": "boolean", "description": "Capture the full scrollable page height"},
            "selector": {"type": "string", "description": "Optional CSS selector to scope captured content"},
            "script": {"type": "string", "description": "JavaScript expression to run when outputs includes data"},
            "dark": {"type": "boolean", "description": "Emulate prefers-color-scheme: dark"},
            "main_only": {"type": "boolean", "description": "Extract only the primary content block"},
        },
        ["outputs"],
        _browser_render,
    ),
    "smortbox_browser_markdown": (
        "Render a web page with JavaScript via Blood Browser and return clean LLM-ready Markdown",
        {
            **BROWSER_COMMON,
            "selector": {"type": "string", "description": "Optional CSS selector to scope Markdown conversion"},
            "main_only": {"type": "boolean", "description": "Extract only the primary content block"},
        },
        [],
        _browser_markdown,
    ),
    "smortbox_browser_screenshot": (
        "Capture a PNG or JPEG screenshot of a rendered web page via Blood Browser",
        {
            **BROWSER_COMMON,
            "width": {"type": "integer", "description": "Viewport width in pixels"},
            "height": {"type": "integer", "description": "Viewport height in pixels"},
            "full_page": {"type": "boolean", "description": "Capture full scrollable page height"},
            "selector": {"type": "string", "description": "Optional CSS selector to crop the screenshot"},
            "format": {"type": "string", "description": "Image format: png, jpeg, or jpg"},
            "dark": {"type": "boolean", "description": "Emulate prefers-color-scheme: dark"},
        },
        [],
        _browser_screenshot,
    ),
    "smortbox_browser_extract": (
        "Extract structured JSON data from a rendered web page using CSS selectors via Blood Browser",
        {
            **BROWSER_COMMON,
            "spec": {"type": "object", "description": "CSS selector extraction specification object"},
        },
        ["spec"],
        _browser_extract,
    ),
    "smortbox_browser_evaluate": (
        "Evaluate JavaScript and optional page actions on a rendered web page via Blood Browser",
        {
            **BROWSER_COMMON,
            "script": {"type": "string", "description": "JavaScript expression or script to evaluate on the page"},
        },
        ["script"],
        _browser_evaluate,
    ),
    "smortbox_browser_pdf": (
        "Render and print a web page to PDF via Blood Browser",
        {
            **BROWSER_COMMON,
            "paper": {"type": "string", "description": "Paper size (e.g. A4, Letter)"},
            "landscape": {"type": "boolean", "description": "Use landscape page orientation"},
        },
        [],
        _browser_pdf,
    ),
    "smortbox_browser_links": (
        "Extract resolved hyperlinks (url, text, rel, internal) from a rendered web page via Blood Browser",
        {
            **BROWSER_COMMON,
            "selector": {"type": "string", "description": "Optional CSS selector to scope link extraction"},
        },
        [],
        _browser_links,
    ),
    "smortbox_browser_cdp_token": (
        "Mint an ephemeral Ed25519-signed sbcdp_v1 Chrome DevTools Protocol (CDP) compatibility token for a sandbox",
        {
            **ID,
            "ttl_seconds": {"type": "integer", "description": "Token lifetime in seconds (default 300, max 3600)"},
        },
        ["sandbox_id"],
        _browser_cdp_token,
    ),
}


TYPES: dict[str, type | tuple[type, ...]] = {
    "string": str,
    "integer": int,
    "number": (int, float),
    "boolean": bool,
    "array": list,
    "object": dict,
}


def _fits(value: Any, schema: dict[str, Any]) -> bool:
    schema_type = schema["type"]
    # In Python, True is also an int.
    if not isinstance(value, TYPES[schema_type]) or (schema_type in ("integer", "number") and isinstance(value, bool)):
        return False
    return schema_type != "array" or all(_fits(item, schema["items"]) for item in value)


def _call(server: Smortbox, name: str, args: dict[str, Any]) -> dict[str, Any]:
    _, properties, required, run = TOOLS[name]
    try:
        unknown, missing = sorted(args.keys() - properties.keys()), [key for key in required if key not in args]
        if unknown or missing:
            raise ValueError(f"missing: {missing}, unknown: {unknown}")
        for key, value in args.items():
            if not _fits(value, properties[key]):
                raise ValueError(f"{key} has to be of type {properties[key]['type']}")
        found = run(server, dict(args))
        if isinstance(found, bytes):
            text = json.dumps({"bytes": len(found), "base64": base64.b64encode(found).decode("ascii")})
        else:
            text = found if isinstance(found, str) else json.dumps(found, ensure_ascii=False)
        return {"content": [{"type": "text", "text": text}], "isError": False}
    except (SmortboxError, HTTPException, OSError, ValueError, TypeError, AttributeError) as error:
        # The agent can read this and try something else.
        return {"content": [{"type": "text", "text": str(error)}], "isError": True}


def answer(server: Smortbox, message: Any) -> dict[str, Any] | None:
    """Answers one message. Returns None for notifications."""
    if not isinstance(message, dict) or "method" not in message:
        # Answers to requests that this server never sends.
        if isinstance(message, dict) and ("result" in message or "error" in message):
            return None
        return {"jsonrpc": "2.0", "id": None, "error": {"code": -32600, "message": "not a request"}}
    if "id" not in message:
        return None
    method, params = message["method"], message.get("params", {})
    if not isinstance(params, dict):
        return {"jsonrpc": "2.0", "id": message["id"], "error": {"code": -32602, "message": "params has to be an object"}}
    result: dict[str, Any]
    if method == "initialize":
        asked = params.get("protocolVersion")
        result = {
            "protocolVersion": asked if asked in VERSIONS else VERSIONS[0],
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "smortbox", "version": "0.1.0"},
            "instructions": INSTRUCTIONS,
        }
    elif method == "ping":
        result = {}
    elif method == "tools/list":
        result = {"tools": [
            {"name": name, "description": text, "inputSchema": {"type": "object", "properties": properties, "required": required}}
            for name, (text, properties, required, _) in TOOLS.items()
        ]}
    elif method == "tools/call" and isinstance(params.get("name"), str) and params["name"] in TOOLS:
        args = params.get("arguments") or {}
        if not isinstance(args, dict):
            return {"jsonrpc": "2.0", "id": message["id"], "error": {"code": -32602, "message": "arguments has to be an object"}}
        result = _call(server, params["name"], args)
    else:
        code, text = (-32602, "unknown tool") if method == "tools/call" else (-32601, "unknown method")
        return {"jsonrpc": "2.0", "id": message["id"], "error": {"code": code, "message": text}}
    return {"jsonrpc": "2.0", "id": message["id"], "result": result}


def serve(server: Smortbox, source: TextIO, sink: TextIO) -> None:
    for line in source:
        if not line.strip():
            continue
        try:
            message = json.loads(line)
            reply: Any
            if isinstance(message, list) and message:
                # Version 2025-03-26 allows several messages at once.
                reply = [one for one in (answer(server, each) for each in message) if one is not None] or None
            else:
                reply = answer(server, message)
        except ValueError:
            reply = {"jsonrpc": "2.0", "id": None, "error": {"code": -32700, "message": "not JSON"}}
        if reply is not None:
            sink.write(json.dumps(reply) + "\n")
            sink.flush()


def main() -> None:
    try:
        server = Smortbox()
    except ValueError as error:
        sys.exit(f"smortbox-mcp: {error}")
    try:
        serve(server, sys.stdin, sys.stdout)
    except (BrokenPipeError, KeyboardInterrupt):
        pass


if __name__ == "__main__":
    main()
