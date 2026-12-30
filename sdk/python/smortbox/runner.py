"""Zero-dependency Python client for `smortbox-runner`, the multi-harness agent runtime.

    from smortbox.runner import RunnerClient

    runner = RunnerClient()
    thread = runner.create_thread(title="Fix auth", harness="claude_code", mode="worktree")
    reply = runner.send_prompt(thread["id"], "Inspect auth middleware")

Uses only Python's standard library (`urllib.request`). Settings default to
`SMORTBOX_RUNNER_URL` (`http://127.0.0.1:8095`) and optional `SMORTBOX_RUNNER_TOKEN` /
`SMORTBOX_API_KEY`.
"""

from __future__ import annotations

import json
import os
import urllib.error
import urllib.request
from collections.abc import Mapping, Sequence
from typing import Any, Literal
from urllib.parse import quote, urlencode, urlsplit

from . import SmortboxError

__all__ = ["RunnerClient", "RunnerError", "SmortboxRunner"]

AuthHeaderMode = Literal["both", "bearer", "x-api-key"]
_LOCAL_HOSTS = ("127.0.0.1", "localhost", "::1")


class RunnerError(SmortboxError):
    """Error returned by `smortbox-runner`."""


class _NoRedirects(urllib.request.HTTPRedirectHandler):
    """A redirect could send workspace patches, credentials, or prompts elsewhere."""

    def redirect_request(self, *_: Any) -> None:
        return None


def _clean_dict(body: Mapping[str, Any]) -> dict[str, Any]:
    return {k: v for k, v in body.items() if v is not None}


def _parse_error(status: int, content: bytes) -> RunnerError:
    try:
        parsed = json.loads(content)
    except ValueError:
        return RunnerError(status, "unknown", f"the server answered {status}")

    if isinstance(parsed, dict):
        nested = parsed.get("error")
        if isinstance(nested, dict):
            return RunnerError(
                status,
                str(nested.get("code") or "unknown"),
                str(nested.get("message") or f"the server answered {status}"),
            )
        if isinstance(nested, str):
            return RunnerError(status, str(parsed.get("code") or "runner_error"), nested)
        if "code" in parsed or "message" in parsed:
            return RunnerError(
                status,
                str(parsed.get("code") or "unknown"),
                str(parsed.get("message") or f"the server answered {status}"),
            )

    return RunnerError(status, "unknown", f"the server answered {status}")


class RunnerClient:
    """HTTP client for `smortbox-runner` (threads, Teleport, swarms, guard, Ed25519 signing)."""

    def __init__(
        self,
        url: str | None = None,
        api_key: str | None = None,
        *,
        auth_header: AuthHeaderMode = "both",
        timeout: float = 660,
    ) -> None:
        self._url = (url or os.environ.get("SMORTBOX_RUNNER_URL") or "http://127.0.0.1:8095").rstrip("/")
        parts = urlsplit(self._url)
        local = parts.scheme == "http" and parts.hostname in _LOCAL_HOSTS
        if parts.scheme != "https" and not local:
            raise ValueError("the URL must start with https://, or credentials could be read on the way")
        if auth_header not in ("both", "bearer", "x-api-key"):
            raise ValueError("auth_header must be 'both', 'bearer', or 'x-api-key'")

        self._key: str | None = (
            api_key
            if api_key is not None
            else (os.environ.get("SMORTBOX_RUNNER_TOKEN") or os.environ.get("SMORTBOX_API_KEY"))
        )
        self._auth_header: AuthHeaderMode = auth_header
        self._timeout = timeout

        handlers: list[Any] = [_NoRedirects()]
        if local:
            handlers.append(urllib.request.ProxyHandler({}))
        self._opener = urllib.request.build_opener(*handlers)

    def __repr__(self) -> str:
        return f"RunnerClient(url={self._url!r}, authenticated={bool(self._key)})"

    def request(
        self,
        method: str,
        path: str,
        body: bytes | None = None,
        *,
        headers: Mapping[str, str] | None = None,
        accept: str = "application/json",
        auth: bool = True,
    ) -> bytes:
        """Sends one HTTP request to `smortbox-runner`. `path` must start with `/`."""
        req = urllib.request.Request(f"{self._url}{path}", data=body, method=method)
        req.add_header("Accept", accept)
        if body is not None:
            req.add_header("Content-Type", "application/json")
        if auth and self._key:
            if self._auth_header in ("both", "x-api-key"):
                req.add_header("X-API-Key", self._key)
            if self._auth_header in ("both", "bearer"):
                req.add_header("Authorization", f"Bearer {self._key}")
        if headers:
            for name, value in headers.items():
                req.add_header(name, value)
        try:
            with self._opener.open(req, timeout=self._timeout) as response:
                return response.read()
        except urllib.error.HTTPError as error:
            with error:
                content = error.read()
            raise _parse_error(error.code, content) from None

    def _json(
        self,
        method: str,
        path: str,
        body: Mapping[str, Any] | None = None,
        *,
        strip_none: bool = True,
    ) -> Any:
        if body is None:
            sent = None
        else:
            payload = _clean_dict(body) if strip_none else dict(body)
            sent = json.dumps(payload).encode("utf-8")
        raw = self.request(method, path, sent)
        if not raw:
            return {}
        return json.loads(raw)

    # ---------- Health & Harnesses ----------

    def healthz(self) -> dict[str, Any]:
        """Checks runner liveness."""
        return self._json("GET", "/healthz")

    def metrics(self, token: str | None = None) -> str:
        """Fetches raw Prometheus exposition text from `GET /metrics`."""
        accept = "text/plain; version=0.0.4, text/plain, */*"
        if token:
            raw = self.request(
                "GET",
                "/metrics",
                headers={"Authorization": f"Bearer {token}", "X-Runner-Token": token},
                accept=accept,
                auth=False,
            )
        else:
            raw = self.request("GET", "/metrics", accept=accept)
        return raw.decode("utf-8", errors="replace")

    def harnesses(self) -> list[dict[str, Any]]:
        """Lists supported coding agent harnesses and local binary availability."""
        return list(self._json("GET", "/v1/harnesses"))

    # ---------- Threads & Prompt Execution ----------

    def create_thread(
        self,
        *,
        title: str | None = None,
        harness: str = "mock",
        mode: str | None = None,
        model: str | None = None,
        effort: str | None = None,
        workspace_path: str | None = None,
        git_branch: str | None = None,
        sandbox_id: str | None = None,
        environment_name: str | None = None,
        computer_access: str | None = None,
    ) -> dict[str, Any]:
        """Creates a durable thread in `local`, `worktree`, or `cloud` mode."""
        return self._json(
            "POST",
            "/v1/threads",
            {
                "title": title,
                "harness": harness,
                "mode": mode,
                "model": model,
                "effort": effort,
                "workspace_path": workspace_path,
                "git_branch": git_branch,
                "sandbox_id": sandbox_id,
                "environment_name": environment_name,
                "computer_access": computer_access,
            },
        )

    def threads(
        self,
        *,
        include_side_chats: bool = False,
        include_archived: bool = False,
    ) -> list[dict[str, Any]]:
        """Lists threads newest-first, optionally including forked side chats and archived threads."""
        params: dict[str, str] = {}
        if include_side_chats:
            params["include_side_chats"] = "true"
        if include_archived:
            params["include_archived"] = "true"
        suffix = f"?{urlencode(params)}" if params else ""
        return list(self._json("GET", f"/v1/threads{suffix}"))

    def list_threads(
        self,
        *,
        include_side_chats: bool = False,
        include_archived: bool = False,
    ) -> list[dict[str, Any]]:
        """Lists threads newest-first, optionally including forked side chats and archived threads."""
        return self.threads(
            include_side_chats=include_side_chats,
            include_archived=include_archived,
        )

    def get_thread(self, thread_id: str) -> dict[str, Any]:
        """Fetches a single thread by ID."""
        return self._json("GET", f"/v1/threads/{quote(thread_id, safe='')}")

    def update_thread(
        self,
        thread_id: str,
        *,
        title: str | None = None,
        model: str | None = None,
        effort: str | None = None,
        computer_access: str | None = None,
        archived: bool | None = None,
    ) -> dict[str, Any]:
        """Updates mutable thread metadata via `PATCH /v1/threads/{thread_id}`."""
        return self._json(
            "PATCH",
            f"/v1/threads/{quote(thread_id, safe='')}",
            {
                "title": title,
                "model": model,
                "effort": effort,
                "computer_access": computer_access,
                "archived": archived,
            },
        )

    def search_threads(
        self,
        query: str,
        *,
        include_archived: bool = False,
        limit: int = 25,
    ) -> list[dict[str, Any]] | dict[str, Any]:
        """Searches threads and event journals (`GET /v1/threads/search`)."""
        params = urlencode(
            {
                "q": query,
                "include_archived": "true" if include_archived else "false",
                "limit": limit,
            }
        )
        return self._json("GET", f"/v1/threads/search?{params}")

    def export_thread(
        self,
        thread_id: str,
        *,
        format: str = "markdown",
    ) -> str | dict[str, Any]:
        """Exports a thread transcript as Markdown (`str`) or JSON (`dict`)."""
        fmt = format.strip().lower()
        params = urlencode({"format": format})
        accept = "application/json" if fmt == "json" else "text/markdown, text/plain, */*"
        raw = self.request(
            "GET",
            f"/v1/threads/{quote(thread_id, safe='')}/export?{params}",
            accept=accept,
        )
        if fmt == "json":
            return json.loads(raw) if raw else {}
        return raw.decode("utf-8", errors="replace")

    def browse(self, thread_id: str, op: str, **payload: Any) -> dict[str, Any]:
        """Runs a Blood Browser operation scoped to a thread (`POST /v1/threads/{thread_id}/browse`)."""
        body: dict[str, Any] = {"op": op}
        for key, value in payload.items():
            if value is not None:
                body[key] = value
        return self._json("POST", f"/v1/threads/{quote(thread_id, safe='')}/browse", body)

    def checkpoints(self, thread_id: str, *, limit: int = 50) -> list[dict[str, Any]]:
        """Lists persisted checkpoints for a thread (`GET /v1/threads/{thread_id}/checkpoints`)."""
        params = urlencode({"limit": limit})
        data = self._json("GET", f"/v1/threads/{quote(thread_id, safe='')}/checkpoints?{params}")
        return list(data["checkpoints"]) if isinstance(data, dict) and "checkpoints" in data else list(data)

    def create_checkpoint(
        self,
        thread_id: str,
        *,
        label: str | None = None,
        smortbox_url: str | None = None,
        smortbox_api_key: str | None = None,
    ) -> dict[str, Any]:
        """Captures a thread workspace bundle or live Cloud VM snapshot checkpoint."""
        return self._json(
            "POST",
            f"/v1/threads/{quote(thread_id, safe='')}/checkpoints",
            {
                "label": label,
                "smortbox_url": smortbox_url,
                "smortbox_api_key": smortbox_api_key,
            },
        )

    def restore_checkpoint(
        self,
        thread_id: str,
        checkpoint_id: str,
        *,
        smortbox_url: str | None = None,
        smortbox_api_key: str | None = None,
    ) -> dict[str, Any]:
        """Restores a thread workspace or Cloud VM in place from a saved checkpoint."""
        return self._json(
            "POST",
            f"/v1/threads/{quote(thread_id, safe='')}/checkpoints/{quote(checkpoint_id, safe='')}/restore",
            {
                "smortbox_url": smortbox_url,
                "smortbox_api_key": smortbox_api_key,
            },
        )

    def fork_thread(
        self,
        thread_id: str,
        *,
        title: str | None = None,
        harness: str | None = None,
        model: str | None = None,
        effort: str | None = None,
        up_to_event_id: int | None = None,
        smortbox_url: str | None = None,
        smortbox_api_key: str | None = None,
    ) -> dict[str, Any]:
        """Forks a thread into an independent branch (git worktree or live Cloud VM fork)."""
        return self._json(
            "POST",
            f"/v1/threads/{quote(thread_id, safe='')}/fork",
            {
                "title": title,
                "harness": harness,
                "model": model,
                "effort": effort,
                "up_to_event_id": up_to_event_id,
                "smortbox_url": smortbox_url,
                "smortbox_api_key": smortbox_api_key,
            },
        )

    def files(
        self,
        thread_id: str,
        *,
        path: str = ".",
        smortbox_url: str | None = None,
        smortbox_api_key: str | None = None,
    ) -> dict[str, Any]:
        """Lists directory entries in a thread's workspace or Cloud sandbox."""
        params = _clean_dict(
            {
                "path": path,
                "smortbox_url": smortbox_url,
                "smortbox_api_key": smortbox_api_key,
            }
        )
        return self._json("GET", f"/v1/threads/{quote(thread_id, safe='')}/files?{urlencode(params)}")

    def file_content(
        self,
        thread_id: str,
        path: str,
        *,
        smortbox_url: str | None = None,
        smortbox_api_key: str | None = None,
    ) -> dict[str, Any]:
        """Reads a file's text or base64 content from a thread's workspace or Cloud sandbox."""
        params = _clean_dict(
            {
                "path": path,
                "smortbox_url": smortbox_url,
                "smortbox_api_key": smortbox_api_key,
            }
        )
        return self._json("GET", f"/v1/threads/{quote(thread_id, safe='')}/files/content?{urlencode(params)}")

    def delete_thread(self, thread_id: str) -> dict[str, Any]:
        """Deletes a thread and cleans up any isolated worktree."""
        return self._json("DELETE", f"/v1/threads/{quote(thread_id, safe='')}")

    def send_prompt(
        self,
        thread_id: str,
        prompt: str,
        *,
        command_preview: str | None = None,
        model: str | None = None,
        effort: str | None = None,
        smortbox_url: str | None = None,
        smortbox_api_key: str | None = None,
    ) -> dict[str, Any]:
        """Executes a prompt turn on a thread and returns persisted events and guard state."""
        return self._json(
            "POST",
            f"/v1/threads/{quote(thread_id, safe='')}/prompts",
            {
                "prompt": prompt,
                "command_preview": command_preview,
                "model": model,
                "effort": effort,
                "smortbox_url": smortbox_url,
                "smortbox_api_key": smortbox_api_key,
            },
        )

    def exec(
        self,
        thread_id: str,
        command: str,
        *,
        workdir: str | None = None,
        smortbox_url: str | None = None,
        smortbox_api_key: str | None = None,
    ) -> dict[str, Any]:
        """Executes a Command-Guard-checked shell command in a thread's workspace or cloud sandbox."""
        return self._json(
            "POST",
            f"/v1/threads/{quote(thread_id, safe='')}/exec",
            {
                "command": command,
                "workdir": workdir,
                "smortbox_url": smortbox_url,
                "smortbox_api_key": smortbox_api_key,
            },
        )

    def approvals(self, thread_id: str) -> list[dict[str, Any]]:
        """Lists pending and resolved Command Guard approval requests for a thread."""
        data = self._json("GET", f"/v1/threads/{quote(thread_id, safe='')}/approvals")
        return list(data["approvals"]) if isinstance(data, dict) and "approvals" in data else list(data)

    def resolve_approval(
        self,
        thread_id: str,
        approval_id: str,
        decision: str,
    ) -> dict[str, Any]:
        """Approves or denies a pending Command Guard approval (`approve` or `deny`)."""
        return self._json(
            "POST",
            f"/v1/threads/{quote(thread_id, safe='')}/approvals/{quote(approval_id, safe='')}",
            {"decision": decision},
        )

    def events(
        self,
        thread_id: str,
        *,
        after_seq: int | None = None,
        follow: bool | None = None,
    ) -> list[dict[str, Any]]:
        """Reads ordered journal events for a thread as JSON."""
        params: dict[str, Any] = {}
        if after_seq is not None:
            params["after_seq"] = after_seq
        if follow is not None:
            params["follow"] = "true" if follow else "false"
        suffix = f"?{urlencode(params)}" if params else ""
        data = self._json("GET", f"/v1/threads/{quote(thread_id, safe='')}/events{suffix}")
        return list(data["events"]) if isinstance(data, dict) and "events" in data else list(data)

    def interrupt(self, thread_id: str) -> dict[str, Any]:
        """Interrupts an active prompt run and transitions the thread to `paused`."""
        return self._json("POST", f"/v1/threads/{quote(thread_id, safe='')}/interrupt")

    def close_thread(self, thread_id: str, *, keep_worktree: bool = False) -> dict[str, Any]:
        """Closes a thread and optionally preserves its git worktree."""
        return self._json(
            "POST",
            f"/v1/threads/{quote(thread_id, safe='')}/close",
            {"keep_worktree": keep_worktree},
        )

    # ---------- Live Teleport, Side Chats & Swarms ----------

    def teleport(
        self,
        thread_id: str,
        *,
        target_mode: str | None = None,
        target_workspace_path: str | None = None,
        target_url: str | None = None,
        target_sandbox_id: str | None = None,
        target_environment_name: str | None = None,
        export_only: bool = False,
    ) -> dict[str, Any]:
        """Freezes a thread, bundles its journal + uncommitted Git patch, and teleports it."""
        return self._json(
            "POST",
            f"/v1/threads/{quote(thread_id, safe='')}/teleport",
            {
                "target_mode": target_mode,
                "target_workspace_path": target_workspace_path,
                "target_url": target_url,
                "target_sandbox_id": target_sandbox_id,
                "target_environment_name": target_environment_name,
                "export_only": export_only,
            },
        )

    def import_bundle(
        self,
        bundle: Mapping[str, Any],
        *,
        target_mode: str = "local",
        target_workspace_path: str | None = None,
        target_sandbox_id: str | None = None,
        target_environment_name: str | None = None,
    ) -> dict[str, Any]:
        """Imports a Teleport bundle into a destination execution mode."""
        return self._json(
            "POST",
            "/v1/threads/import",
            {
                "bundle": dict(bundle),
                "target_mode": target_mode,
                "target_workspace_path": target_workspace_path,
                "target_sandbox_id": target_sandbox_id,
                "target_environment_name": target_environment_name,
            },
        )

    def side_chat(
        self,
        thread_id: str,
        *,
        title: str | None = None,
        prompt: str | None = None,
        model: str | None = None,
        effort: str | None = None,
        up_to_seq: int | None = None,
    ) -> dict[str, Any]:
        """Forks an advisory side chat from a thread without mutating its main transcript."""
        return self._json(
            "POST",
            f"/v1/threads/{quote(thread_id, safe='')}/side-chat",
            {
                "title": title,
                "prompt": prompt,
                "model": model,
                "effort": effort,
                "up_to_seq": up_to_seq,
            },
        )

    def spawn_swarm(
        self,
        prompt: str,
        targets: Sequence[Mapping[str, Any]],
        *,
        name: str | None = None,
        workspace_path: str | None = None,
        environment_name: str | None = None,
        computer_access: str | None = None,
        mode: str | None = None,
        source_sandbox_id: str | None = None,
        smortbox_url: str | None = None,
        smortbox_api_key: str | None = None,
        sandbox_image: str | None = None,
        sandbox_cpus: int | None = None,
        sandbox_memory_mb: int | None = None,
    ) -> dict[str, Any]:
        """Fans out a prompt in parallel across multiple coding agent harnesses/modes."""
        return self._json(
            "POST",
            "/v1/swarms",
            {
                "name": name,
                "prompt": prompt,
                "workspace_path": workspace_path,
                "environment_name": environment_name,
                "computer_access": computer_access,
                "mode": mode,
                "source_sandbox_id": source_sandbox_id,
                "smortbox_url": smortbox_url,
                "smortbox_api_key": smortbox_api_key,
                "sandbox_image": sandbox_image,
                "sandbox_cpus": sandbox_cpus,
                "sandbox_memory_mb": sandbox_memory_mb,
                "targets": [dict(t) for t in targets],
            },
        )

    # ---------- Git Workspace Inspection, Signed Commits & Sleep Prep ----------

    def diff(self, thread_id: str) -> dict[str, Any]:
        """Retrieves Git diff summary (`branch`, `head`, `clean`, `files`, `unified_diff`) for a thread."""
        return self._json("GET", f"/v1/threads/{quote(thread_id, safe='')}/diff")

    def commit(
        self,
        thread_id: str,
        message: str,
        *,
        paths: Sequence[str] | None = None,
        author_name: str | None = None,
        author_email: str | None = None,
        allow_empty: bool = False,
    ) -> dict[str, Any]:
        """Creates a server-side Ed25519-signed Git commit in a thread workspace."""
        return self._json(
            "POST",
            f"/v1/threads/{quote(thread_id, safe='')}/commit",
            {
                "message": message,
                "paths": None if paths is None else list(paths),
                "author_name": author_name,
                "author_email": author_email,
                "allow_empty": allow_empty,
            },
        )

    def prepare_sleep(
        self,
        thread_id: str,
        *,
        auth_dir: str | None = None,
        smortbox_url: str | None = None,
        smortbox_api_key: str | None = None,
    ) -> dict[str, Any]:
        """Pauses a thread and securely wipes transient BYOS credential files prior to snapshot/sleep."""
        return self._json(
            "POST",
            f"/v1/threads/{quote(thread_id, safe='')}/prepare-sleep",
            {
                "auth_dir": auth_dir,
                "smortbox_url": smortbox_url,
                "smortbox_api_key": smortbox_api_key,
            },
        )

    # ---------- BYOS Credential Vault ----------

    def credentials(self) -> list[dict[str, Any]]:
        """Lists stored BYOS provider credential metadata (never raw secrets)."""
        data = self._json("GET", "/v1/credentials")
        return list(data["credentials"]) if isinstance(data, dict) and "credentials" in data else list(data)

    def set_credential(
        self,
        provider: str,
        credentials: Mapping[str, Any] | str,
        *,
        label: str | None = None,
    ) -> dict[str, Any]:
        """Stores AES-256-GCM encrypted BYOS credentials for a coding harness provider."""
        payload = dict(credentials) if isinstance(credentials, Mapping) else credentials
        return self._json(
            "POST",
            "/v1/credentials",
            {
                "provider": provider,
                "credentials": payload,
                "label": label,
            },
        )

    def delete_credential(self, provider: str) -> dict[str, Any]:
        """Deletes stored BYOS credentials for a provider."""
        return self._json("DELETE", f"/v1/credentials/{quote(provider, safe='')}")

    # ---------- Named Cloud Environments ----------

    def environments(self) -> list[dict[str, Any]]:
        """Lists Named Cloud Environments with redacted env var values."""
        return list(self._json("GET", "/v1/environments"))

    def upsert_environment(
        self,
        name: str,
        *,
        description: str = "",
        default_computer_access: str | None = None,
        default_mode: str | None = None,
        env_vars: Mapping[str, str] | None = None,
    ) -> dict[str, Any]:
        """Creates or updates a Named Cloud Environment with AES-256-GCM encrypted env vars."""
        return self._json(
            "POST",
            "/v1/environments",
            {
                "name": name,
                "description": description,
                "default_computer_access": default_computer_access,
                "default_mode": default_mode,
                "env_vars": None if env_vars is None else dict(env_vars),
            },
        )

    # ---------- Scheduled Automations ----------

    def automations(self) -> list[dict[str, Any]]:
        """Lists all scheduled automation rules."""
        return list(self._json("GET", "/v1/automations"))

    def create_automation(
        self,
        name: str,
        prompt: str,
        *,
        harness: str = "mock",
        mode: str | None = None,
        model: str | None = None,
        effort: str | None = None,
        workspace_path: str | None = None,
        environment_name: str | None = None,
        computer_access: str | None = None,
        interval_seconds: int | None = None,
        enabled: bool | None = None,
    ) -> dict[str, Any]:
        """Registers a scheduled automation loop."""
        return self._json(
            "POST",
            "/v1/automations",
            {
                "name": name,
                "prompt": prompt,
                "harness": harness,
                "mode": mode,
                "model": model,
                "effort": effort,
                "workspace_path": workspace_path,
                "environment_name": environment_name,
                "computer_access": computer_access,
                "interval_seconds": interval_seconds,
                "enabled": enabled,
            },
        )

    def delete_automation(self, automation_id: str) -> dict[str, Any]:
        """Deletes a scheduled automation by ID."""
        return self._json("DELETE", f"/v1/automations/{quote(automation_id, safe='')}")

    def run_automation(self, automation_id: str) -> dict[str, Any]:
        """Triggers one immediate execution of a scheduled automation."""
        return self._json("POST", f"/v1/automations/{quote(automation_id, safe='')}/run")

    def automation_runs(self, automation_id: str, *, limit: int = 50) -> list[dict[str, Any]]:
        """Lists persisted execution runs for an automation (`GET /v1/automations/{id}/runs`)."""
        params = urlencode({"limit": limit})
        data = self._json(
            "GET",
            f"/v1/automations/{quote(automation_id, safe='')}/runs?{params}",
        )
        return list(data["runs"]) if isinstance(data, dict) and "runs" in data else list(data)

    # ---------- Command Guard & Server-Side Ed25519 Git Signing ----------

    def guard_check(self, command: str, *, computer_access: str = "ask") -> dict[str, Any]:
        """Evaluates a shell command against Command Guard policy."""
        return self._json(
            "POST",
            "/v1/guard/check",
            {"command": command, "computer_access": computer_access},
        )

    def git_public_key(self) -> dict[str, Any]:
        """Returns the host Ed25519 SSH signing public key and SHA256 fingerprint."""
        return self._json("GET", "/v1/git/public-key")

    def git_sign(self, payload: str, *, namespace: str | None = None) -> dict[str, Any]:
        """Signs a Git commit payload on the host as an OpenSSH SSHSIG block."""
        return self._json("POST", "/v1/git/sign", {"payload": payload, "namespace": namespace})

    def git_verify(
        self,
        payload: str,
        signature: str,
        *,
        namespace: str | None = None,
        public_key: str | None = None,
    ) -> dict[str, Any]:
        """Verifies an OpenSSH SSHSIG signature against a payload."""
        return self._json(
            "POST",
            "/v1/git/verify",
            {
                "payload": payload,
                "signature": signature,
                "namespace": namespace,
                "public_key": public_key,
            },
        )


SmortboxRunner = RunnerClient
