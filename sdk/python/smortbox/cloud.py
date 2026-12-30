"""Zero-dependency Python client for `smortbox-cloud`, the multi-tenant control plane.

    from smortbox.cloud import CloudClient

    cloud = CloudClient(api_key="sbk_...")
    print(cloud.usage())

Uses only Python's standard library (`urllib.request`). Settings default to
`SMORTBOX_CLOUD_URL` (`http://127.0.0.1:8090`), `SMORTBOX_API_KEY`, and
optional `SMORTBOX_CLOUD_NODE_TOKEN`.
"""

from __future__ import annotations

import base64
import json
import os
import urllib.error
import urllib.request
from collections.abc import Mapping, Sequence
from typing import Any, Literal
from urllib.parse import quote, urlencode, urlsplit

from . import SmortboxError, _encode_archive_upload

__all__ = ["CloudClient", "CloudError", "SmortboxCloud"]

AuthHeaderMode = Literal["both", "bearer", "x-api-key"]
_LOCAL_HOSTS = ("127.0.0.1", "localhost", "::1")
_BINARY_BROWSER_OPS = frozenset({"screenshot", "pdf"})


def _build_browser_payload(
    *,
    url: str | None = None,
    html: str | None = None,
    sandbox_id: str | None = None,
    session: str | None = None,
    width: int | None = None,
    height: int | None = None,
    full_page: bool | None = None,
    selector: str | None = None,
    script: str | None = None,
    spec: Any = None,
    actions: Sequence[Mapping[str, Any]] | None = None,
    outputs: Sequence[str] | None = None,
    wait_until: str | None = None,
    wait_for: str | None = None,
    timeout_ms: int | None = None,
    format: str | None = None,
    dark: bool | None = None,
    paper: str | None = None,
    landscape: bool | None = None,
    main_only: bool | None = None,
    json_envelope: bool | None = None,
    extra: Mapping[str, Any] | None = None,
) -> dict[str, Any]:
    payload: dict[str, Any] = dict(extra) if extra else {}
    fields: dict[str, Any] = {
        "url": url,
        "html": html,
        "sandbox_id": sandbox_id,
        "session": session,
        "width": width,
        "height": height,
        "full_page": full_page,
        "selector": selector,
        "script": script,
        "spec": spec,
        "actions": None if actions is None else [dict(a) for a in actions],
        "outputs": None if outputs is None else list(outputs),
        "wait_until": wait_until,
        "wait_for": wait_for,
        "timeout_ms": timeout_ms,
        "format": format,
        "dark": dark,
        "paper": paper,
        "landscape": landscape,
        "main_only": main_only,
        "json": json_envelope,
    }
    for key, value in fields.items():
        if value is not None:
            payload[key] = value
    return payload


def _decode_browser_response(
    op: str,
    raw: bytes,
    content_type: str,
    want_json: bool,
) -> Any:
    if op in _BINARY_BROWSER_OPS and not want_json:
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


class CloudError(SmortboxError):
    """Structured error returned by `smortbox-cloud`."""

    def __init__(
        self,
        status: int,
        code: str,
        message: str,
        *,
        retryable: bool = False,
        docs_url: str | None = None,
        details: Any = None,
    ) -> None:
        super().__init__(status, code, message)
        self.retryable = retryable
        self.docs_url = docs_url
        self.details = details


class _NoRedirects(urllib.request.HTTPRedirectHandler):
    """A redirect could send API keys, secrets, or tokens somewhere else."""

    def redirect_request(self, *_: Any) -> None:
        return None


def _clean_dict(body: Mapping[str, Any]) -> dict[str, Any]:
    return {k: v for k, v in body.items() if v is not None}


def _parse_error(status: int, content: bytes) -> CloudError:
    try:
        parsed = json.loads(content)
    except ValueError:
        return CloudError(status, "unknown", f"the server answered {status}")

    if isinstance(parsed, dict):
        nested = parsed.get("error")
        if isinstance(nested, dict):
            code = str(nested.get("code") or "unknown")
            message = str(nested.get("message") or f"the server answered {status}")
            retryable = bool(nested.get("retryable", False))
            docs_url = nested.get("docs_url")
            return CloudError(
                status,
                code,
                message,
                retryable=retryable,
                docs_url=docs_url if isinstance(docs_url, str) else None,
                details=nested.get("details"),
            )
        if isinstance(nested, str):
            return CloudError(status, str(parsed.get("code") or "error"), nested)
        if "code" in parsed or "message" in parsed:
            return CloudError(
                status,
                str(parsed.get("code") or "unknown"),
                str(parsed.get("message") or f"the server answered {status}"),
            )

    return CloudError(status, "unknown", f"the server answered {status}")


class CloudClient:
    """HTTP client for `smortbox-cloud` (orgs, keys, agent claim, vault, fleet, billing, MCP)."""

    def __init__(
        self,
        url: str | None = None,
        api_key: str | None = None,
        *,
        node_token: str | None = None,
        auth_header: AuthHeaderMode = "both",
        timeout: float = 60,
    ) -> None:
        self._url = (url or os.environ.get("SMORTBOX_CLOUD_URL") or "http://127.0.0.1:8090").rstrip("/")
        parts = urlsplit(self._url)
        local = parts.scheme == "http" and parts.hostname in _LOCAL_HOSTS
        if parts.scheme != "https" and not local:
            raise ValueError("the URL must start with https://, or credentials could be read on the way")
        if auth_header not in ("both", "bearer", "x-api-key"):
            raise ValueError("auth_header must be 'both', 'bearer', or 'x-api-key'")

        self._key: str | None = api_key if api_key is not None else os.environ.get("SMORTBOX_API_KEY")
        self._node_token: str | None = (
            node_token if node_token is not None else os.environ.get("SMORTBOX_CLOUD_NODE_TOKEN")
        )
        self._auth_header: AuthHeaderMode = auth_header
        self._timeout = timeout

        # Never follow redirects, and never send localhost credentials through an env proxy.
        handlers: list[Any] = [_NoRedirects()]
        if local:
            handlers.append(urllib.request.ProxyHandler({}))
        self._opener = urllib.request.build_opener(*handlers)

    def __repr__(self) -> str:
        return f"CloudClient(url={self._url!r}, authenticated={bool(self._key)})"

    def set_api_key(self, api_key: str | None) -> CloudClient:
        """Updates the API key used on subsequent authenticated requests."""
        self._key = api_key
        return self

    def with_api_key(self, api_key: str | None) -> CloudClient:
        """Returns a new client sharing settings with a different API key."""
        return CloudClient(
            url=self._url,
            api_key=api_key,
            node_token=self._node_token,
            auth_header=self._auth_header,
            timeout=self._timeout,
        )

    def _send(
        self,
        method: str,
        path: str,
        body: bytes | None = None,
        *,
        headers: Mapping[str, str] | None = None,
        auth: bool = True,
        use_node_token: bool = False,
        accept: str = "application/json",
        content_type: str = "application/json",
    ) -> tuple[bytes, str]:
        req = urllib.request.Request(f"{self._url}{path}", data=body, method=method)
        req.add_header("Accept", accept)
        if body is not None:
            req.add_header("Content-Type", content_type)
        if auth:
            if use_node_token and self._node_token:
                req.add_header("X-Node-Token", self._node_token)
            if self._key:
                if self._auth_header in ("both", "x-api-key"):
                    req.add_header("X-API-Key", self._key)
                if self._auth_header in ("both", "bearer"):
                    req.add_header("Authorization", f"Bearer {self._key}")
            elif self._node_token and not use_node_token:
                req.add_header("X-Node-Token", self._node_token)
        if headers:
            for name, value in headers.items():
                req.add_header(name, value)
        try:
            with self._opener.open(req, timeout=self._timeout) as response:
                return response.read(), response.headers.get("Content-Type", "")
        except urllib.error.HTTPError as error:
            with error:
                content = error.read()
            raise _parse_error(error.code, content) from None

    def request(
        self,
        method: str,
        path: str,
        body: bytes | None = None,
        *,
        headers: Mapping[str, str] | None = None,
        auth: bool = True,
        use_node_token: bool = False,
    ) -> bytes:
        """Sends one HTTP request to `smortbox-cloud`. `path` must start with `/`."""
        return self._send(
            method,
            path,
            body,
            headers=headers,
            auth=auth,
            use_node_token=use_node_token,
        )[0]

    def _json(
        self,
        method: str,
        path: str,
        body: Mapping[str, Any] | None = None,
        *,
        headers: Mapping[str, str] | None = None,
        auth: bool = True,
        use_node_token: bool = False,
        strip_none: bool = True,
    ) -> Any:
        if body is None:
            sent = None
        else:
            payload = _clean_dict(body) if strip_none else dict(body)
            sent = json.dumps(payload).encode("utf-8")
        raw = self.request(
            method,
            path,
            sent,
            headers=headers,
            auth=auth,
            use_node_token=use_node_token,
        )
        if not raw:
            return {}
        return json.loads(raw)

    # ---------- Discovery & Health ----------

    def healthz(self) -> dict[str, Any]:
        """Checks control plane liveness."""
        return self._json("GET", "/healthz", auth=False)

    def metrics(self, node_token: str | None = None) -> str:
        """Fetches raw Prometheus exposition text from `GET /metrics`.

        Uses `X-Node-Token` when `node_token` is provided; otherwise uses the
        client's configured API key (or default node token).
        """
        accept = "text/plain; version=0.0.4, text/plain, */*"
        if node_token:
            raw, _ = self._send(
                "GET",
                "/metrics",
                headers={"X-Node-Token": node_token},
                auth=False,
                accept=accept,
            )
        else:
            raw, _ = self._send("GET", "/metrics", auth=True, accept=accept)
        return raw.decode("utf-8", errors="replace")

    def _ws_base_url(self) -> str:
        if self._url.startswith("https://"):
            return "wss://" + self._url[len("https://") :]
        if self._url.startswith("http://"):
            return "ws://" + self._url[len("http://") :]
        return self._url

    def terminal_ws_url(self, sandbox_id: str, *, include_token: bool = False) -> str:
        """Returns the WebSocket URL for live sandbox terminal tunneling."""
        base = f"{self._ws_base_url()}/v1/sandboxes/{quote(sandbox_id, safe='')}/terminal"
        if include_token and self._key:
            return f"{base}?token={quote(self._key, safe='')}"
        return base

    def cdp_ws_url(self, sandbox_id: str, *, token: str | None = None) -> str:
        """Returns the WebSocket URL for live sandbox Blood Browser CDP tunneling."""
        base = f"{self._ws_base_url()}/v1/sandboxes/{quote(sandbox_id, safe='')}/browser/cdp"
        if token:
            return f"{base}?token={quote(token, safe='')}"
        return base

    # ---------- Auth & Organizations ----------

    def signup(
        self,
        email: str,
        name: str,
        *,
        org_name: str | None = None,
        org_slug: str | None = None,
        plan: str | None = None,
    ) -> dict[str, Any]:
        """Creates a user, personal org, initial plan credits, and admin `sbk_...` key."""
        return self._json(
            "POST",
            "/v1/auth/signup",
            {
                "email": email,
                "name": name,
                "org_name": org_name,
                "org_slug": org_slug,
                "plan": plan,
            },
            auth=False,
        )

    def orgs(self) -> list[dict[str, Any]]:
        """Lists organizations accessible to the caller."""
        data = self._json("GET", "/v1/orgs")
        return list(data["orgs"]) if isinstance(data, dict) and "orgs" in data else list(data)

    def create_org(
        self,
        name: str,
        *,
        slug: str | None = None,
        plan: str | None = None,
    ) -> dict[str, Any]:
        """Creates a new organization and mints its initial admin API key."""
        return self._json("POST", "/v1/orgs", {"name": name, "slug": slug, "plan": plan})

    def members(self, org: str) -> list[dict[str, Any]]:
        """Lists organization team members and their roles."""
        data = self._json("GET", f"/v1/orgs/{quote(org, safe='')}/members")
        return list(data["members"]) if isinstance(data, dict) and "members" in data else list(data)

    def upsert_member(
        self,
        org: str,
        role: str,
        *,
        user_id: str | None = None,
        email: str | None = None,
        name: str | None = None,
    ) -> dict[str, Any]:
        """Adds or updates an organization member's role (`owner`, `admin`, or `member`)."""
        return self._json(
            "POST",
            f"/v1/orgs/{quote(org, safe='')}/members",
            {
                "role": role,
                "user_id": user_id,
                "email": email,
                "name": name,
            },
        )

    # ---------- Scoped API Keys ----------

    def create_key(
        self,
        name: str,
        scopes: Sequence[str],
        *,
        expires_in_seconds: int | None = None,
    ) -> dict[str, Any]:
        """Creates a scoped `sbk_...` API key in the authenticated organization."""
        return self._json(
            "POST",
            "/v1/keys",
            {
                "name": name,
                "scopes": list(scopes),
                "expires_in_seconds": expires_in_seconds,
            },
        )

    def keys(self) -> list[dict[str, Any]]:
        """Lists non-secret API key metadata for the authenticated organization."""
        data = self._json("GET", "/v1/keys")
        return list(data["keys"]) if isinstance(data, dict) and "keys" in data else list(data)

    def revoke_key(self, key_id: str) -> dict[str, Any]:
        """Immediately revokes an organization API key."""
        return self._json("DELETE", f"/v1/keys/{quote(key_id, safe='')}")

    def rotate_key(self, key_id: str) -> dict[str, Any]:
        """Atomically revokes an active API key and mints a fresh replacement inheriting scopes."""
        return self._json("POST", f"/v1/keys/{quote(key_id, safe='')}/rotate")

    # ---------- Reusable Sandbox Templates ----------

    def templates(self) -> list[dict[str, Any]]:
        """Lists reusable sandbox templates for the authenticated organization."""
        data = self._json("GET", "/v1/templates")
        return list(data["templates"]) if isinstance(data, dict) and "templates" in data else list(data)

    def create_template(self, **payload: Any) -> dict[str, Any]:
        """Creates a reusable per-organization sandbox template (`POST /v1/templates`)."""
        body: dict[str, Any] = {}
        for key, value in payload.items():
            if value is None:
                continue
            if isinstance(value, Mapping):
                body[key] = dict(value)
            elif isinstance(value, Sequence) and not isinstance(value, (str, bytes, bytearray)):
                body[key] = list(value)
            else:
                body[key] = value
        return self._json("POST", "/v1/templates", body, strip_none=False)

    def get_template(self, template_id: str) -> dict[str, Any]:
        """Fetches a single organization sandbox template by ID."""
        return self._json("GET", f"/v1/templates/{quote(template_id, safe='')}")

    def update_template(self, template_id: str, **patch: Any) -> dict[str, Any]:
        """Partially updates a reusable organization sandbox template (`PATCH /v1/templates/{id}`)."""
        body: dict[str, Any] = {}
        for key, value in patch.items():
            if isinstance(value, Mapping):
                body[key] = dict(value)
            elif isinstance(value, Sequence) and not isinstance(value, (str, bytes, bytearray)):
                body[key] = list(value)
            else:
                body[key] = value
        return self._json("PATCH", f"/v1/templates/{quote(template_id, safe='')}", body, strip_none=False)

    def delete_template(self, template_id: str) -> dict[str, Any]:
        """Deletes a reusable organization sandbox template by ID."""
        return self._json("DELETE", f"/v1/templates/{quote(template_id, safe='')}")

    # ---------- Agent Self-Signup Claim Flow ----------

    def agent_register(self, agent_name: str, requested_scopes: Sequence[str]) -> dict[str, Any]:
        """Starts unauthenticated agent self-signup and returns claim code + poll token."""
        return self._json(
            "POST",
            "/v1/agent-auth/register",
            {"agent_name": agent_name, "requested_scopes": list(requested_scopes)},
            auth=False,
        )

    def agent_claim(
        self,
        code: str,
        *,
        decision: str = "approve",
        scopes: Sequence[str] | None = None,
    ) -> dict[str, Any]:
        """Approves or denies an agent claim code, optionally narrowing granted scopes."""
        return self._json(
            "POST",
            "/v1/agent-auth/claim",
            {
                "code": code,
                "decision": decision,
                "scopes": None if scopes is None else list(scopes),
            },
        )

    def agent_poll(self, poll_token: str) -> dict[str, Any]:
        """Polls agent claim status and receives the one-time `sbk_...` key once approved."""
        query = urlencode({"poll_token": poll_token})
        return self._json(
            "GET",
            f"/v1/agent-auth/poll?{query}",
            headers={"X-Poll-Token": poll_token},
            auth=False,
        )

    # ---------- Organization Secrets ----------

    def set_secret(
        self,
        org: str,
        name: str,
        value: str,
        allowed_hosts: Sequence[str],
    ) -> dict[str, Any]:
        """Stores an AES-256-GCM encrypted host-bound secret and returns its `sbsec_...` placeholder."""
        return self._json(
            "POST",
            f"/v1/orgs/{quote(org, safe='')}/secrets",
            {"name": name, "value": value, "allowed_hosts": list(allowed_hosts)},
        )

    def secrets(self, org: str) -> list[dict[str, Any]]:
        """Lists organization secret metadata (never raw values)."""
        data = self._json("GET", f"/v1/orgs/{quote(org, safe='')}/secrets")
        return list(data["secrets"]) if isinstance(data, dict) and "secrets" in data else list(data)

    def delete_secret(self, org: str, id_or_name: str) -> dict[str, Any]:
        """Deletes an organization secret by ID or name."""
        return self._json(
            "DELETE",
            f"/v1/orgs/{quote(org, safe='')}/secrets/{quote(id_or_name, safe='')}",
        )

    def resolve_secrets(
        self,
        org: str,
        *,
        placeholders: Sequence[str] | None = None,
        names: Sequence[str] | None = None,
    ) -> dict[str, Any]:
        """Internal node lookup for decrypted host-bound secrets."""
        return self._json(
            "POST",
            f"/v1/orgs/{quote(org, safe='')}/secrets/resolve",
            {
                "placeholders": None if placeholders is None else list(placeholders),
                "names": None if names is None else list(names),
            },
            use_node_token=True,
        )

    # ---------- Fleet Nodes & Placement ----------

    def register_node(
        self,
        node_id: str,
        *,
        region: str,
        url: str,
        total_cpus: int,
        total_memory_mb: int,
        total_disk_gb: int,
        used_cpus: int | None = None,
        used_memory_mb: int | None = None,
        used_disk_gb: int | None = None,
        gpu_type: str | None = None,
        gpu_count: int | None = None,
        used_gpus: int | None = None,
        snapshots: Sequence[str] | None = None,
    ) -> dict[str, Any]:
        """Registers a bare-metal `smortbox-node` host in the fleet."""
        return self._json(
            "POST",
            "/v1/nodes/register",
            {
                "id": node_id,
                "region": region,
                "url": url,
                "total_cpus": total_cpus,
                "total_memory_mb": total_memory_mb,
                "total_disk_gb": total_disk_gb,
                "used_cpus": used_cpus,
                "used_memory_mb": used_memory_mb,
                "used_disk_gb": used_disk_gb,
                "gpu_type": gpu_type,
                "gpu_count": gpu_count,
                "used_gpus": used_gpus,
                "snapshots": None if snapshots is None else list(snapshots),
            },
            use_node_token=True,
        )

    def heartbeat(
        self,
        node_id: str,
        *,
        used_cpus: int | None = None,
        used_memory_mb: int | None = None,
        used_disk_gb: int | None = None,
        used_gpus: int | None = None,
        snapshots: Sequence[str] | None = None,
        status: str | None = None,
    ) -> dict[str, Any]:
        """Reports current capacity, cached snapshots, and liveness status for a fleet node."""
        return self._json(
            "POST",
            f"/v1/nodes/{quote(node_id, safe='')}/heartbeat",
            {
                "used_cpus": used_cpus,
                "used_memory_mb": used_memory_mb,
                "used_disk_gb": used_disk_gb,
                "used_gpus": used_gpus,
                "snapshots": None if snapshots is None else list(snapshots),
                "status": status,
            },
            use_node_token=True,
        )

    def nodes(self, *, region: str | None = None, status: str | None = None) -> list[dict[str, Any]]:
        """Lists registered fleet compute nodes with optional region/status filters."""
        params = _clean_dict({"region": region, "status": status})
        suffix = f"?{urlencode(params)}" if params else ""
        data = self._json("GET", f"/v1/nodes{suffix}", use_node_token=True)
        return list(data["nodes"]) if isinstance(data, dict) and "nodes" in data else list(data)

    def update_node(
        self,
        node_id: str,
        *,
        status: str | None = None,
        region: str | None = None,
        gpu_available: bool | None = None,
        tags: Any = None,
        node_token: str | None = None,
    ) -> dict[str, Any]:
        """Applies operator controls (`PATCH /v1/nodes/{node_id}`): status, region, gpu_available, tags."""
        normalized_tags = (
            list(tags)
            if isinstance(tags, Sequence) and not isinstance(tags, (str, bytes, bytearray))
            else (dict(tags) if isinstance(tags, Mapping) else tags)
        )
        body = {
            "status": status,
            "region": region,
            "gpu_available": gpu_available,
            "tags": normalized_tags,
        }
        path = f"/v1/nodes/{quote(node_id, safe='')}"
        if node_token:
            return self._json(
                "PATCH",
                path,
                body,
                headers={"X-Node-Token": node_token},
                auth=False,
            )
        return self._json("PATCH", path, body, use_node_token=True)

    def schedule(
        self,
        *,
        name: str | None = None,
        region: str | None = None,
        strict_region: bool | None = None,
        cpus: int | None = None,
        memory_mb: int | None = None,
        disk_gb: int | None = None,
        gpu_type: str | None = None,
        gpu_count: int | None = None,
        snapshot_id: str | None = None,
        fork_from_sandbox_id: str | None = None,
        dry_run: bool | None = None,
    ) -> dict[str, Any]:
        """Runs quota-checked fleet placement with fork affinity and snapshot locality."""
        return self._json(
            "POST",
            "/v1/schedule",
            {
                "name": name,
                "region": region,
                "strict_region": strict_region,
                "cpus": cpus,
                "memory_mb": memory_mb,
                "disk_gb": disk_gb,
                "gpu_type": gpu_type,
                "gpu_count": gpu_count,
                "snapshot_id": snapshot_id,
                "fork_from_sandbox_id": fork_from_sandbox_id,
                "dry_run": dry_run,
            },
        )

    # ---------- Direct Gateway Sandboxes & Snapshots ----------

    def sandboxes(self) -> list[dict[str, Any]]:
        """Lists organization sandboxes routed through the multi-node gateway."""
        data = self._json("GET", "/v1/sandboxes")
        return list(data["sandboxes"]) if isinstance(data, dict) and "sandboxes" in data else list(data)

    def create_sandbox(
        self,
        *,
        name: str | None = None,
        image: str | None = None,
        cpus: int | None = None,
        memory_mb: int | None = None,
        disk_gb: int | None = None,
        region: str | None = None,
        strict_region: bool | None = None,
        timeout_minutes: int | None = None,
        pause_on_timeout: bool | None = None,
        internet: bool | None = None,
        allow_hosts: Sequence[str] | None = None,
        secrets: Sequence[Mapping[str, Any]] | None = None,
        snapshot: str | None = None,
        template_id: str | None = None,
        template: str | None = None,
        gpu_type: str | None = None,
        gpu_count: int | None = None,
        idempotency_key: str | None = None,
    ) -> dict[str, Any]:
        """Creates and schedules a live sandbox through the Cloud gateway."""
        headers = {"Idempotency-Key": idempotency_key} if idempotency_key else None
        return self._json(
            "POST",
            "/v1/sandboxes",
            {
                "name": name,
                "image": image,
                "cpus": cpus,
                "memory_mb": memory_mb,
                "disk_gb": disk_gb,
                "region": region,
                "strict_region": strict_region,
                "timeout_minutes": timeout_minutes,
                "pause_on_timeout": pause_on_timeout,
                "internet": internet,
                "allow_hosts": None if allow_hosts is None else list(allow_hosts),
                "secrets": None if secrets is None else [dict(s) for s in secrets],
                "snapshot": snapshot,
                "template_id": template_id,
                "template": template,
                "gpu_type": gpu_type,
                "gpu_count": gpu_count,
            },
            headers=headers,
        )

    def get_sandbox(self, sandbox_id: str) -> dict[str, Any]:
        """Fetches live sandbox state through the Cloud gateway."""
        return self._json("GET", f"/v1/sandboxes/{quote(sandbox_id, safe='')}")

    def sandbox_stats(self, sandbox_id: str) -> dict[str, Any]:
        """Fetches live resource, process, and port stats for a sandbox via the Cloud gateway."""
        return self._json("GET", f"/v1/sandboxes/{quote(sandbox_id, safe='')}/stats")

    def sandbox_archive_upload(
        self,
        sandbox_id: str,
        tar_or_files: bytes | bytearray | Mapping[str, Any] | Sequence[Mapping[str, Any]],
        *,
        path: str = "/workspace",
    ) -> dict[str, Any]:
        """Uploads a POSIX tar archive or JSON file batch into a sandbox via the Cloud gateway."""
        payload, content_type = _encode_archive_upload(tar_or_files)
        query = urlencode({"path": path})
        raw, _ = self._send(
            "POST",
            f"/v1/sandboxes/{quote(sandbox_id, safe='')}/archive?{query}",
            payload,
            content_type=content_type,
            accept="application/json",
        )
        return json.loads(raw) if raw else {}

    def sandbox_archive_download(
        self,
        sandbox_id: str,
        *,
        path: str = "/workspace",
        format: str = "tar",
    ) -> bytes | dict[str, Any]:
        """Downloads a sandbox directory archive as POSIX tar `bytes` or parsed JSON `dict` via the Cloud gateway."""
        fmt = format.strip().lower()
        if fmt not in ("tar", "json"):
            raise ValueError(f"format must be 'tar' or 'json', got {format!r}")
        query = urlencode({"path": path, "format": fmt})
        accept = "application/json" if fmt == "json" else "application/x-tar"
        raw, _ = self._send(
            "GET",
            f"/v1/sandboxes/{quote(sandbox_id, safe='')}/archive?{query}",
            accept=accept,
        )
        if fmt == "json":
            return json.loads(raw) if raw else {}
        return raw

    def delete_sandbox(self, sandbox_id: str, *, confirm: str | None = None) -> dict[str, Any]:
        """Deletes a sandbox through the Cloud gateway (sends `X-Confirm-Delete`)."""
        return self._json(
            "DELETE",
            f"/v1/sandboxes/{quote(sandbox_id, safe='')}",
            headers={"X-Confirm-Delete": confirm or sandbox_id},
        )

    def exec_sandbox(
        self,
        sandbox_id: str,
        command: str | None = None,
        *,
        argv: Sequence[str] | None = None,
        cwd: str | None = None,
        env: Mapping[str, str] | None = None,
        timeout_seconds: int | None = None,
        auto_wake: bool | None = None,
    ) -> dict[str, Any]:
        """Executes a shell command or direct `argv` inside a gateway-routed sandbox."""
        return self._json(
            "POST",
            f"/v1/sandboxes/{quote(sandbox_id, safe='')}/exec",
            {
                "command": command,
                "argv": None if argv is None else list(argv),
                "cwd": cwd,
                "env": None if env is None else dict(env),
                "timeout_seconds": timeout_seconds,
                "auto_wake": auto_wake,
            },
        )

    def fork_sandbox(
        self,
        sandbox_id: str,
        count: int = 1,
        *,
        name: str | None = None,
        timeout_minutes: int | None = None,
    ) -> list[dict[str, Any]]:
        """Live CoW-forks a running sandbox on its owning node with same-host affinity."""
        data = self._json(
            "POST",
            f"/v1/sandboxes/{quote(sandbox_id, safe='')}/fork",
            {
                "count": count,
                "name": name,
                "timeout_minutes": timeout_minutes,
            },
        )
        if isinstance(data, list):
            return list(data)
        if isinstance(data, dict):
            for key in ("forks", "sandboxes"):
                if key in data and isinstance(data[key], list):
                    return list(data[key])
            return [data] if data else []
        return []

    def snapshots(self) -> list[dict[str, Any]]:
        """Lists organization snapshots across the Cloud fleet."""
        data = self._json("GET", "/v1/snapshots")
        return list(data["snapshots"]) if isinstance(data, dict) and "snapshots" in data else list(data)

    def import_snapshot(
        self,
        image: str,
        *,
        name: str | None = None,
        region: str | None = None,
        node_id: str | None = None,
    ) -> dict[str, Any]:
        """Imports an OCI/container image as a reusable snapshot."""
        return self._json(
            "POST",
            "/v1/snapshots/import",
            {
                "image": image,
                "name": name,
                "region": region,
                "node_id": node_id,
            },
        )

    def delete_snapshot(self, snapshot_id: str, *, confirm: str | None = None) -> dict[str, Any]:
        """Deletes a saved snapshot by ID (sends `X-Confirm-Delete`)."""
        return self._json(
            "DELETE",
            f"/v1/snapshots/{quote(snapshot_id, safe='')}",
            headers={"X-Confirm-Delete": confirm or snapshot_id},
        )

    # ---------- Usage & Billing ----------

    def usage(self) -> dict[str, Any]:
        """Returns the authenticated org's plan limits, credit balance, and metered usage."""
        return self._json("GET", "/v1/usage")

    def usage_export(self, *, format: str = "csv") -> str | dict[str, Any]:
        """Exports organization metered usage as RFC 4180 CSV (`str`) or JSON (`dict`)."""
        fmt = format.strip().lower()
        if fmt not in ("csv", "json"):
            raise ValueError(f"format must be 'csv' or 'json', got {format!r}")
        accept = "application/json" if fmt == "json" else "text/csv, text/plain, */*"
        raw, _ = self._send(
            "GET",
            f"/v1/usage/export?{urlencode({'format': fmt})}",
            accept=accept,
        )
        if fmt == "json":
            return json.loads(raw) if raw else {}
        return raw.decode("utf-8", errors="replace")

    def add_credits(
        self,
        *,
        amount_usd: float | None = None,
        amount_microdollars: int | None = None,
        description: str | None = None,
        reference_id: str | None = None,
    ) -> dict[str, Any]:
        """Adds prepaid credits to the authenticated organization."""
        return self._json(
            "POST",
            "/v1/billing/credits",
            {
                "amount_usd": amount_usd,
                "amount_microdollars": amount_microdollars,
                "description": description,
                "reference_id": reference_id,
            },
        )

    def meter(
        self,
        *,
        cpus: int = 0,
        memory_mb: int = 0,
        disk_gb: int = 0,
        duration_secs: int = 0,
        org_id: str | None = None,
        sandbox_id: str | None = None,
        gpu_type: str | None = None,
        gpu_count: int = 0,
        egress_mb: int = 0,
    ) -> dict[str, Any]:
        """Records per-second sandbox resource usage and debits org credits."""
        return self._json(
            "POST",
            "/v1/billing/meter",
            {
                "org_id": org_id,
                "sandbox_id": sandbox_id,
                "cpus": cpus,
                "memory_mb": memory_mb,
                "disk_gb": disk_gb,
                "gpu_type": gpu_type,
                "gpu_count": gpu_count,
                "egress_mb": egress_mb,
                "duration_secs": duration_secs,
            },
            use_node_token=True,
        )

    # ---------- Webhooks ----------

    def create_webhook(self, org: str, url: str, events: Sequence[str]) -> dict[str, Any]:
        """Creates an HMAC-SHA256 signed webhook and returns its one-time signing secret."""
        return self._json(
            "POST",
            f"/v1/orgs/{quote(org, safe='')}/webhooks",
            {"url": url, "events": list(events)},
        )

    def webhooks(self, org: str) -> list[dict[str, Any]]:
        """Lists organization webhook endpoints."""
        data = self._json("GET", f"/v1/orgs/{quote(org, safe='')}/webhooks")
        return list(data["webhooks"]) if isinstance(data, dict) and "webhooks" in data else list(data)

    def delete_webhook(self, org: str, webhook_id: str) -> dict[str, Any]:
        """Deletes a webhook endpoint."""
        return self._json(
            "DELETE",
            f"/v1/orgs/{quote(org, safe='')}/webhooks/{quote(webhook_id, safe='')}",
        )

    def webhook_deliveries(
        self,
        org: str,
        webhook_id: str,
        *,
        limit: int | None = None,
    ) -> list[dict[str, Any]]:
        """Lists async HMAC webhook delivery receipts (newest first)."""
        params = _clean_dict({"limit": limit})
        suffix = f"?{urlencode(params)}" if params else ""
        data = self._json(
            "GET",
            f"/v1/orgs/{quote(org, safe='')}/webhooks/{quote(webhook_id, safe='')}/deliveries{suffix}",
        )
        return list(data["deliveries"]) if isinstance(data, dict) and "deliveries" in data else list(data)

    # ---------- SSH Gateway & Audit Logs ----------

    def ssh_token(
        self,
        sandbox_id: str,
        *,
        ttl_seconds: int | None = None,
        principal: str | None = None,
    ) -> dict[str, Any]:
        """Mints a short-lived Ed25519-signed SSH / Connect token for a sandbox."""
        return self._json(
            "POST",
            f"/v1/sandboxes/{quote(sandbox_id, safe='')}/ssh-token",
            {"ttl_seconds": ttl_seconds, "principal": principal},
        )

    def verify_ssh_token(
        self,
        token: str,
        *,
        expected_org_id: str | None = None,
        expected_sandbox_id: str | None = None,
        expected_node_id: str | None = None,
    ) -> dict[str, Any]:
        """Verifies an ephemeral Ed25519 SSH / Connect token."""
        return self._json(
            "POST",
            "/v1/ssh-token/verify",
            {
                "token": token,
                "expected_org_id": expected_org_id,
                "expected_sandbox_id": expected_sandbox_id,
                "expected_node_id": expected_node_id,
            },
            auth=False,
        )

    def audit_logs(
        self,
        org: str,
        *,
        action: str | None = None,
        limit: int | None = None,
    ) -> list[dict[str, Any]]:
        """Lists tamper-evident organization audit log entries."""
        params = _clean_dict({"action": action, "limit": limit})
        suffix = f"?{urlencode(params)}" if params else ""
        data = self._json("GET", f"/v1/orgs/{quote(org, safe='')}/audit-logs{suffix}")
        if isinstance(data, dict):
            for key in ("audit_logs", "logs", "events"):
                if key in data and isinstance(data[key], list):
                    return list(data[key])
            return []
        return list(data)

    # ---------- Blood Browser (Serverless Pool & Per-Sandbox Isolated) ----------

    def browser_health(self) -> dict[str, Any]:
        """Checks Blood Browser gateway / pool readiness (`GET /v1/browser/health`)."""
        return self._json("GET", "/v1/browser/health")

    def browser_op(
        self,
        op: str,
        *,
        url: str | None = None,
        html: str | None = None,
        sandbox_id: str | None = None,
        session: str | None = None,
        width: int | None = None,
        height: int | None = None,
        full_page: bool | None = None,
        selector: str | None = None,
        script: str | None = None,
        spec: Any = None,
        actions: Sequence[Mapping[str, Any]] | None = None,
        outputs: Sequence[str] | None = None,
        wait_until: str | None = None,
        wait_for: str | None = None,
        timeout_ms: int | None = None,
        format: str | None = None,
        dark: bool | None = None,
        paper: str | None = None,
        landscape: bool | None = None,
        main_only: bool | None = None,
        json_envelope: bool | None = None,
        extra: Mapping[str, Any] | None = None,
    ) -> bytes | dict[str, Any] | str | list[Any]:
        """Runs a Blood Browser operation (`POST /v1/browser/{op}`).

        Returns raw `bytes` for binary `screenshot`/`pdf` unless `json_envelope=True`,
        and parsed JSON or UTF-8 text/dict for text/JSON operations.
        """
        clean_op = op.strip().lstrip("/")
        if not clean_op:
            raise ValueError("browser op must be a non-empty operation name")
        payload = _build_browser_payload(
            url=url,
            html=html,
            sandbox_id=sandbox_id,
            session=session,
            width=width,
            height=height,
            full_page=full_page,
            selector=selector,
            script=script,
            spec=spec,
            actions=actions,
            outputs=outputs,
            wait_until=wait_until,
            wait_for=wait_for,
            timeout_ms=timeout_ms,
            format=format,
            dark=dark,
            paper=paper,
            landscape=landscape,
            main_only=main_only,
            json_envelope=json_envelope,
            extra=extra,
        )
        want_json = bool(json_envelope or payload.get("json"))
        raw, content_type = self._send(
            "POST",
            f"/v1/browser/{quote(clean_op, safe='')}",
            json.dumps(payload).encode("utf-8"),
            accept="*/*",
        )
        return _decode_browser_response(clean_op, raw, content_type, want_json)

    def browser_render(
        self,
        outputs: Sequence[str] | None = None,
        *,
        url: str | None = None,
        html: str | None = None,
        **kwargs: Any,
    ) -> Any:
        """Multi-output render (`markdown`, `html`, `text`, `screenshot`, `data`) in one page load."""
        return self.browser_op("render", url=url, html=html, outputs=outputs, **kwargs)

    def browser_markdown(
        self,
        url: str | None = None,
        *,
        html: str | None = None,
        **kwargs: Any,
    ) -> Any:
        """Renders a page and converts it to clean LLM-ready Markdown."""
        return self.browser_op("markdown", url=url, html=html, **kwargs)

    def browser_screenshot(
        self,
        url: str | None = None,
        *,
        html: str | None = None,
        **kwargs: Any,
    ) -> bytes | dict[str, Any]:
        """Captures a PNG/JPEG screenshot (raw `bytes` unless `json_envelope=True`)."""
        return self.browser_op("screenshot", url=url, html=html, **kwargs)

    def browser_html(
        self,
        url: str | None = None,
        *,
        html: str | None = None,
        **kwargs: Any,
    ) -> Any:
        """Returns the rendered DOM HTML after JavaScript executes."""
        return self.browser_op("html", url=url, html=html, **kwargs)

    def browser_text(
        self,
        url: str | None = None,
        *,
        html: str | None = None,
        **kwargs: Any,
    ) -> Any:
        """Returns visible text extracted from the rendered page."""
        return self.browser_op("text", url=url, html=html, **kwargs)

    def browser_links(
        self,
        url: str | None = None,
        *,
        html: str | None = None,
        **kwargs: Any,
    ) -> Any:
        """Extracts resolved hyperlinks (`url`, `text`, `rel`, `internal`) from a page."""
        return self.browser_op("links", url=url, html=html, **kwargs)

    def browser_metadata(
        self,
        url: str | None = None,
        *,
        html: str | None = None,
        **kwargs: Any,
    ) -> Any:
        """Extracts title, meta tags, Open Graph tags, and JSON-LD structured metadata."""
        return self.browser_op("metadata", url=url, html=html, **kwargs)

    def browser_tables(
        self,
        url: str | None = None,
        *,
        html: str | None = None,
        **kwargs: Any,
    ) -> Any:
        """Extracts HTML tables as structured JSON or CSV."""
        return self.browser_op("tables", url=url, html=html, **kwargs)

    def browser_extract(
        self,
        spec: Any,
        *,
        url: str | None = None,
        html: str | None = None,
        **kwargs: Any,
    ) -> Any:
        """Extracts structured JSON matching a CSS-selector extraction spec."""
        return self.browser_op("extract", url=url, html=html, spec=spec, **kwargs)

    def browser_evaluate(
        self,
        script: str,
        *,
        url: str | None = None,
        html: str | None = None,
        **kwargs: Any,
    ) -> Any:
        """Evaluates JavaScript (and optional actions) on a rendered page."""
        return self.browser_op("evaluate", url=url, html=html, script=script, **kwargs)

    def browser_pdf(
        self,
        url: str | None = None,
        *,
        html: str | None = None,
        **kwargs: Any,
    ) -> bytes | dict[str, Any]:
        """Prints a rendered page to PDF (raw `bytes` unless `json_envelope=True`)."""
        return self.browser_op("pdf", url=url, html=html, **kwargs)

    def sandbox_browser_start(
        self,
        sandbox_id: str,
        *,
        modes: Sequence[str] | None = None,
    ) -> dict[str, Any]:
        """Starts the isolated Blood Browser daemon inside a specific Firecracker sandbox."""
        return self._json(
            "POST",
            f"/v1/sandboxes/{quote(sandbox_id, safe='')}/browser/start",
            {"modes": None if modes is None else list(modes)},
        )

    def sandbox_browser_stop(self, sandbox_id: str) -> dict[str, Any]:
        """Stops the Blood Browser daemon inside a specific Firecracker sandbox."""
        return self._json("POST", f"/v1/sandboxes/{quote(sandbox_id, safe='')}/browser/stop")

    def sandbox_browser_status(self, sandbox_id: str) -> dict[str, Any]:
        """Returns health and active modes for a specific sandbox's Blood Browser daemon."""
        return self._json("GET", f"/v1/sandboxes/{quote(sandbox_id, safe='')}/browser/status")

    def sandbox_browser_op(self, sandbox_id: str, op: str, **kwargs: Any) -> Any:
        """Runs a Blood Browser operation directly inside a specific Firecracker sandbox."""
        clean_op = op.strip().lstrip("/")
        if not clean_op:
            raise ValueError("browser op must be a non-empty operation name")
        payload = _build_browser_payload(**kwargs)
        want_json = bool(kwargs.get("json_envelope") or payload.get("json"))
        raw, content_type = self._send(
            "POST",
            f"/v1/sandboxes/{quote(sandbox_id, safe='')}/browser/{quote(clean_op, safe='')}",
            json.dumps(payload).encode("utf-8"),
            accept="*/*",
        )
        return _decode_browser_response(clean_op, raw, content_type, want_json)

    def sandbox_cdp_token(
        self,
        sandbox_id: str,
        *,
        ttl_seconds: int | None = None,
    ) -> dict[str, Any]:
        """Mints an ephemeral Ed25519-signed `sbcdp_v1` CDP compatibility token for a sandbox."""
        return self._json(
            "POST",
            f"/v1/sandboxes/{quote(sandbox_id, safe='')}/browser/cdp-token",
            {"ttl_seconds": ttl_seconds},
        )

    def cdp_discovery(
        self,
        sandbox_id: str,
        *,
        list_targets: bool = False,
        cdp_token: str | None = None,
    ) -> dict[str, Any] | list[dict[str, Any]]:
        """Queries sandbox CDP discovery (`/json/version`, or `/json/list` when `list_targets=True`).

        When `cdp_token` is provided, sends `X-CDP-Token` instead of requiring an API key.
        """
        endpoint = "list" if list_targets else "version"
        path = f"/v1/sandboxes/{quote(sandbox_id, safe='')}/browser/cdp/json/{endpoint}"
        if cdp_token:
            return self._json(
                "GET",
                path,
                headers={"X-CDP-Token": cdp_token},
                auth=False,
            )
        return self._json("GET", path)

    def verify_cdp_token(
        self,
        token: str,
        *,
        expected_org_id: str | None = None,
        expected_sandbox_id: str | None = None,
        expected_node_id: str | None = None,
    ) -> dict[str, Any]:
        """Verifies an ephemeral Ed25519 `sbcdp_v1` CDP token."""
        return self._json(
            "POST",
            "/v1/browser/cdp-token/verify",
            {
                "token": token,
                "expected_org_id": expected_org_id,
                "expected_sandbox_id": expected_sandbox_id,
                "expected_node_id": expected_node_id,
            },
            auth=False,
        )

    # ---------- Hosted Streamable HTTP MCP ----------

    def mcp_call(
        self,
        method: str,
        params: Mapping[str, Any] | None = None,
        *,
        request_id: int | str | None = 1,
    ) -> dict[str, Any]:
        """Sends a JSON-RPC 2.0 request to the hosted Streamable HTTP MCP endpoint (`/mcp`)."""
        envelope: dict[str, Any] = {"jsonrpc": "2.0", "method": method}
        if request_id is not None:
            envelope["id"] = request_id
        if params is not None:
            envelope["params"] = dict(params)
        return self._json("POST", "/mcp", envelope, strip_none=False)

    def mcp_tool(
        self,
        name: str,
        arguments: Mapping[str, Any] | None = None,
        *,
        request_id: int | str = 1,
    ) -> dict[str, Any]:
        """Invokes a hosted MCP tool via `tools/call` on `/mcp`."""
        return self.mcp_call(
            "tools/call",
            {"name": name, "arguments": dict(arguments or {})},
            request_id=request_id,
        )


SmortboxCloud = CloudClient
