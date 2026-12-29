"""Self-contained unittest suite for `CloudClient` and `RunnerClient`.

Spins up in-process `ThreadingHTTPServer` mocks so tests run hermetically without
external servers or third-party packages.
"""

from __future__ import annotations

import json
import os
import threading
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from typing import Any
from unittest import mock
from urllib.parse import parse_qs, urlsplit

from smortbox import Smortbox, SmortboxError
from smortbox.cloud import CloudClient, CloudError, SmortboxCloud
from smortbox.mcp import TOOLS as MCP_TOOLS, answer as mcp_answer
from smortbox.runner import RunnerClient, RunnerError, SmortboxRunner


class _RecordedRequest:
    def __init__(
        self,
        method: str,
        path: str,
        query: dict[str, list[str]],
        headers: dict[str, str],
        body: Any,
    ) -> None:
        self.method = method
        self.path = path
        self.query = query
        self.headers = headers
        self.body = body


def _make_server() -> tuple[ThreadingHTTPServer, threading.Thread, str, list[_RecordedRequest]]:
    recorded: list[_RecordedRequest] = []

    class PlatformMockHandler(BaseHTTPRequestHandler):
        def log_message(self, format: str, *args: object) -> None:  # noqa: A002
            return

        def _read_json(self) -> Any:
            length = int(self.headers.get("Content-Length", "0"))
            if length <= 0:
                return None
            raw = self.rfile.read(length)
            return json.loads(raw.decode("utf-8")) if raw else None

        def _send_json(self, status: int, payload: Any, extra_headers: dict[str, str] | None = None) -> None:
            encoded = json.dumps(payload).encode("utf-8")
            self.send_response(status)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(encoded)))
            if extra_headers:
                for k, v in extra_headers.items():
                    self.send_header(k, v)
            self.end_headers()
            self.wfile.write(encoded)

        def _send_bytes(self, status: int, content_type: str, payload: bytes) -> None:
            self.send_response(status)
            self.send_header("Content-Type", content_type)
            self.send_header("Content-Length", str(len(payload)))
            self.end_headers()
            self.wfile.write(payload)

        def _handle_browser_op(self, op: str, body: dict[str, Any] | None, sandbox_id: str | None = None) -> None:
            req_body = body or {}
            want_json = bool(req_body.get("json"))
            effective_sandbox = sandbox_id or req_body.get("sandbox_id")
            if op == "render":
                self._send_json(
                    200,
                    {
                        "markdown": "# Example\n",
                        "html": "<h1>Example</h1>",
                        "outputs": req_body.get("outputs", ["markdown"]),
                        "sandbox_id": effective_sandbox,
                        "session": req_body.get("session"),
                    },
                )
                return
            if op == "markdown":
                if want_json:
                    self._send_json(200, {"content": "# Example\n", "sandbox_id": effective_sandbox})
                else:
                    self._send_bytes(200, "text/markdown; charset=utf-8", b"# Example\n")
                return
            if op == "screenshot":
                png = b"\x89PNG\r\n\x1a\nMOCK_PNG_BYTES"
                if want_json:
                    self._send_json(200, {"content_type": "image/png", "base64": "iVBORw0KGgo=", "width": req_body.get("width", 1280)})
                else:
                    self._send_bytes(200, "image/png", png)
                return
            if op == "html":
                if want_json:
                    self._send_json(200, {"content": "<h1>Example</h1>"})
                else:
                    self._send_bytes(200, "text/html; charset=utf-8", b"<h1>Example</h1>")
                return
            if op == "text":
                if want_json:
                    self._send_json(200, {"content": "Example text"})
                else:
                    self._send_bytes(200, "text/plain; charset=utf-8", b"Example text")
                return
            if op == "links":
                self._send_json(200, [{"url": "https://example.com/docs", "text": "Docs", "rel": "", "internal": True}])
                return
            if op == "metadata":
                self._send_json(200, {"title": "Example", "description": "Blood Browser test"})
                return
            if op == "tables":
                if req_body.get("format") == "csv":
                    self._send_bytes(200, "text/csv; charset=utf-8", b"col1,col2\na,b\n")
                else:
                    self._send_json(200, [[{"col1": "a", "col2": "b"}]])
                return
            if op == "extract":
                self._send_json(200, {"spec": req_body.get("spec"), "data": {"heading": "Example"}, "sandbox_id": effective_sandbox})
                return
            if op == "evaluate":
                self._send_json(
                    200,
                    {
                        "result": f"eval:{req_body.get('script', '')}",
                        "actions_count": len(req_body.get("actions") or []),
                        "sandbox_id": effective_sandbox,
                    },
                )
                return
            if op == "pdf":
                pdf = b"%PDF-1.4\nMOCK_PDF_BYTES"
                if want_json:
                    self._send_json(200, {"content_type": "application/pdf", "base64": "JVBERi0xLjQ="})
                else:
                    self._send_bytes(200, "application/pdf", pdf)
                return
            self._send_json(404, {"error": {"code": "not_found", "message": f"unknown browser op {op}"}})

        def _dispatch(self, method: str) -> None:
            parsed = urlsplit(self.path)
            path = parsed.path
            query = parse_qs(parsed.query)
            headers = {k.lower(): v for k, v in self.headers.items()}
            body = self._read_json()
            recorded.append(_RecordedRequest(method, path, query, headers, body))

            # --- Redirect trap test ---
            if path == "/v1/redirect":
                self.send_response(307)
                self.send_header("Location", "http://127.0.0.1:9999/stolen")
                self.end_headers()
                return

            # --- Cloud endpoints ---
            if method == "GET" and path == "/healthz":
                self._send_json(200, {"status": "ok", "service": "smortbox-mock"})
                return
            if method == "POST" and path == "/v1/auth/signup":
                self._send_json(
                    201,
                    {
                        "user": {"id": "usr_1", "email": body["email"], "name": body["name"]},
                        "org": {"id": "org_1", "slug": body.get("org_slug", "acme"), "plan": body.get("plan", "free")},
                        "api_key": "sbk_test_signup_key",
                        "key": {"id": "key_1", "name": "default-admin", "scopes": ["*"]},
                    },
                )
                return
            if method == "POST" and path == "/v1/agent-auth/register":
                self._send_json(
                    201,
                    {
                        "claim_id": "clm_1",
                        "code": "ABCD-EFGH",
                        "poll_token": "sbpt_secret_poll",
                        "agent_name": body["agent_name"],
                        "requested_scopes": body["requested_scopes"],
                        "status": "pending",
                        "claim_url": "https://smortbox.dev/claim/ABCD-EFGH",
                        "expires_at": "2026-12-29T00:00:00Z",
                    },
                )
                return
            if method == "GET" and path == "/v1/agent-auth/poll":
                tok = query.get("poll_token", [None])[0] or headers.get("x-poll-token")
                if tok != "sbpt_secret_poll":
                    self._send_json(
                        401,
                        {
                            "error": {
                                "code": "invalid_poll_token",
                                "message": "unknown poll token",
                                "retryable": False,
                                "docs_url": "https://docs.smortbox.dev/errors/invalid_poll_token",
                            }
                        },
                    )
                    return
                self._send_json(
                    200,
                    {
                        "claim_id": "clm_1",
                        "status": "approved",
                        "org_id": "org_1",
                        "granted_scopes": ["billing:read"],
                        "api_key": "sbk_agent_issued",
                        "key_already_delivered": False,
                        "expires_at": "2026-12-29T00:00:00Z",
                    },
                )
                return

            # Cloud auth check for protected /v1 cloud routes, /metrics, and /mcp
            if path == "/metrics":
                api_key = headers.get("x-api-key")
                bearer = headers.get("authorization")
                node_tok = headers.get("x-node-token")
                valid_key = api_key == "sbk_valid" or bearer == "Bearer sbk_valid"
                valid_node = node_tok == "node_tok_valid"
                if not (valid_key or valid_node):
                    self._send_json(
                        401,
                        {
                            "error": {
                                "code": "unauthorized",
                                "message": "invalid or missing credentials",
                                "retryable": False,
                            }
                        },
                    )
                    return
                metrics_text = (
                    "# HELP smortbox_cloud_orgs_total Total registered organizations.\n"
                    "# TYPE smortbox_cloud_orgs_total gauge\n"
                    "smortbox_cloud_orgs_total 3\n"
                    "smortbox_cloud_requests_total 42\n"
                ).encode("utf-8")
                self._send_bytes(200, "text/plain; version=0.0.4; charset=utf-8", metrics_text)
                return

            if path != "/v1/browser/cdp-token/verify" and path.startswith(
                (
                    "/v1/orgs",
                    "/v1/keys",
                    "/v1/agent-auth/claim",
                    "/v1/nodes",
                    "/v1/schedule",
                    "/v1/usage",
                    "/v1/billing",
                    "/v1/sandboxes",
                    "/v1/snapshots",
                    "/v1/audit-logs",
                    "/v1/browser",
                    "/mcp",
                )
            ):
                api_key = headers.get("x-api-key")
                bearer = headers.get("authorization")
                node_tok = headers.get("x-node-token")
                cdp_tok = headers.get("x-cdp-token")
                valid_key = api_key == "sbk_valid" or bearer == "Bearer sbk_valid"
                valid_node = node_tok == "node_tok_valid"
                valid_cdp = cdp_tok == "sbcdp_v1.payload.sig" and "/browser/cdp/json/" in path
                if not (valid_key or valid_node or valid_cdp):
                    self._send_json(
                        401,
                        {
                            "error": {
                                "code": "unauthorized",
                                "message": "invalid or missing credentials",
                                "retryable": False,
                                "docs_url": "https://docs.smortbox.dev/errors/unauthorized",
                            }
                        },
                    )
                    return

            if method == "GET" and path == "/v1/orgs":
                self._send_json(200, {"orgs": [{"id": "org_1", "slug": "acme", "plan": "pro", "role": "owner"}]})
                return
            if method == "GET" and path == "/v1/orgs/org_1/members":
                self._send_json(
                    200,
                    {
                        "org_id": "org_1",
                        "members": [
                            {"user_id": "usr_1", "email": "alice@example.com", "name": "Alice", "org_id": "org_1", "role": "owner"}
                        ],
                    },
                )
                return
            if method == "POST" and path == "/v1/orgs/org_1/members":
                self._send_json(
                    201,
                    {
                        "user_id": body.get("user_id") or "usr_2",
                        "email": body.get("email") or "bob@example.com",
                        "name": body.get("name") or "Bob",
                        "org_id": "org_1",
                        "role": body["role"],
                    },
                )
                return
            if method == "POST" and path == "/v1/keys":
                self._send_json(
                    201,
                    {
                        "api_key": "sbk_scoped_123",
                        "key": {"id": "key_2", "name": body["name"], "scopes": body["scopes"]},
                    },
                )
                return
            if method == "GET" and path == "/v1/keys":
                self._send_json(200, {"keys": [{"id": "key_1", "name": "default-admin", "scopes": ["*"]}]})
                return
            if method == "DELETE" and path == "/v1/keys/key_2":
                self._send_json(200, {"revoked": True, "key": {"id": "key_2", "revoked_at": "2026-12-28T21:00:00Z"}})
                return
            if method == "POST" and path == "/v1/agent-auth/claim":
                self._send_json(
                    200,
                    {
                        "claim_id": "clm_1",
                        "code": body["code"],
                        "status": "approved" if body["decision"] == "approve" else "denied",
                        "org_id": "org_1",
                        "granted_scopes": body.get("scopes", ["billing:read"]),
                    },
                )
                return
            if method == "POST" and path == "/v1/orgs/org_1/secrets":
                self._send_json(
                    201,
                    {
                        "id": "sec_1",
                        "org_id": "org_1",
                        "name": body["name"],
                        "allowed_hosts": body["allowed_hosts"],
                        "placeholder": "sbsec_opaque_placeholder",
                    },
                )
                return
            if method == "GET" and path == "/v1/orgs/org_1/secrets":
                self._send_json(
                    200,
                    {
                        "org_id": "org_1",
                        "secrets": [{"id": "sec_1", "name": "OPENAI_API_KEY", "placeholder": "sbsec_opaque_placeholder"}],
                    },
                )
                return
            if method == "DELETE" and path == "/v1/orgs/org_1/secrets/OPENAI_API_KEY":
                self._send_json(200, {"id": "sec_1", "deleted": True})
                return
            if method == "POST" and path == "/v1/nodes/register":
                self._send_json(201, {**body, "status": "online"})
                return
            if method == "POST" and path == "/v1/nodes/node-us-1/heartbeat":
                self._send_json(200, {"id": "node-us-1", **(body or {})})
                return
            if method == "GET" and path == "/v1/nodes":
                self._send_json(200, {"nodes": [{"id": "node-us-1", "region": query.get("region", ["us-east-1"])[0], "status": "online"}]})
                return
            if method == "POST" and path == "/v1/schedule":
                if body and body.get("cpus", 1) > 64:
                    self._send_json(
                        503,
                        {
                            "error": {
                                "code": "no_capacity",
                                "message": "no node has enough capacity",
                                "retryable": True,
                                "docs_url": "https://docs.smortbox.dev/errors/no_capacity",
                                "details": {"checked_nodes": 1},
                            }
                        },
                    )
                    return
                self._send_json(
                    201,
                    {
                        "sandbox_id": "sbx_sched_1",
                        "org_id": "org_1",
                        "name": body.get("name", "sandbox"),
                        "node_id": "node-us-1",
                        "node_url": "https://node-us-1.internal:8080",
                        "region": body.get("region", "us-east-1"),
                        "score": 2500,
                        "reasons": ["region_match"],
                        "reserved": not body.get("dry_run", False),
                    },
                )
                return
            if method == "GET" and path == "/v1/usage":
                self._send_json(
                    200,
                    {
                        "org_id": "org_1",
                        "plan": "pro",
                        "credit_balance_microdollars": 30_000_000,
                        "credit_balance_usd": 30.0,
                        "total_machines": 1,
                        "running_machines": 1,
                    },
                )
                return
            if method == "POST" and path == "/v1/billing/credits":
                self._send_json(
                    201,
                    {
                        "entry": {"id": "led_1", "delta_usd": body.get("amount_usd", 10.0)},
                        "balance_microdollars": 40_000_000,
                        "balance_usd": 40.0,
                    },
                )
                return
            if method == "POST" and path == "/v1/billing/meter":
                self._send_json(
                    201,
                    {
                        "event": {"id": "use_1", "sandbox_id": body.get("sandbox_id"), "duration_secs": body["duration_secs"]},
                        "breakdown": {"total_microdollars": 1800, "total_usd": 0.0018},
                        "balance_microdollars": 39_998_200,
                        "balance_usd": 39.9982,
                    },
                )
                return
            if method == "POST" and path == "/v1/orgs/org_1/webhooks":
                self._send_json(
                    201,
                    {
                        "webhook": {"id": "wh_1", "org_id": "org_1", "url": body["url"], "events": body["events"]},
                        "signing_secret": "whsec_test_secret",
                    },
                )
                return
            if method == "GET" and path == "/v1/orgs/org_1/webhooks":
                self._send_json(
                    200,
                    {"org_id": "org_1", "webhooks": [{"id": "wh_1", "url": "https://hooks.example.com", "events": ["sandbox.created"]}]},
                )
                return
            if method == "GET" and path == "/v1/orgs/org_1/webhooks/wh_1/deliveries":
                self._send_json(
                    200,
                    {
                        "org_id": "org_1",
                        "webhook_id": "wh_1",
                        "deliveries": [
                            {
                                "id": "del_1",
                                "webhook_id": "wh_1",
                                "event": "sandbox.created",
                                "status_code": 200,
                                "attempts": 1,
                                "ok": True,
                                "error": None,
                                "created_at": "2026-12-28T21:00:00Z",
                            }
                        ],
                    },
                )
                return
            if method == "GET" and path == "/v1/snapshots":
                self._send_json(200, {"snapshots": [{"id": "snap_1", "name": "golden", "image": "default"}]})
                return
            if method == "POST" and path == "/v1/snapshots/import":
                self._send_json(
                    201,
                    {"id": "snap_2", "name": body.get("name") or "imported", "image": body["image"], "region": body.get("region")},
                )
                return
            if method == "DELETE" and path == "/v1/snapshots/snap_1":
                self._send_json(200, {"id": "snap_1", "deleted": True, "confirmed": headers.get("x-confirm-delete")})
                return
            if method == "GET" and path == "/v1/sandboxes":
                self._send_json(200, {"sandboxes": [{"id": "sbx_gw_1", "name": "gw-box", "state": "running", "node_id": "node-us-1"}]})
                return
            if method == "POST" and path == "/v1/sandboxes":
                self._send_json(
                    201,
                    {
                        "id": "sbx_gw_1",
                        "name": body.get("name", "gw-box"),
                        "image": body.get("image", "default"),
                        "state": "running",
                        "node_id": "node-us-1",
                        "org_id": "org_1",
                    },
                )
                return
            if method == "GET" and path == "/v1/sandboxes/sbx_gw_1":
                self._send_json(
                    200,
                    {
                        "id": "sbx_gw_1",
                        "name": "gw-box",
                        "state": "running",
                        "reason": "",
                        "expires_at": "2026-12-29T00:00:00Z",
                        "node_id": "node-us-1",
                    },
                )
                return
            if method == "GET" and path == "/v1/browser/health":
                self._send_json(200, {"status": "ok", "pool_configured": True, "pool_healthy": True, "version": "0.1.1"})
                return
            if method == "POST" and path.startswith("/v1/browser/") and path != "/v1/browser/cdp-token/verify":
                op = path[len("/v1/browser/"):]
                self._handle_browser_op(op, body)
                return
            if method == "POST" and path == "/v1/sandboxes/sbx_gw_1/browser/start":
                self._send_json(200, {"running": True, "modes": (body or {}).get("modes") or ["api", "cdp"]})
                return
            if method == "POST" and path == "/v1/sandboxes/sbx_gw_1/browser/stop":
                self._send_json(200, {"running": False})
                return
            if method == "GET" and path == "/v1/sandboxes/sbx_gw_1/browser/status":
                self._send_json(200, {"running": True, "healthy": True, "modes": ["api", "cdp"], "cdp_port": 9222})
                return
            if method == "GET" and path == "/v1/sandboxes/sbx_gw_1/browser/cdp/json/version":
                self._send_json(
                    200,
                    {
                        "Browser": "BloodBrowser/0.2.0",
                        "Protocol-Version": "1.3",
                        "webSocketDebuggerUrl": "ws://127.0.0.1/v1/sandboxes/sbx_gw_1/browser/cdp",
                    },
                )
                return
            if method == "GET" and path == "/v1/sandboxes/sbx_gw_1/browser/cdp/json/list":
                self._send_json(
                    200,
                    [
                        {
                            "id": "page_1",
                            "type": "page",
                            "title": "Example",
                            "url": "https://example.com",
                            "webSocketDebuggerUrl": "ws://127.0.0.1/v1/sandboxes/sbx_gw_1/browser/cdp",
                        }
                    ],
                )
                return
            if method == "POST" and path.startswith("/v1/sandboxes/sbx_gw_1/browser/"):
                op = path[len("/v1/sandboxes/sbx_gw_1/browser/"):]
                self._handle_browser_op(op, body, sandbox_id="sbx_gw_1")
                return
            if method == "POST" and path == "/v1/sandboxes/sbx_sched_1/browser/cdp-token":
                self._send_json(
                    201,
                    {
                        "token": "sbcdp_v1.payload.sig",
                        "expires_at": "2026-12-28T22:05:00Z",
                        "cdp_url": "ws://node-us-1.internal:8080/v1/sandboxes/sbx_sched_1/cdp?token=sbcdp_v1.payload.sig",
                        "org_id": "org_1",
                        "sandbox_id": "sbx_sched_1",
                        "node_id": "node-us-1",
                        "ttl_seconds": (body or {}).get("ttl_seconds", 300),
                    },
                )
                return
            if method == "POST" and path == "/v1/browser/cdp-token/verify":
                tok = (body or {}).get("token", "")
                self._send_json(
                    200,
                    {
                        "valid": tok == "sbcdp_v1.payload.sig",
                        "claims": {
                            "org_id": (body or {}).get("expected_org_id") or "org_1",
                            "sandbox_id": (body or {}).get("expected_sandbox_id") or "sbx_sched_1",
                            "node_id": (body or {}).get("expected_node_id") or "node-us-1",
                        },
                    },
                )
                return
            if method == "DELETE" and path == "/v1/sandboxes/sbx_gw_1":
                self._send_json(200, {"id": "sbx_gw_1", "deleted": True, "confirmed": headers.get("x-confirm-delete")})
                return
            if method == "POST" and path == "/v1/sandboxes/sbx_gw_1/exec":
                self._send_json(
                    200,
                    {
                        "stdout": f"ran: {body.get('command') or body.get('argv')}\n",
                        "stderr": "",
                        "exit_code": 0,
                        "timed_out": False,
                        "truncated": False,
                    },
                )
                return
            if method == "POST" and path == "/v1/sandboxes/sbx_gw_1/fork":
                count = int((body or {}).get("count", 1))
                self._send_json(
                    201,
                    [{"id": f"sbx_fork_{i}", "name": f"fork-{i}", "state": "running"} for i in range(count)],
                )
                return
            if method == "POST" and path == "/v1/sandboxes/sbx_sched_1/ssh-token":
                self._send_json(
                    201,
                    {
                        "token": "sbssh_v1.payload.sig",
                        "expires_at": "2026-12-28T22:00:00Z",
                        "ssh_command": "ssh -o StrictHostKeyChecking=accept-new root@sbx_sched_1.node",
                        "connect_url": "wss://node-us-1.internal:8080/v1/sandboxes/sbx_sched_1/terminal?token=sbssh_v1.payload.sig",
                        "ca_public_key": "ssh-ed25519 AAAAMockCa smortbox-cloud-ca",
                        "signature": "sig",
                        "org_id": "org_1",
                        "sandbox_id": "sbx_sched_1",
                        "node_id": "node-us-1",
                        "principal": (body or {}).get("principal", "root"),
                    },
                )
                return
            if method == "GET" and path == "/v1/orgs/org_1/audit-logs":
                self._send_json(
                    200,
                    {
                        "org_id": "org_1",
                        "audit_logs": [
                            {
                                "id": "aud_1",
                                "org_id": "org_1",
                                "action": query.get("action", ["key.created"])[0],
                                "actor": "usr_1",
                                "created_at": "2026-12-28T21:00:00Z",
                            }
                        ],
                    },
                )
                return
            if method == "POST" and path == "/mcp":
                self._send_json(
                    200,
                    {
                        "jsonrpc": "2.0",
                        "id": body.get("id"),
                        "result": {"method": body["method"], "params": body.get("params", {}), "isError": False},
                    },
                )
                return

            # --- Runner endpoints ---
            if method == "GET" and path == "/v1/harnesses":
                self._send_json(200, [{"kind": "claude_code", "available": True}, {"kind": "mock", "available": True}])
                return
            if method == "POST" and path == "/v1/threads":
                self._send_json(
                    201,
                    {
                        "id": "thr_1",
                        "title": body.get("title", "Mock thread"),
                        "harness": body.get("harness", "mock"),
                        "mode": body.get("mode", "local"),
                        "state": "idle",
                    },
                )
                return
            if method == "GET" and path == "/v1/threads":
                items = [{"id": "thr_1", "title": "Mock thread", "is_side_chat": False, "archived": False}]
                if query.get("include_side_chats") == ["true"]:
                    items.append({"id": "side_1", "title": "Side tangent", "is_side_chat": True, "archived": False})
                if query.get("include_archived") == ["true"]:
                    items.append({"id": "thr_arch_1", "title": "Archived thread", "is_side_chat": False, "archived": True})
                self._send_json(200, items)
                return
            if method == "GET" and path == "/v1/threads/search":
                q = query.get("q", [""])[0]
                include_arch = query.get("include_archived", ["false"])[0] == "true"
                limit = int(query.get("limit", ["25"])[0])
                hits = [
                    {
                        "thread": {"id": "thr_1", "title": f"Match {q}", "archived": False},
                        "matched_fields": ["title", "events"],
                        "matching_events_count": 2,
                        "snippet": f"Found {q} in logs",
                    }
                ]
                if include_arch:
                    hits.append(
                        {
                            "thread": {"id": "thr_arch_1", "title": f"Archived {q}", "archived": True},
                            "matched_fields": ["title"],
                            "matching_events_count": 0,
                            "snippet": None,
                        }
                    )
                self._send_json(200, hits[:limit])
                return
            if method == "GET" and path == "/v1/threads/thr_missing":
                self._send_json(404, {"error": "not found: thread thr_missing", "status": 404})
                return
            if method == "GET" and path == "/v1/threads/thr_1":
                self._send_json(200, {"id": "thr_1", "title": "Mock thread", "state": "idle", "archived": False})
                return
            if method == "PATCH" and path == "/v1/threads/thr_1":
                self._send_json(
                    200,
                    {
                        "id": "thr_1",
                        "title": body.get("title", "Mock thread"),
                        "model": body.get("model", "claude-sonnet-4-6"),
                        "effort": body.get("effort", "medium"),
                        "computer_access": body.get("computer_access", "ask"),
                        "archived": body.get("archived", False),
                        "state": "idle",
                    },
                )
                return
            if method == "GET" and path == "/v1/threads/thr_1/export":
                fmt = query.get("format", ["markdown"])[0]
                if fmt == "json":
                    self._send_json(
                        200,
                        {
                            "thread": {"id": "thr_1", "title": "Mock thread"},
                            "events": [{"seq": 1, "kind": "user.prompt"}],
                            "approvals": [],
                            "exported_at": "2026-12-29T00:00:00Z",
                        },
                    )
                else:
                    self._send_bytes(
                        200,
                        "text/markdown; charset=utf-8",
                        b"# Mock thread (`thr_1`)\n\n- Event 1\n",
                    )
                return
            if method == "POST" and path == "/v1/threads/thr_1/browse":
                self._send_json(
                    200,
                    {
                        "ok": True,
                        "op": body["op"],
                        "content_type": "text/markdown; charset=utf-8",
                        "content": f"# Browsed {body.get('url', '')}",
                        "base64": None,
                        "bytes_len": 24,
                    },
                )
                return
            if method == "POST" and path == "/v1/threads/thr_1/prompts":
                self._send_json(
                    200,
                    {
                        "thread": {"id": "thr_1", "state": "idle"},
                        "events": [{"seq": 1, "thread_id": "thr_1", "kind": "assistant.delta", "payload_json": "{}"}],
                        "guard_blocked": False,
                        "guard_decision": None,
                        "interrupted": False,
                    },
                )
                return
            if method == "POST" and path == "/v1/threads/thr_1/exec":
                self._send_json(
                    200,
                    {
                        "command": body["command"],
                        "stdout": f"exec:{body['command']}\n",
                        "stderr": "",
                        "exit_code": 0,
                        "guard_blocked": False,
                    },
                )
                return
            if method == "GET" and path == "/v1/threads/thr_1/approvals":
                self._send_json(
                    200,
                    {
                        "approvals": [
                            {
                                "id": "apr_1",
                                "thread_id": "thr_1",
                                "command": "git push --force",
                                "status": "pending",
                            }
                        ]
                    },
                )
                return
            if method == "POST" and path == "/v1/threads/thr_1/approvals/apr_1":
                self._send_json(
                    200,
                    {
                        "id": "apr_1",
                        "decision": body["decision"],
                        "status": "approved" if body["decision"] == "approve" else "denied",
                    },
                )
                return
            if method == "GET" and path == "/v1/credentials":
                self._send_json(
                    200,
                    {"credentials": [{"provider": "claude_code", "label": "work", "configured": True}]},
                )
                return
            if method == "POST" and path == "/v1/credentials":
                self._send_json(
                    201,
                    {"provider": body["provider"], "label": body.get("label"), "configured": True},
                )
                return
            if method == "DELETE" and path == "/v1/credentials/claude_code":
                self._send_json(200, {"deleted": True, "provider": "claude_code"})
                return
            if method == "GET" and path == "/v1/threads/thr_1/events":
                after = int(query.get("after_seq", ["0"])[0])
                self._send_json(
                    200,
                    {
                        "thread_id": "thr_1",
                        "events": [{"seq": after + 1, "thread_id": "thr_1", "kind": "turn.completed", "payload_json": "{}"}],
                    },
                )
                return
            if method == "POST" and path == "/v1/threads/thr_1/interrupt":
                self._send_json(200, {"id": "thr_1", "state": "paused"})
                return
            if method == "POST" and path == "/v1/threads/thr_1/close":
                self._send_json(200, {"id": "thr_1", "state": "closed", "keep_worktree": body.get("keep_worktree", False)})
                return
            if method == "POST" and path == "/v1/threads/thr_1/teleport":
                self._send_json(
                    200,
                    {
                        "bundle": {"version": 1, "thread": {"id": "thr_1", "state": "teleported"}, "events": []},
                        "target_thread": {"id": "thr_cloud_1", "mode": body.get("target_mode", "cloud"), "state": "idle"},
                    },
                )
                return
            if method == "POST" and path == "/v1/threads/import":
                self._send_json(201, {"id": "thr_imported_1", "mode": body.get("target_mode", "local"), "state": "idle"})
                return
            if method == "POST" and path == "/v1/threads/thr_1/side-chat":
                self._send_json(
                    201,
                    {
                        "thread": {"id": "side_1", "parent_thread_id": "thr_1", "is_side_chat": True},
                        "forked_events_count": 3,
                        "prompt_result": None,
                    },
                )
                return
            if method == "POST" and path == "/v1/swarms":
                self._send_json(
                    201,
                    {
                        "swarm_id": "swarm_1",
                        "name": body.get("name", "Zerg"),
                        "prompt": body["prompt"],
                        "results": [{"harness": t["harness"], "mode": t.get("mode", "local")} for t in body["targets"]],
                    },
                )
                return
            if method == "GET" and path == "/v1/threads/thr_1/diff":
                self._send_json(
                    200,
                    {
                        "branch": "smortbox/thr-1",
                        "head": "abc123",
                        "clean": False,
                        "files": [{"path": "a.txt", "status": "M", "additions": 1, "deletions": 0}],
                        "unified_diff": "diff --git a/a.txt b/a.txt\n+hello\n",
                    },
                )
                return
            if method == "POST" and path == "/v1/threads/thr_1/commit":
                self._send_json(
                    200,
                    {
                        "commit_sha": "def456",
                        "branch": "smortbox/thr-1",
                        "message": body["message"],
                        "public_key_fingerprint": "SHA256:mockfp",
                    },
                )
                return
            if method == "POST" and path == "/v1/threads/thr_1/prepare-sleep":
                self._send_json(
                    200,
                    {
                        "thread_id": "thr_1",
                        "state": "paused",
                        "wiped_files": [".claude/.credentials.json"],
                        "wiped_count": 1,
                        "paused_at": "2026-12-28T21:05:00Z",
                    },
                )
                return
            if method == "GET" and path == "/v1/environments":
                self._send_json(200, [{"name": "Work", "default_mode": "cloud", "env_vars": {"TOKEN": "***REDACTED***"}}])
                return
            if method == "POST" and path == "/v1/environments":
                self._send_json(
                    201,
                    {
                        "name": body["name"],
                        "description": body.get("description", ""),
                        "default_mode": body.get("default_mode", "cloud"),
                        "env_vars": {k: "***REDACTED***" for k in body.get("env_vars", {})},
                    },
                )
                return
            if method == "GET" and path == "/v1/automations":
                self._send_json(200, [{"id": "auto_1", "name": "Nightly", "run_count": 0}])
                return
            if method == "POST" and path == "/v1/automations":
                self._send_json(201, {"id": "auto_1", "name": body["name"], "prompt": body["prompt"], "run_count": 0})
                return
            if method == "POST" and path == "/v1/automations/auto_1/run":
                self._send_json(
                    200,
                    {
                        "automation": {"id": "auto_1", "run_count": 1},
                        "thread": {"id": "thr_auto_1"},
                        "events": [{"seq": 1, "kind": "turn.completed"}],
                    },
                )
                return
            if method == "GET" and path == "/v1/automations/auto_1/runs":
                limit = int(query.get("limit", ["50"])[0])
                runs = [
                    {
                        "id": "arun_1",
                        "automation_id": "auto_1",
                        "thread_id": "thr_auto_1",
                        "trigger": "manual",
                        "status": "ok",
                        "error": None,
                        "started_at": "2026-12-29T00:00:00Z",
                        "finished_at": "2026-12-29T00:00:05Z",
                    },
                    {
                        "id": "arun_2",
                        "automation_id": "auto_1",
                        "thread_id": None,
                        "trigger": "scheduled",
                        "status": "failed",
                        "error": "sandbox offline",
                        "started_at": "2026-12-29T01:00:00Z",
                        "finished_at": "2026-12-29T01:00:01Z",
                    },
                ]
                self._send_json(200, runs[:limit])
                return
            if method == "POST" and path == "/v1/guard/check":
                blocked = "rm -rf /" in body["command"]
                self._send_json(
                    200,
                    {
                        "verdict": "block" if blocked else "allow",
                        "reason": "catastrophic_rm" if blocked else "safe",
                        "matched_rule": "catastrophic_rm" if blocked else None,
                        "computer_access": body.get("computer_access", "ask"),
                    },
                )
                return
            if method == "GET" and path == "/v1/git/public-key":
                self._send_json(
                    200,
                    {
                        "algorithm": "ssh-ed25519",
                        "public_key": "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIMockKey smortbox-runner@host",
                        "fingerprint": "SHA256:mockfp",
                    },
                )
                return
            if method == "POST" and path == "/v1/git/sign":
                self._send_json(
                    200,
                    {
                        "signature": "-----BEGIN SSH SIGNATURE-----\nMOCK\n-----END SSH SIGNATURE-----\n",
                        "raw_signature_base64": "TU9DSw==",
                        "public_key": "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIMockKey smortbox-runner@host",
                        "fingerprint": "SHA256:mockfp",
                        "namespace": body.get("namespace") or "git",
                    },
                )
                return
            if method == "POST" and path == "/v1/git/verify":
                self._send_json(200, {"valid": "tampered" not in body["payload"], "fingerprint": "SHA256:mockfp"})
                return

            self._send_json(404, {"error": {"code": "not_found", "message": f"unhandled {method} {path}"}})

        def do_GET(self) -> None:  # noqa: N802
            self._dispatch("GET")

        def do_POST(self) -> None:  # noqa: N802
            self._dispatch("POST")

        def do_PATCH(self) -> None:  # noqa: N802
            self._dispatch("PATCH")

        def do_DELETE(self) -> None:  # noqa: N802
            self._dispatch("DELETE")

    server = ThreadingHTTPServer(("127.0.0.1", 0), PlatformMockHandler)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    host, port = server.server_address
    return server, thread, f"http://{host}:{port}", recorded


class TestPlatformSDKs(unittest.TestCase):
    server: ThreadingHTTPServer
    thread: threading.Thread
    base_url: str
    recorded: list[_RecordedRequest]

    @classmethod
    def setUpClass(cls) -> None:
        cls.server, cls.thread, cls.base_url, cls.recorded = _make_server()

    @classmethod
    def tearDownClass(cls) -> None:
        cls.server.shutdown()
        cls.server.server_close()
        cls.thread.join(timeout=5)

    def setUp(self) -> None:
        self.recorded.clear()

    def test_security_https_enforcement_and_no_redirects(self) -> None:
        with self.assertRaisesRegex(ValueError, "https://"):
            CloudClient("http://api.smortbox.dev", "sbk_valid")
        with self.assertRaisesRegex(ValueError, "https://"):
            RunnerClient("http://runner.smortbox.dev", "sbk_valid")

        # Localhost HTTP and remote HTTPS are accepted.
        c_https = CloudClient("https://api.smortbox.dev", "sbk_secret_never_leak")
        r_https = RunnerClient("https://runner.smortbox.dev", "sbk_secret_never_leak")
        self.assertNotIn("sbk_secret_never_leak", repr(c_https))
        self.assertNotIn("sbk_secret_never_leak", repr(r_https))

        # Redirects are never followed (HTTP 307 becomes CloudError / RunnerError).
        with self.assertRaises(CloudError) as c_err:
            CloudClient(self.base_url, "sbk_valid").request("GET", "/v1/redirect")
        self.assertEqual(c_err.exception.status, 307)

        with self.assertRaises(RunnerError) as r_err:
            RunnerClient(self.base_url, "sbk_valid").request("GET", "/v1/redirect")
        self.assertEqual(r_err.exception.status, 307)

    def test_env_var_defaults(self) -> None:
        with mock.patch.dict(
            os.environ,
            {
                "SMORTBOX_CLOUD_URL": self.base_url,
                "SMORTBOX_RUNNER_URL": self.base_url,
                "SMORTBOX_API_KEY": "sbk_valid",
            },
            clear=False,
        ):
            cloud = CloudClient()
            runner = RunnerClient()
            self.assertEqual(cloud.usage()["plan"], "pro")
            self.assertEqual(len(runner.harnesses()), 2)

    def test_auth_header_modes_and_error_handling(self) -> None:
        # Both headers by default
        CloudClient(self.base_url, "sbk_valid").usage()
        last = self.recorded[-1]
        self.assertEqual(last.headers.get("x-api-key"), "sbk_valid")
        self.assertEqual(last.headers.get("authorization"), "Bearer sbk_valid")

        # X-API-Key only
        CloudClient(self.base_url, "sbk_valid", auth_header="x-api-key").usage()
        last = self.recorded[-1]
        self.assertEqual(last.headers.get("x-api-key"), "sbk_valid")
        self.assertIsNone(last.headers.get("authorization"))

        # Authorization Bearer only
        CloudClient(self.base_url, "sbk_valid", auth_header="bearer").usage()
        last = self.recorded[-1]
        self.assertIsNone(last.headers.get("x-api-key"))
        self.assertEqual(last.headers.get("authorization"), "Bearer sbk_valid")

        # Structured CloudError (401 + retryable 503)
        with self.assertRaises(CloudError) as unauth:
            CloudClient(self.base_url, "sbk_wrong").usage()
        self.assertIsInstance(unauth.exception, SmortboxError)
        self.assertEqual((unauth.exception.status, unauth.exception.code), (401, "unauthorized"))
        self.assertFalse(unauth.exception.retryable)

        with self.assertRaises(CloudError) as no_cap:
            CloudClient(self.base_url, "sbk_valid").schedule(cpus=128)
        self.assertEqual((no_cap.exception.status, no_cap.exception.code), (503, "no_capacity"))
        self.assertTrue(no_cap.exception.retryable)
        self.assertEqual(no_cap.exception.details, {"checked_nodes": 1})

    def test_cloud_client_end_to_end_methods(self) -> None:
        anon = CloudClient(self.base_url, "")
        self.assertEqual(anon.healthz()["status"], "ok")

        signed_up = anon.signup("alice@example.com", "Alice", org_slug="acme", plan="pro")
        self.assertEqual(signed_up["api_key"], "sbk_test_signup_key")

        # Agent self-signup register + claim + poll
        reg = anon.agent_register("claude-worker", ["billing:read"])
        self.assertEqual(reg["code"], "ABCD-EFGH")

        cloud = CloudClient(self.base_url, "sbk_valid", node_token="node_tok_valid")
        self.assertEqual(cloud.orgs()[0]["slug"], "acme")

        created_key = cloud.create_key("ci-key", ["billing:read"], expires_in_seconds=3600)
        self.assertEqual(created_key["key"]["id"], "key_2")
        self.assertEqual(len(cloud.keys()), 1)
        self.assertTrue(cloud.revoke_key("key_2")["revoked"])

        claimed = cloud.agent_claim(reg["code"], decision="approve", scopes=["billing:read"])
        self.assertEqual(claimed["status"], "approved")
        polled = anon.agent_poll(reg["poll_token"])
        self.assertEqual(polled["api_key"], "sbk_agent_issued")

        # Org secrets
        sec = cloud.set_secret("org_1", "OPENAI_API_KEY", "sk-live-secret", ["api.openai.com"])
        self.assertEqual(sec["placeholder"], "sbsec_opaque_placeholder")
        self.assertEqual(cloud.secrets("org_1")[0]["name"], "OPENAI_API_KEY")
        self.assertTrue(cloud.delete_secret("org_1", "OPENAI_API_KEY")["deleted"])

        # Fleet nodes & scheduling
        node = cloud.register_node(
            "node-us-1",
            region="us-east-1",
            url="https://node-us-1.internal:8080",
            total_cpus=32,
            total_memory_mb=65536,
            total_disk_gb=500,
            snapshots=["snap-base"],
        )
        self.assertEqual(node["id"], "node-us-1")
        hb = cloud.heartbeat("node-us-1", used_cpus=4, status="online")
        self.assertEqual(hb["used_cpus"], 4)
        self.assertEqual(cloud.nodes(region="us-east-1")[0]["id"], "node-us-1")

        placed = cloud.schedule(name="agent-1", region="us-east-1", cpus=2, memory_mb=2048, disk_gb=10)
        self.assertEqual(placed["sandbox_id"], "sbx_sched_1")
        self.assertTrue(placed["reserved"])

        # Usage & billing
        self.assertEqual(cloud.usage()["credit_balance_usd"], 30.0)
        self.assertEqual(cloud.add_credits(amount_usd=10.0, description="Top-up")["balance_usd"], 40.0)
        metered = cloud.meter(org_id="org_1", sandbox_id="sbx_sched_1", cpus=2, memory_mb=2048, disk_gb=10, duration_secs=60)
        self.assertEqual(metered["breakdown"]["total_microdollars"], 1800)

        # Webhooks, SSH token, audit logs, MCP
        wh = cloud.create_webhook("org_1", "https://hooks.example.com", ["sandbox.created"])
        self.assertEqual(wh["signing_secret"], "whsec_test_secret")
        self.assertEqual(cloud.webhooks("org_1")[0]["id"], "wh_1")
        deliveries = cloud.webhook_deliveries("org_1", "wh_1", limit=25)
        self.assertEqual(deliveries[0]["id"], "del_1")
        self.assertTrue(deliveries[0]["ok"])

        # Wave 3: Org members, snapshots, and direct gateway sandbox helpers
        self.assertEqual(cloud.members("org_1")[0]["role"], "owner")
        upserted_member = cloud.upsert_member("org_1", "admin", email="bob@example.com", name="Bob")
        self.assertEqual((upserted_member["email"], upserted_member["role"]), ("bob@example.com", "admin"))

        self.assertEqual(cloud.snapshots()[0]["id"], "snap_1")
        imported_snap = cloud.import_snapshot("ghcr.io/smolboon/dev:latest", name="dev-base", region="us-east-1")
        self.assertEqual(imported_snap["id"], "snap_2")
        del_snap = cloud.delete_snapshot("snap_1")
        self.assertTrue(del_snap["deleted"])
        self.assertEqual(del_snap["confirmed"], "snap_1")

        created_sbx = cloud.create_sandbox(name="gw-box", image="agent-browser", cpus=2, memory_mb=2048, idempotency_key="idem-1")
        self.assertEqual(created_sbx["id"], "sbx_gw_1")
        self.assertEqual(cloud.sandboxes()[0]["id"], "sbx_gw_1")
        self.assertEqual(cloud.get_sandbox("sbx_gw_1")["state"], "running")
        exec_res = cloud.exec_sandbox("sbx_gw_1", "echo hi", cwd="/work")
        self.assertEqual(exec_res["exit_code"], 0)
        self.assertIn("echo hi", exec_res["stdout"])
        forks = cloud.fork_sandbox("sbx_gw_1", count=2, name="fork")
        self.assertEqual([f["id"] for f in forks], ["sbx_fork_0", "sbx_fork_1"])
        del_sbx = cloud.delete_sandbox("sbx_gw_1")
        self.assertTrue(del_sbx["deleted"])
        self.assertEqual(del_sbx["confirmed"], "sbx_gw_1")

        ssh = cloud.ssh_token("sbx_sched_1", ttl_seconds=300, principal="sandbox")
        self.assertEqual(ssh["token"], "sbssh_v1.payload.sig")
        self.assertEqual(ssh["principal"], "sandbox")

        logs = cloud.audit_logs("org_1", action="key.created", limit=10)
        self.assertEqual(logs[0]["id"], "aud_1")

        mcp = cloud.mcp_call("tools/call", {"name": "get_usage", "arguments": {}})
        self.assertEqual(mcp["result"]["method"], "tools/call")
        self.assertFalse(mcp["result"]["isError"])

    def test_runner_client_end_to_end_methods(self) -> None:
        runner = RunnerClient(self.base_url, "sbk_valid")

        self.assertEqual(runner.harnesses()[0]["kind"], "claude_code")

        thread = runner.create_thread(title="Refactor", harness="claude_code", mode="worktree", effort="high")
        self.assertEqual(thread["id"], "thr_1")
        self.assertEqual(len(runner.threads()), 1)
        self.assertEqual(len(runner.threads(include_side_chats=True)), 2)
        self.assertEqual(runner.get_thread("thr_1")["state"], "idle")

        with self.assertRaises(RunnerError) as missing:
            runner.get_thread("thr_missing")
        self.assertEqual(missing.exception.status, 404)
        self.assertIn("thr_missing", str(missing.exception))

        turn = runner.send_prompt("thr_1", "Inspect repo", model="claude-sonnet-4-6", effort="high")
        self.assertFalse(turn["guard_blocked"])
        self.assertEqual(runner.events("thr_1", after_seq=1)[0]["seq"], 2)
        self.assertEqual(runner.interrupt("thr_1")["state"], "paused")

        tp = runner.teleport("thr_1", target_mode="cloud", target_sandbox_id="sbx_1")
        self.assertEqual(tp["target_thread"]["id"], "thr_cloud_1")
        imported = runner.import_bundle(tp["bundle"], target_mode="local")
        self.assertEqual(imported["id"], "thr_imported_1")

        side = runner.side_chat("thr_1", title="Audit", prompt="Check locks", up_to_seq=1)
        self.assertTrue(side["thread"]["is_side_chat"])

        swarm = runner.spawn_swarm(
            "Security review",
            [{"harness": "claude_code", "mode": "worktree"}, {"harness": "codex", "mode": "worktree"}],
            name="Zerg",
        )
        self.assertEqual(len(swarm["results"]), 2)

        diff = runner.diff("thr_1")
        self.assertFalse(diff["clean"])
        commit = runner.commit("thr_1", "feat: add tests", allow_empty=False)
        self.assertEqual(commit["commit_sha"], "def456")
        self.assertEqual(commit["public_key_fingerprint"], "SHA256:mockfp")

        sleep = runner.prepare_sleep("thr_1", auth_dir="/tmp/auth")
        self.assertEqual(sleep["wiped_count"], 1)

        closed = runner.close_thread("thr_1", keep_worktree=True)
        self.assertEqual(closed["state"], "closed")
        self.assertTrue(closed["keep_worktree"])

        env = runner.upsert_environment("Work", description="Prod", default_mode="cloud", env_vars={"TOKEN": "s3cr3t"})
        self.assertEqual(env["env_vars"]["TOKEN"], "***REDACTED***")
        self.assertEqual(runner.environments()[0]["name"], "Work")

        auto = runner.create_automation("Nightly", "Run cargo audit", harness="mock", interval_seconds=86400)
        self.assertEqual(auto["id"], "auto_1")
        self.assertEqual(len(runner.automations()), 1)
        run = runner.run_automation("auto_1")
        self.assertEqual(run["automation"]["run_count"], 1)

        self.assertEqual(runner.guard_check("rm -rf /", computer_access="full")["verdict"], "block")
        self.assertEqual(runner.guard_check("git status", computer_access="ask")["verdict"], "allow")

        pk = runner.git_public_key()
        self.assertEqual(pk["algorithm"], "ssh-ed25519")
        signed = runner.git_sign("commit payload", namespace="git")
        self.assertIn("BEGIN SSH SIGNATURE", signed["signature"])
        self.assertTrue(runner.git_verify("commit payload", signed["signature"], public_key=pk["public_key"])["valid"])
        self.assertFalse(runner.git_verify("tampered payload", signed["signature"])["valid"])

        # Wave 3: thread exec, approvals, and BYOS credentials
        exec_out = runner.exec("thr_1", "pytest -q", workdir="/work")
        self.assertEqual(exec_out["exit_code"], 0)
        self.assertIn("pytest -q", exec_out["stdout"])

        pending = runner.approvals("thr_1")
        self.assertEqual(pending[0]["id"], "apr_1")
        resolved = runner.resolve_approval("thr_1", "apr_1", "approve")
        self.assertEqual(resolved["status"], "approved")

        cred = runner.set_credential("claude_code", {"oauth_token": "tok_123"}, label="work")
        self.assertEqual((cred["provider"], cred["label"]), ("claude_code", "work"))
        self.assertEqual(runner.credentials()[0]["provider"], "claude_code")
        self.assertTrue(runner.delete_credential("claude_code")["deleted"])

    def test_blood_browser_cloud_and_sandbox_methods(self) -> None:
        cloud = CloudClient(self.base_url, "sbk_valid")

        health = cloud.browser_health()
        self.assertEqual(health["status"], "ok")
        self.assertTrue(health["pool_healthy"])

        # Serverless / hybrid CloudClient wrappers
        rendered = cloud.browser_render(["markdown", "html"], url="https://example.com", session="sess-1", dark=True)
        self.assertEqual(rendered["outputs"], ["markdown", "html"])
        self.assertEqual(rendered["session"], "sess-1")

        md = cloud.browser_markdown("https://example.com", main_only=True)
        self.assertEqual(md, "# Example\n")
        md_json = cloud.browser_markdown("https://example.com", json_envelope=True)
        self.assertEqual(md_json["content"], "# Example\n")

        png = cloud.browser_screenshot("https://example.com", width=1280, height=720, full_page=True)
        self.assertIsInstance(png, bytes)
        self.assertTrue(png.startswith(b"\x89PNG"))
        png_json = cloud.browser_screenshot("https://example.com", width=800, json_envelope=True)
        self.assertIsInstance(png_json, dict)
        self.assertEqual(png_json["width"], 800)

        self.assertEqual(cloud.browser_html("https://example.com"), "<h1>Example</h1>")
        self.assertEqual(cloud.browser_text("https://example.com"), "Example text")
        self.assertEqual(cloud.browser_links("https://example.com")[0]["url"], "https://example.com/docs")
        self.assertEqual(cloud.browser_metadata("https://example.com")["title"], "Example")
        self.assertEqual(cloud.browser_tables("https://example.com")[0][0]["col1"], "a")
        self.assertEqual(cloud.browser_tables("https://example.com", format="csv"), "col1,col2\na,b\n")

        extracted = cloud.browser_extract({"heading": "h1"}, url="https://example.com")
        self.assertEqual(extracted["spec"], {"heading": "h1"})
        evaluated = cloud.browser_evaluate("document.title", url="https://example.com", actions=[{"type": "click", "selector": "a"}])
        self.assertEqual(evaluated["result"], "eval:document.title")
        self.assertEqual(evaluated["actions_count"], 1)

        pdf = cloud.browser_pdf("https://example.com", paper="A4", landscape=True)
        self.assertIsInstance(pdf, bytes)
        self.assertTrue(pdf.startswith(b"%PDF-1.4"))
        pdf_json = cloud.browser_pdf("https://example.com", json_envelope=True)
        self.assertIsInstance(pdf_json, dict)
        self.assertEqual(pdf_json["content_type"], "application/pdf")

        # Per-sandbox isolated Blood Browser methods on CloudClient
        started = cloud.sandbox_browser_start("sbx_gw_1", modes=["api", "cdp"])
        self.assertTrue(started["running"])
        self.assertEqual(started["modes"], ["api", "cdp"])
        self.assertEqual(cloud.sandbox_browser_status("sbx_gw_1")["cdp_port"], 9222)
        sbx_shot = cloud.sandbox_browser_op("sbx_gw_1", "screenshot", url="https://example.com")
        self.assertIsInstance(sbx_shot, bytes)
        self.assertTrue(sbx_shot.startswith(b"\x89PNG"))
        self.assertFalse(cloud.sandbox_browser_stop("sbx_gw_1")["running"])

        cdp = cloud.sandbox_cdp_token("sbx_sched_1", ttl_seconds=600)
        self.assertEqual(cdp["token"], "sbcdp_v1.payload.sig")
        self.assertEqual(cdp["ttl_seconds"], 600)
        verified = cloud.verify_cdp_token(
            cdp["token"],
            expected_org_id="org_1",
            expected_sandbox_id="sbx_sched_1",
            expected_node_id="node-us-1",
        )
        self.assertTrue(verified["valid"])
        self.assertFalse(cloud.verify_cdp_token("sbcdp_v1.bad.sig")["valid"])

        # Sandbox class Blood Browser methods (sdk/python/smortbox/__init__.py)
        sbx = Smortbox(self.base_url, "sbk_valid").get("sbx_gw_1")
        self.assertTrue(sbx.browser_start(modes=["cdp"])["running"])
        self.assertTrue(sbx.browser_status()["healthy"])
        self.assertEqual(sbx.browser_markdown("https://example.com"), "# Example\n")
        sbx_png = sbx.browser_screenshot("https://example.com", full_page=True)
        self.assertIsInstance(sbx_png, bytes)
        self.assertTrue(sbx_png.startswith(b"\x89PNG"))
        self.assertEqual(sbx.browser_extract({"heading": "h1"}, url="https://example.com")["sandbox_id"], "sbx_gw_1")
        self.assertEqual(sbx.browser_evaluate("1+1", url="https://example.com")["result"], "eval:1+1")
        self.assertEqual(sbx.browser_render(["markdown", "html"], url="https://example.com")["sandbox_id"], "sbx_gw_1")
        sbx_pdf = sbx.browser_pdf("https://example.com", paper="Letter")
        self.assertIsInstance(sbx_pdf, bytes)
        self.assertTrue(sbx_pdf.startswith(b"%PDF-1.4"))
        self.assertFalse(sbx.browser_stop()["running"])

    def test_mcp_38_tools_listing_and_dispatch(self) -> None:
        server = Smortbox(self.base_url, "sbk_valid")
        listed = mcp_answer(server, {"jsonrpc": "2.0", "id": 1, "method": "tools/list"})
        assert listed is not None
        tools = listed["result"]["tools"]
        tool_names = [t["name"] for t in tools]
        self.assertEqual(len(MCP_TOOLS), 38)
        self.assertEqual(len(tools), 38)

        wave3_and_4_tools = [
            "smortbox_cloud_usage",
            "smortbox_cloud_ssh_token",
            "smortbox_cloud_audit_logs",
            "smortbox_runner_create_thread",
            "smortbox_runner_prompt",
            "smortbox_runner_teleport",
            "smortbox_runner_swarm",
            "smortbox_runner_diff_commit",
            "smortbox_browser_render",
            "smortbox_browser_markdown",
            "smortbox_browser_screenshot",
            "smortbox_browser_extract",
            "smortbox_browser_evaluate",
            "smortbox_browser_pdf",
            "smortbox_browser_links",
            "smortbox_browser_cdp_token",
        ]
        for name in wave3_and_4_tools:
            self.assertIn(name, tool_names)

        # Without SMORTBOX_CLOUD_URL / SMORTBOX_RUNNER_URL, platform tools return clean MCP errors
        with mock.patch.dict(os.environ, {"SMORTBOX_CLOUD_URL": "", "SMORTBOX_RUNNER_URL": ""}, clear=False):
            unconfigured = mcp_answer(
                server,
                {"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "smortbox_cloud_usage", "arguments": {}}},
            )
            assert unconfigured is not None
            self.assertTrue(unconfigured["result"]["isError"])
            self.assertIn("SMORTBOX_CLOUD_URL", unconfigured["result"]["content"][0]["text"])

            browser_unconfigured = mcp_answer(
                server,
                {
                    "jsonrpc": "2.0",
                    "id": 3,
                    "method": "tools/call",
                    "params": {"name": "smortbox_browser_markdown", "arguments": {"url": "https://example.com"}},
                },
            )
            assert browser_unconfigured is not None
            self.assertTrue(browser_unconfigured["result"]["isError"])
            self.assertIn("SMORTBOX_CLOUD_URL", browser_unconfigured["result"]["content"][0]["text"])

            # Fallback to direct sandbox browser when sandbox_id is provided without SMORTBOX_CLOUD_URL
            sbx_fallback = mcp_answer(
                server,
                {
                    "jsonrpc": "2.0",
                    "id": 4,
                    "method": "tools/call",
                    "params": {
                        "name": "smortbox_browser_markdown",
                        "arguments": {"url": "https://example.com", "sandbox_id": "sbx_gw_1"},
                    },
                },
            )
            assert sbx_fallback is not None
            self.assertFalse(sbx_fallback["result"]["isError"])
            self.assertEqual(sbx_fallback["result"]["content"][0]["text"], "# Example\n")

        # With Cloud & Runner URLs configured, all Wave 3 + Wave 4 MCP tools dispatch cleanly
        def call_tool_raw(tool_name: str, arguments: dict[str, Any]) -> str:
            reply = mcp_answer(
                server,
                {"jsonrpc": "2.0", "id": 10, "method": "tools/call", "params": {"name": tool_name, "arguments": arguments}},
            )
            assert reply is not None
            result = reply["result"]
            self.assertFalse(result["isError"], f"{tool_name} failed: {result['content'][0]['text']}")
            return result["content"][0]["text"]

        def call_tool(tool_name: str, arguments: dict[str, Any]) -> Any:
            return json.loads(call_tool_raw(tool_name, arguments))

        with mock.patch.dict(
            os.environ,
            {
                "SMORTBOX_CLOUD_URL": self.base_url,
                "SMORTBOX_RUNNER_URL": self.base_url,
                "SMORTBOX_API_KEY": "sbk_valid",
            },
            clear=False,
        ):
            usage = call_tool("smortbox_cloud_usage", {})
            self.assertEqual(usage["plan"], "pro")

            ssh = call_tool("smortbox_cloud_ssh_token", {"sandbox_id": "sbx_sched_1", "ttl_seconds": 900, "principal": "root"})
            self.assertEqual(ssh["token"], "sbssh_v1.payload.sig")

            # Auto-resolves org_id via usage when org is omitted
            logs = call_tool("smortbox_cloud_audit_logs", {"action": "key.created", "limit": 5})
            self.assertEqual(logs[0]["id"], "aud_1")

            thread = call_tool("smortbox_runner_create_thread", {"title": "MCP thread", "harness": "claude_code", "mode": "worktree"})
            self.assertEqual(thread["id"], "thr_1")

            turn = call_tool("smortbox_runner_prompt", {"thread_id": "thr_1", "prompt": "Run tests", "command_preview": "pytest"})
            self.assertFalse(turn["guard_blocked"])

            tp = call_tool("smortbox_runner_teleport", {"thread_id": "thr_1", "target_mode": "cloud"})
            self.assertEqual(tp["target_thread"]["id"], "thr_cloud_1")

            swm = call_tool(
                "smortbox_runner_swarm",
                {"prompt": "Audit auth", "harnesses": ["claude_code", "codex"], "mode": "cloud", "source_sandbox_id": "sbx_sched_1"},
            )
            self.assertEqual(len(swm["results"]), 2)

            diff_res = call_tool("smortbox_runner_diff_commit", {"thread_id": "thr_1"})
            self.assertFalse(diff_res["clean"])
            commit_res = call_tool("smortbox_runner_diff_commit", {"thread_id": "thr_1", "commit_message": "feat: signed via mcp"})
            self.assertEqual(commit_res["commit_sha"], "def456")

            # All 8 Wave 4 Blood Browser MCP tools
            render_res = call_tool(
                "smortbox_browser_render",
                {"outputs": ["markdown", "html"], "url": "https://example.com", "session": "mcp-s1"},
            )
            self.assertEqual(render_res["outputs"], ["markdown", "html"])

            md_res = call_tool_raw("smortbox_browser_markdown", {"url": "https://example.com", "main_only": True})
            self.assertEqual(md_res, "# Example\n")

            shot_res = call_tool("smortbox_browser_screenshot", {"url": "https://example.com", "width": 1024, "full_page": True})
            self.assertEqual(shot_res["content_type"], "image/png")
            self.assertGreater(shot_res["bytes"], 0)
            self.assertTrue(shot_res["base64"])

            extract_res = call_tool("smortbox_browser_extract", {"url": "https://example.com", "spec": {"title": "h1"}})
            self.assertEqual(extract_res["spec"], {"title": "h1"})

            eval_res = call_tool(
                "smortbox_browser_evaluate",
                {"url": "https://example.com", "script": "document.title", "actions": [{"type": "click", "selector": "button"}]},
            )
            self.assertEqual(eval_res["result"], "eval:document.title")
            self.assertEqual(eval_res["actions_count"], 1)

            pdf_res = call_tool("smortbox_browser_pdf", {"url": "https://example.com", "paper": "A4", "landscape": False})
            self.assertEqual(pdf_res["content_type"], "application/pdf")
            self.assertGreater(pdf_res["bytes"], 0)

            links_res = call_tool("smortbox_browser_links", {"url": "https://example.com"})
            self.assertEqual(links_res[0]["url"], "https://example.com/docs")

            cdp_res = call_tool("smortbox_browser_cdp_token", {"sandbox_id": "sbx_sched_1", "ttl_seconds": 300})
            self.assertEqual(cdp_res["token"], "sbcdp_v1.payload.sig")

    def test_wave5_cloud_and_runner_extensions(self) -> None:
        self.assertIs(SmortboxCloud, CloudClient)
        self.assertIs(SmortboxRunner, RunnerClient)

        # --- CloudClient.metrics (API key + X-Node-Token) ---
        cloud = CloudClient(self.base_url, "sbk_valid")
        prom = cloud.metrics()
        self.assertIn("smortbox_cloud_orgs_total 3", prom)
        self.assertIn("smortbox_cloud_requests_total 42", prom)
        last = self.recorded[-1]
        self.assertEqual((last.method, last.path), ("GET", "/metrics"))
        self.assertEqual(last.headers.get("x-api-key"), "sbk_valid")

        anon = CloudClient(self.base_url, "")
        prom_node = anon.metrics(node_token="node_tok_valid")
        self.assertIn("smortbox_cloud_orgs_total 3", prom_node)
        last_node = self.recorded[-1]
        self.assertEqual(last_node.headers.get("x-node-token"), "node_tok_valid")
        self.assertIsNone(last_node.headers.get("x-api-key"))
        self.assertIsNone(last_node.headers.get("authorization"))

        with self.assertRaises(CloudError) as unauth_metrics:
            anon.metrics()
        self.assertEqual(unauth_metrics.exception.status, 401)

        # --- CloudClient.cdp_discovery (version + list, API key + X-CDP-Token) ---
        version = cloud.cdp_discovery("sbx_gw_1")
        self.assertIsInstance(version, dict)
        assert isinstance(version, dict)
        self.assertEqual(version["Browser"], "BloodBrowser/0.2.0")
        self.assertEqual(self.recorded[-1].path, "/v1/sandboxes/sbx_gw_1/browser/cdp/json/version")

        targets = anon.cdp_discovery("sbx_gw_1", list_targets=True, cdp_token="sbcdp_v1.payload.sig")
        self.assertIsInstance(targets, list)
        assert isinstance(targets, list)
        self.assertEqual(targets[0]["id"], "page_1")
        last_cdp = self.recorded[-1]
        self.assertEqual(last_cdp.path, "/v1/sandboxes/sbx_gw_1/browser/cdp/json/list")
        self.assertEqual(last_cdp.headers.get("x-cdp-token"), "sbcdp_v1.payload.sig")
        self.assertIsNone(last_cdp.headers.get("x-api-key"))
        self.assertIsNone(last_cdp.headers.get("authorization"))

        # --- WebSocket URL helpers (http -> ws, https -> wss, URL-encoded token) ---
        local_cloud = CloudClient("http://127.0.0.1:8090/", "sbk_key+with/chars=1")
        self.assertEqual(
            local_cloud.terminal_ws_url("sbx_1"),
            "ws://127.0.0.1:8090/v1/sandboxes/sbx_1/terminal",
        )
        self.assertEqual(
            local_cloud.terminal_ws_url("sbx_1", include_token=True),
            "ws://127.0.0.1:8090/v1/sandboxes/sbx_1/terminal?token=sbk_key%2Bwith%2Fchars%3D1",
        )
        self.assertEqual(
            local_cloud.cdp_ws_url("sbx_1"),
            "ws://127.0.0.1:8090/v1/sandboxes/sbx_1/browser/cdp",
        )
        self.assertEqual(
            local_cloud.cdp_ws_url("sbx_1", token="sbcdp_v1.a+b/c=d"),
            "ws://127.0.0.1:8090/v1/sandboxes/sbx_1/browser/cdp?token=sbcdp_v1.a%2Bb%2Fc%3Dd",
        )

        tls_cloud = CloudClient("https://api.smortbox.dev/", "sbk_live")
        self.assertEqual(
            tls_cloud.terminal_ws_url("sbx/2", include_token=True),
            "wss://api.smortbox.dev/v1/sandboxes/sbx%2F2/terminal?token=sbk_live",
        )
        self.assertEqual(
            tls_cloud.cdp_ws_url("sbx/2", token="tok 1"),
            "wss://api.smortbox.dev/v1/sandboxes/sbx%2F2/browser/cdp?token=tok%201",
        )

        # --- RunnerClient Wave 5 methods ---
        runner = RunnerClient(self.base_url, "sbk_valid")

        # browse (omits None values)
        browsed = runner.browse(
            "thr_1",
            "markdown",
            url="https://example.com",
            selector="main",
            script=None,
        )
        self.assertTrue(browsed["ok"])
        self.assertEqual(browsed["op"], "markdown")
        last_browse = self.recorded[-1]
        self.assertEqual((last_browse.method, last_browse.path), ("POST", "/v1/threads/thr_1/browse"))
        self.assertEqual(last_browse.body, {"op": "markdown", "url": "https://example.com", "selector": "main"})

        # list_threads & threads with include_side_chats + include_archived
        self.assertEqual(len(runner.list_threads()), 1)
        self.assertEqual(len(runner.list_threads(include_archived=True)), 2)
        self.assertEqual(len(runner.list_threads(include_side_chats=True, include_archived=True)), 3)
        self.assertEqual(self.recorded[-1].query["include_side_chats"], ["true"])
        self.assertEqual(self.recorded[-1].query["include_archived"], ["true"])

        # update_thread (PATCH, omits None, preserves archived=False)
        updated = runner.update_thread(
            "thr_1",
            title="Renamed",
            effort="high",
            computer_access="full",
            archived=True,
        )
        self.assertEqual(updated["title"], "Renamed")
        self.assertEqual(updated["effort"], "high")
        self.assertTrue(updated["archived"])
        last_patch = self.recorded[-1]
        self.assertEqual((last_patch.method, last_patch.path), ("PATCH", "/v1/threads/thr_1"))
        self.assertEqual(
            last_patch.body,
            {"title": "Renamed", "effort": "high", "computer_access": "full", "archived": True},
        )
        self.assertNotIn("model", last_patch.body)

        unarchived = runner.update_thread("thr_1", archived=False)
        self.assertFalse(unarchived["archived"])
        self.assertEqual(self.recorded[-1].body, {"archived": False})

        # search_threads
        hits = runner.search_threads("auth", include_archived=True, limit=10)
        assert isinstance(hits, list)
        self.assertEqual(len(hits), 2)
        self.assertEqual(hits[0]["thread"]["id"], "thr_1")
        last_search = self.recorded[-1]
        self.assertEqual(last_search.path, "/v1/threads/search")
        self.assertEqual(last_search.query, {"q": ["auth"], "include_archived": ["true"], "limit": ["10"]})

        # export_thread (markdown -> str, json -> dict)
        md_export = runner.export_thread("thr_1")
        self.assertIsInstance(md_export, str)
        assert isinstance(md_export, str)
        self.assertIn("# Mock thread", md_export)
        self.assertEqual(self.recorded[-1].query["format"], ["markdown"])

        json_export = runner.export_thread("thr_1", format="json")
        self.assertIsInstance(json_export, dict)
        assert isinstance(json_export, dict)
        self.assertEqual(json_export["thread"]["id"], "thr_1")
        self.assertEqual(self.recorded[-1].query["format"], ["json"])

        # automation_runs
        runs = runner.automation_runs("auto_1", limit=1)
        self.assertEqual(len(runs), 1)
        self.assertEqual(runs[0]["id"], "arun_1")
        self.assertEqual(self.recorded[-1].path, "/v1/automations/auto_1/runs")
        self.assertEqual(self.recorded[-1].query["limit"], ["1"])


if __name__ == "__main__":
    unittest.main()
