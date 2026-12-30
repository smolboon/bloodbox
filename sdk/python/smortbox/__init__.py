"""Python client for smortbox, self-hosted sandboxes for AI agents.

    from smortbox import Smortbox

    with Smortbox().create(name="demo") as sandbox:
        print(sandbox.run("python3 -c 'print(6 * 7)'").stdout)

It only needs Python's standard library. Settings come from SMORTBOX_URL and SMORTBOX_API_KEY.
"""

from __future__ import annotations

import base64
import json
import os
import urllib.error
import urllib.request
from collections.abc import Iterator, Mapping, Sequence
from dataclasses import dataclass, fields
from typing import Any
from urllib.parse import quote, urlencode, urlsplit

__all__ = [
    "Smortbox", "SmortboxError", "FileEntry", "Output", "Program", "Result", "Sandbox", "Secret", "Snapshot",
]


class SmortboxError(Exception):
    """The server refused a request. `code` stays the same between versions, and the message can change."""

    def __init__(self, status: int, code: str, message: str) -> None:
        super().__init__(message)
        self.status = status
        self.code = code


@dataclass(frozen=True)
class Result:
    """What a command did. `exit_code` is None if it was killed."""

    stdout: str
    stderr: str
    exit_code: int | None
    timed_out: bool
    truncated: bool


@dataclass(frozen=True)
class FileEntry:
    name: str
    is_dir: bool
    bytes: int


@dataclass(frozen=True)
class Program:
    """A program that runs in the background."""

    id: int
    command: str
    running: bool
    exit_code: int | None


@dataclass(frozen=True)
class Output(Program):
    """Part of a program's output. Ask for `next_offset` next."""

    output: str
    offset: int
    next_offset: int


@dataclass(frozen=True)
class Snapshot:
    id: str
    name: str
    created_at: str
    image: str
    cpus: int
    memory_mb: int
    internet: bool
    allow_hosts: list[str]


@dataclass(frozen=True)
class Secret:
    """A header that is added to requests for a host, outside the sandbox."""

    host: str
    header: str
    value: str

    def __repr__(self) -> str:
        return f"Secret(host={self.host!r}, header={self.header!r})"


def _build(kind: Any, data: Mapping[str, Any]) -> Any:
    """Ignores fields that a newer server may send."""
    return kind(**{field.name: data[field.name] for field in fields(kind)})


def _encode_archive_upload(tar_bytes_or_files: Any) -> tuple[bytes, str]:
    """Encodes a tar archive (`bytes`/`bytearray`) or JSON file batch for `/archive` upload."""
    if isinstance(tar_bytes_or_files, (bytes, bytearray, memoryview)):
        return bytes(tar_bytes_or_files), "application/x-tar"
    if isinstance(tar_bytes_or_files, Mapping):
        if (
            "files" in tar_bytes_or_files
            and len(tar_bytes_or_files) == 1
            and isinstance(tar_bytes_or_files["files"], Sequence)
            and not isinstance(tar_bytes_or_files["files"], (str, bytes, bytearray))
        ):
            entries: Sequence[Any] = tar_bytes_or_files["files"]
        else:
            files_list = []
            for file_path, content in tar_bytes_or_files.items():
                raw = content.encode("utf-8") if isinstance(content, str) else bytes(content)
                files_list.append({
                    "path": str(file_path),
                    "content_base64": base64.b64encode(raw).decode("ascii"),
                })
            return json.dumps({"files": files_list}).encode("utf-8"), "application/json"
    elif isinstance(tar_bytes_or_files, Sequence) and not isinstance(tar_bytes_or_files, str):
        entries = tar_bytes_or_files
    else:
        raise TypeError("tar_bytes_or_files must be bytes, bytearray, a list of file dicts, or a dict")

    normalized: list[dict[str, str]] = []
    for entry in entries:
        if not isinstance(entry, Mapping):
            raise TypeError("each file entry must be a mapping with 'path' and 'content_base64' or 'content'")
        item_path = str(entry["path"])
        if "content_base64" in entry and entry["content_base64"] is not None:
            b64 = str(entry["content_base64"])
        elif "content" in entry and entry["content"] is not None:
            raw_val = entry["content"]
            raw_bytes = raw_val.encode("utf-8") if isinstance(raw_val, str) else bytes(raw_val)
            b64 = base64.b64encode(raw_bytes).decode("ascii")
        else:
            raise ValueError(f"file entry for {item_path!r} must include 'content_base64' or 'content'")
        normalized.append({"path": item_path, "content_base64": b64})
    return json.dumps({"files": normalized}).encode("utf-8"), "application/json"


class _NoRedirects(urllib.request.HTTPRedirectHandler):
    """A redirect could send the key, files or commands somewhere else."""

    def redirect_request(self, *_: Any) -> None:
        return None


class Smortbox:
    """A connection to a smortbox server."""

    def __init__(self, url: str | None = None, api_key: str | None = None, *, timeout: float = 660) -> None:
        self._url = (url or os.environ.get("SMORTBOX_URL") or "http://127.0.0.1:8080").rstrip("/")
        key = api_key or os.environ.get("SMORTBOX_API_KEY")
        if not key:
            raise ValueError("pass api_key or set SMORTBOX_API_KEY")
        parts = urlsplit(self._url)
        local = parts.scheme == "http" and parts.hostname in ("127.0.0.1", "localhost", "::1")
        if parts.scheme != "https" and not local:
            raise ValueError("the URL must start with https://, or the key could be read on the way")
        self._key = key
        self._timeout = timeout
        # A proxy from the environment would get the key of a local server.
        handlers: list[Any] = [_NoRedirects()]
        if local:
            handlers.append(urllib.request.ProxyHandler({}))
        self._opener = urllib.request.build_opener(*handlers)

    def _send(
        self,
        method: str,
        path: str,
        body: bytes | None = None,
        *,
        content_type: str = "application/octet-stream",
        accept: str | None = None,
    ) -> tuple[bytes, str]:
        request = urllib.request.Request(f"{self._url}/v1{path}", data=body, method=method)
        request.add_header("Authorization", f"Bearer {self._key}")
        if accept:
            request.add_header("Accept", accept)
        if body is not None:
            request.add_header("Content-Type", content_type)
        try:
            with self._opener.open(request, timeout=self._timeout) as response:
                return response.read(), response.headers.get("Content-Type", "")
        except urllib.error.HTTPError as error:
            with error:
                content = error.read()
            try:
                problem = json.loads(content)
                if isinstance(problem, dict) and isinstance(problem.get("error"), dict):
                    nested = problem["error"]
                    code = str(nested.get("code") or "unknown")
                    message = str(nested.get("message") or f"the server answered {error.code}")
                else:
                    code, message = problem["code"], problem["message"]
            except (ValueError, KeyError, TypeError):
                code, message = "unknown", f"the server answered {error.code}"
            raise SmortboxError(error.code, code, message) from None

    def request(self, method: str, path: str, body: bytes | None = None) -> bytes:
        """Sends one request to the API. `path` starts after `/v1`."""
        return self._send(method, path, body)[0]

    def _json(self, method: str, path: str, body: Mapping[str, Any] | None = None) -> Any:
        sent = None if body is None else json.dumps({k: v for k, v in body.items() if v is not None}).encode()
        return json.loads(self.request(method, path, sent))

    def info(self) -> dict[str, Any]:
        """The server's images, limits and use."""
        return self._json("GET", "/server")

    def create(
        self,
        *,
        name: str | None = None,
        image: str | None = None,
        cpus: int | None = None,
        memory_mb: int | None = None,
        timeout_minutes: int | None = None,
        internet: bool | None = None,
        snapshot: Snapshot | str | None = None,
        allow_hosts: Sequence[str] | None = None,
        secrets: Sequence[Secret] = (),
        pause_on_timeout: bool | None = None,
    ) -> Sandbox:
        """Starts a sandbox. Everything that is left out gets the server's default.

        With `pause_on_timeout`, it's paused instead of deleted when its time is up.
        """
        made = self._json("POST", "/sandboxes", {
            "name": name,
            "image": image,
            "cpus": cpus,
            "memory_mb": memory_mb,
            "timeout_minutes": timeout_minutes,
            "internet": internet,
            "snapshot": snapshot.id if isinstance(snapshot, Snapshot) else snapshot,
            "allow_hosts": None if allow_hosts is None else list(allow_hosts),
            "secrets": [{"host": s.host, "header": s.header, "value": s.value} for s in secrets] or None,
            "pause_on_timeout": pause_on_timeout,
        })
        return Sandbox(self, made)

    def get(self, sandbox_id: str) -> Sandbox:
        return Sandbox(self, self._json("GET", f"/sandboxes/{quote(sandbox_id, safe='')}"))

    def list(self) -> list[Sandbox]:
        """All sandboxes, oldest first."""
        return [Sandbox(self, found) for found in self._json("GET", "/sandboxes")]

    def snapshots(self) -> list[Snapshot]:
        """All snapshots, oldest first."""
        return [_build(Snapshot, found) for found in self._json("GET", "/snapshots")]

    def delete_snapshot(self, snapshot: Snapshot | str) -> None:
        """Sandboxes that were made from it aren't affected."""
        snapshot_id = snapshot.id if isinstance(snapshot, Snapshot) else snapshot
        self.request("DELETE", f"/snapshots/{quote(snapshot_id, safe='')}")

    def set_secret(self, name: str, *, host: str, value: str, header: str = "Authorization") -> dict[str, Any]:
        """Stores an encrypted org secret and returns its opaque `sbsec_...` placeholder."""
        return self._json("POST", "/secrets", {"name": name, "host": host, "header": header, "value": value})

    def secrets(self) -> list[dict[str, Any]]:
        """Lists org secrets without ever returning raw values."""
        return self._json("GET", "/secrets")

    def delete_secret(self, name: str) -> None:
        self.request("DELETE", f"/secrets/{quote(name, safe='')}")

    def create_webhook(self, url: str, events: Sequence[str]) -> dict[str, Any]:
        """Registers a signed webhook subscription."""
        return self._json("POST", "/webhooks", {"url": url, "events": list(events)})

    def webhooks(self) -> list[dict[str, Any]]:
        return self._json("GET", "/webhooks")

    def delete_webhook(self, webhook_id: str) -> None:
        self.request("DELETE", f"/webhooks/{quote(webhook_id, safe='')}")


class Sandbox:
    """A sandbox. Used with `with`, it's deleted at the end."""

    def __init__(self, server: Smortbox, data: Mapping[str, Any]) -> None:
        self._server = server
        self._update(data)

    def _update(self, data: Mapping[str, Any]) -> Sandbox:
        self.id: str = data["id"]
        self.name: str = data["name"]
        self.state: str = data["state"]
        self.reason: str = data["reason"]
        self.expires_at: str = data["expires_at"]
        self.data = dict(data)
        self._path = f"/sandboxes/{quote(self.id, safe='')}"
        return self

    def __repr__(self) -> str:
        return f"Sandbox(id={self.id!r}, name={self.name!r}, state={self.state!r})"

    def __enter__(self) -> Sandbox:
        return self

    def __exit__(self, *_: object) -> None:
        self.delete()

    def _json(self, method: str, action: str, body: Mapping[str, Any] | None = None) -> Any:
        return self._server._json(method, self._path + action, body)

    def refresh(self) -> Sandbox:
        """Reads its state again."""
        return self._update(self._json("GET", ""))

    def run(
        self,
        command: str = "",
        *,
        argv: Sequence[str] | None = None,
        env: Mapping[str, str] | None = None,
        cwd: str | None = None,
        timeout_seconds: int | None = None,
        auto_wake: bool = False,
    ) -> Result:
        """Runs a shell command (or direct `argv` without a shell) and waits until it ends."""
        body: dict[str, Any] = {
            "env": dict(env or {}),
            "cwd": cwd,
            "timeout_seconds": timeout_seconds,
            "auto_wake": auto_wake,
        }
        if argv is not None:
            body["argv"] = list(argv)
        else:
            body["command"] = command
        return _build(Result, self._json("POST", "/exec", body))

    def read(self, path: str) -> bytes:
        return self._server.request("GET", f"{self._path}/files?path={quote(path, safe='')}")

    def read_large(self, path: str) -> bytes:
        """Streams files up to 64 MiB via `/files/content`."""
        return self._server.request("GET", f"{self._path}/files/content?path={quote(path, safe='')}")

    def read_text(self, path: str) -> str:
        return self.read(path).decode()

    def write(self, path: str, content: bytes | str) -> None:
        """Creates missing folders, and replaces an existing file."""
        body = content.encode() if isinstance(content, str) else content
        self._server.request("PUT", f"{self._path}/files?path={quote(path, safe='')}", body)

    def write_large(self, path: str, content: bytes | str) -> None:
        """Streams files up to 64 MiB via `/files/content`."""
        body = content.encode() if isinstance(content, str) else content
        self._server.request("PUT", f"{self._path}/files/content?path={quote(path, safe='')}", body)

    def list_files(self, path: str) -> list[FileEntry]:
        found = self._json("GET", f"/files/list?path={quote(path, safe='')}")
        return [_build(FileEntry, entry) for entry in found]

    def stats(self) -> dict[str, Any]:
        """Returns live resource allocation, lifecycle timing, process count, and guest telemetry."""
        return self._json("GET", "/stats")

    def archive_upload(
        self,
        tar_bytes_or_files: bytes | bytearray | Mapping[str, Any] | Sequence[Mapping[str, Any]],
        *,
        path: str = "/workspace",
    ) -> dict[str, Any]:
        """Uploads a POSIX tar archive (`bytes`/`bytearray`) or JSON file batch (`list`/`dict`) to `/archive`."""
        payload, content_type = _encode_archive_upload(tar_bytes_or_files)
        query = urlencode({"path": path})
        raw, _ = self._server._send(
            "POST",
            f"{self._path}/archive?{query}",
            payload,
            content_type=content_type,
            accept="application/json",
        )
        return json.loads(raw) if raw else {}

    def archive_download(
        self,
        *,
        path: str = "/workspace",
        format: str = "tar",
    ) -> bytes | dict[str, Any]:
        """Downloads a directory archive as raw POSIX tar `bytes` (`format='tar'`) or parsed JSON `dict` (`format='json'`)."""
        fmt = format.strip().lower()
        if fmt not in ("tar", "json"):
            raise ValueError(f"format must be 'tar' or 'json', got {format!r}")
        query = urlencode({"path": path, "format": fmt})
        accept = "application/json" if fmt == "json" else "application/x-tar"
        raw, _ = self._server._send("GET", f"{self._path}/archive?{query}", accept=accept)
        if fmt == "json":
            return json.loads(raw) if raw else {}
        return raw

    def start(self, command: str, *, env: Mapping[str, str] | None = None, cwd: str | None = None) -> Program:
        """Starts a program that keeps running in the background."""
        return _build(Program, self._json("POST", "/processes", {"command": command, "env": dict(env or {}), "cwd": cwd}))

    def programs(self) -> list[Program]:
        return [_build(Program, found) for found in self._json("GET", "/processes")]

    def output(self, program: Program | int, *, offset: int = 0, wait_seconds: int = 0) -> Output:
        """Reads a program's output from `offset` on. If there is none yet, waits for it."""
        number = program.id if isinstance(program, Program) else program
        return _build(Output, self._json("GET", f"/processes/{number}?offset={offset}&wait_seconds={wait_seconds}"))

    def follow(self, program: Program | int) -> Iterator[str]:
        """Yields a program's output until it ends."""
        offset = 0
        while True:
            part = self.output(program, offset=offset, wait_seconds=20)
            if part.output:
                yield part.output
            elif not part.running:
                return
            offset = part.next_offset

    def stop(self, program: Program | int) -> Program:
        """Kills a program and everything it started."""
        number = program.id if isinstance(program, Program) else program
        return _build(Program, self._json("DELETE", f"/processes/{number}"))

    def ports(self) -> list[dict[str, Any]]:
        """Lists shared port links for this sandbox."""
        return self._json("GET", "/ports")

    def share(self, port: int) -> str:
        """Returns a secret link to a web server in the sandbox. Anyone with the link can open it."""
        return self._json("POST", "/ports", {"port": port})["url"]

    def unshare(self, port: int) -> None:
        self._server.request("DELETE", f"{self._path}/ports/{port}")

    def resize(self, *, cpus: int | None = None, memory_mb: int | None = None, restart: bool = False) -> Sandbox:
        """Resizes CPU and/or memory of a paused sandbox (or with `restart=True`)."""
        return self._update(self._json("POST", "/resize", {"cpus": cpus, "memory_mb": memory_mb, "restart": restart}))

    def restore(self, snapshot: Snapshot | str) -> Sandbox:
        """Restores this sandbox in place from a snapshot, keeping the same ID and ports."""
        snapshot_id = snapshot.id if isinstance(snapshot, Snapshot) else snapshot
        return self._update(self._json("POST", "/restore", {"snapshot": snapshot_id}))

    def desktop_start(self, *, width: int = 1280, height: int = 800) -> dict[str, Any]:
        return self._json("POST", "/desktop/start", {"width": width, "height": height})

    def desktop_stop(self) -> dict[str, Any]:
        return self._json("POST", "/desktop/stop")

    def desktop_action(self, action: Mapping[str, Any]) -> dict[str, Any]:
        return self._json("POST", "/desktop/action", action)

    def desktop_screenshot(self) -> bytes:
        return self._server.request("GET", f"{self._path}/desktop/screenshot")

    def browser_start(self, *, modes: Sequence[str] | None = None) -> dict[str, Any]:
        """Starts the isolated Blood Browser daemon inside this sandbox."""
        body = {"modes": list(modes)} if modes is not None else {}
        return self._json("POST", "/browser/start", body)

    def browser_stop(self) -> dict[str, Any]:
        """Stops the Blood Browser daemon inside this sandbox."""
        return self._json("POST", "/browser/stop")

    def browser_status(self) -> dict[str, Any]:
        """Returns health and active protocol modes for this sandbox's Blood Browser."""
        return self._json("GET", "/browser/status")

    def browser_op(self, op: str, **kwargs: Any) -> Any:
        """Runs a Blood Browser operation (`render`, `markdown`, `screenshot`, `extract`, `evaluate`, `pdf`, ...) inside this sandbox."""
        clean_op = op.strip().lstrip("/")
        if not clean_op:
            raise ValueError("browser op must be a non-empty operation name")
        extra = kwargs.pop("extra", None)
        json_envelope = kwargs.pop("json_envelope", None)
        payload: dict[str, Any] = dict(extra) if isinstance(extra, Mapping) else {}
        for key, value in kwargs.items():
            if value is None:
                continue
            if key == "actions":
                payload[key] = [dict(a) for a in value]
            elif key == "outputs":
                payload[key] = list(value)
            else:
                payload[key] = value
        if json_envelope is not None:
            payload["json"] = json_envelope
        want_json = bool(json_envelope or payload.get("json"))
        encoded = json.dumps(payload).encode("utf-8")
        raw, content_type = self._server._send(
            "POST",
            f"{self._path}/browser/{quote(clean_op, safe='')}",
            encoded,
            content_type="application/json",
            accept="*/*",
        )
        if clean_op in ("screenshot", "pdf") and not want_json:
            return raw
        if not raw:
            return {}
        media_type = content_type.split(";", 1)[0].strip().lower()
        if media_type == "application/json" or media_type.endswith("+json"):
            return json.loads(raw)
        if media_type.startswith("text/"):
            return raw.decode("utf-8", errors="replace")
        try:
            return json.loads(raw)
        except ValueError:
            return raw.decode("utf-8", errors="replace")

    def browser_markdown(self, url: str | None = None, **kwargs: Any) -> Any:
        """Renders a page inside this sandbox and returns clean LLM-ready Markdown."""
        return self.browser_op("markdown", url=url, **kwargs)

    def browser_screenshot(self, url: str | None = None, **kwargs: Any) -> bytes:
        """Captures a PNG/JPEG screenshot via this sandbox's Blood Browser."""
        return self.browser_op("screenshot", url=url, **kwargs)

    def browser_extract(self, spec: Any, *, url: str | None = None, **kwargs: Any) -> Any:
        """Extracts structured JSON fields using CSS selectors via this sandbox's Blood Browser."""
        return self.browser_op("extract", url=url, spec=spec, **kwargs)

    def browser_evaluate(self, script: str, *, url: str | None = None, **kwargs: Any) -> Any:
        """Evaluates JavaScript on a page inside this sandbox's Blood Browser."""
        return self.browser_op("evaluate", url=url, script=script, **kwargs)

    def browser_render(self, outputs: Sequence[str], *, url: str | None = None, **kwargs: Any) -> Any:
        """Runs a multi-output Blood Browser render (`markdown`, `html`, `text`, `screenshot`, `data`) in one page load."""
        return self.browser_op("render", url=url, outputs=list(outputs), **kwargs)

    def browser_pdf(self, url: str | None = None, **kwargs: Any) -> bytes:
        """Prints a page to PDF via this sandbox's Blood Browser."""
        return self.browser_op("pdf", url=url, **kwargs)

    def extend(self, minutes: int) -> Sandbox:
        """Keeps it for at least this long from now."""
        return self._update(self._json("POST", "/extend", {"timeout_minutes": minutes}))

    def pause(self) -> Sandbox:
        """Saves it with its memory, and frees its CPUs and memory."""
        return self._update(self._json("POST", "/pause"))

    def resume(self, minutes: int | None = None) -> Sandbox:
        """Continues it where it stopped."""
        return self._update(self._json("POST", "/resume", {"timeout_minutes": minutes}))

    def fork(self, count: int = 1, *, name: str | None = None, minutes: int | None = None) -> list[Sandbox]:
        """Copies it, with its files and running programs. Makes all copies or none."""
        made = self._json("POST", "/fork", {"count": count, "name": name, "timeout_minutes": minutes})
        return [Sandbox(self._server, copy) for copy in made]

    def snapshot(self, name: str | None = None) -> Snapshot:
        """Saves a copy. New sandboxes can start from it."""
        return _build(Snapshot, self._json("POST", "/snapshot", {"name": name}))

    def delete(self) -> None:
        """Deletes it with its files. Works even if it's already gone."""
        self._server.request("DELETE", self._path)
