#!/usr/bin/env python3
"""Live multi-service end-to-end smoke test for the full Smortbox stack:
  1. smortbox-cloud  (:18190) — multi-tenant control plane & live gateway
  2. smortbox        (:18180) — node server auto-registering with smortbox-cloud
  3. smortbox-runner (:18195) — multi-harness runner wired live to smortbox-node
  4. Python SDKs     (CloudClient, RunnerClient, Smortbox)
  5. BloodUI Desktop (smortbox-desktop --headless)
"""

from __future__ import annotations

import base64
import hashlib
import hmac
import json
import os
import shutil
import socket
import struct
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "sdk" / "python"))

from smortbox import Smortbox  # noqa: E402
from smortbox.cloud import CloudClient  # noqa: E402
from smortbox.runner import RunnerClient  # noqa: E402

NODE_PORT = 18180
CLOUD_PORT = 18190
RUNNER_PORT = 18195
BLOOD_BROWSER_PORT = 19222
NODE_API_KEY = "smortbox-e2e-node-key-0123456789abcdef0123456789"
NODE_TOKEN = "smortbox-e2e-fleet-node-token-9876543210"
BLOOD_BROWSER_TOKEN = "smortbox-e2e-blood-browser-token-0123456789"
STRIPE_WEBHOOK_SECRET = "whsec_e2e_smortbox_stripe_secret_0123456789"


def wait_health(
    url: str,
    name: str,
    proc: subprocess.Popen[bytes],
    *,
    path: str = "/healthz",
    headers: dict[str, str] | None = None,
) -> None:
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    for _ in range(100):
        if proc.poll() is not None:
            raise RuntimeError(f"{name} exited early with code {proc.returncode}")
        try:
            req = urllib.request.Request(f"{url}{path}", headers=headers or {})
            with opener.open(req, timeout=1) as resp:
                if resp.status == 200:
                    return
        except Exception:
            time.sleep(0.1)
    raise RuntimeError(f"{name} failed to become healthy at {url}{path}")


def http_request(
    opener: urllib.request.OpenerDirector,
    url: str,
    *,
    method: str = "GET",
    headers: dict[str, str] | None = None,
    body: bytes | None = None,
    timeout: float = 10.0,
) -> tuple[int, dict[str, str], bytes]:
    """Performs an HTTP request without raising on 4xx/5xx, returning (status, lower_headers, body)."""
    req = urllib.request.Request(url, data=body, method=method, headers=headers or {})
    try:
        with opener.open(req, timeout=timeout) as resp:
            hdrs = {k.lower(): v for k, v in resp.headers.items()}
            return resp.status, hdrs, resp.read()
    except urllib.error.HTTPError as err:
        with err:
            hdrs = {k.lower(): v for k, v in err.headers.items()}
            return err.code, hdrs, err.read()


class RawWebSocket:
    """Zero-dependency pure-stdlib RFC 6455 WebSocket client over TCP."""

    WS_GUID = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"

    def __init__(self, sock: socket.socket, leftover: bytes, status: int, headers: dict[str, str]) -> None:
        self._sock = sock
        self._buf = bytearray(leftover)
        self.status = status
        self.headers = headers
        self._closed = False

    @classmethod
    def connect(
        cls,
        host: str,
        port: int,
        path: str,
        *,
        headers: dict[str, str] | None = None,
        timeout: float = 10.0,
    ) -> RawWebSocket:
        sock = socket.create_connection((host, port), timeout=timeout)
        sock.settimeout(timeout)
        try:
            key = base64.b64encode(os.urandom(16)).decode("ascii")
            expected_accept = base64.b64encode(
                hashlib.sha1((key + cls.WS_GUID).encode("ascii")).digest()
            ).decode("ascii")

            req_lines = [
                f"GET {path} HTTP/1.1",
                f"Host: {host}:{port}",
                "Upgrade: websocket",
                "Connection: Upgrade",
                f"Sec-WebSocket-Key: {key}",
                "Sec-WebSocket-Version: 13",
            ]
            for name, val in (headers or {}).items():
                req_lines.append(f"{name}: {val}")
            req_bytes = ("\r\n".join(req_lines) + "\r\n\r\n").encode("utf-8")
            sock.sendall(req_bytes)

            raw = bytearray()
            while b"\r\n\r\n" not in raw:
                chunk = sock.recv(4096)
                if not chunk:
                    raise RuntimeError("EOF before WebSocket HTTP upgrade headers completed")
                raw.extend(chunk)
                if len(raw) > 65536:
                    raise RuntimeError("WebSocket upgrade response headers exceeded 64 KiB")

            sep = raw.index(b"\r\n\r\n")
            head = bytes(raw[:sep]).decode("latin-1")
            leftover = bytes(raw[sep + 4 :])
            lines = head.split("\r\n")
            status_parts = lines[0].split(" ", 2)
            status = int(status_parts[1])
            resp_headers: dict[str, str] = {}
            for line in lines[1:]:
                if ":" in line:
                    k, v = line.split(":", 1)
                    resp_headers[k.strip().lower()] = v.strip()

            if status != 101:
                raise RuntimeError(f"expected HTTP 101 Switching Protocols, got {status} ({lines[0]})")
            actual_accept = resp_headers.get("sec-websocket-accept", "")
            if actual_accept != expected_accept:
                raise RuntimeError(
                    f"Sec-WebSocket-Accept mismatch: expected {expected_accept!r}, got {actual_accept!r}"
                )
            return cls(sock, leftover, status, resp_headers)
        except Exception:
            sock.close()
            raise

    def __enter__(self) -> RawWebSocket:
        return self

    def __exit__(self, *_: object) -> None:
        self.close()

    def _recv_exact(self, n: int) -> bytes:
        while len(self._buf) < n:
            chunk = self._sock.recv(max(4096, n - len(self._buf)))
            if not chunk:
                raise EOFError("unexpected EOF reading WebSocket frame")
            self._buf.extend(chunk)
        out = bytes(self._buf[:n])
        del self._buf[:n]
        return out

    def send_frame(self, opcode: int, payload: bytes = b"") -> None:
        first_byte = 0x80 | (opcode & 0x0F)
        length = len(payload)
        if length < 126:
            header = struct.pack("!BB", first_byte, 0x80 | length)
        elif length < 65536:
            header = struct.pack("!BBH", first_byte, 0x80 | 126, length)
        else:
            header = struct.pack("!BBQ", first_byte, 0x80 | 127, length)
        mask = os.urandom(4)
        masked = bytes(b ^ mask[i & 3] for i, b in enumerate(payload))
        self._sock.sendall(header + mask + masked)

    def send_text(self, text: str) -> None:
        self.send_frame(0x1, text.encode("utf-8"))

    def send_binary(self, data: bytes) -> None:
        self.send_frame(0x2, data)

    def send_close(self, code: int = 1000, reason: str = "") -> None:
        payload = struct.pack("!H", code) + reason.encode("utf-8")
        self.send_frame(0x8, payload)

    def recv_message(self) -> tuple[int, bytes]:
        msg_opcode: int | None = None
        fragments = bytearray()
        while True:
            b0, b1 = struct.unpack("!BB", self._recv_exact(2))
            fin = bool(b0 & 0x80)
            opcode = b0 & 0x0F
            masked = bool(b1 & 0x80)
            length = b1 & 0x7F
            if length == 126:
                (length,) = struct.unpack("!H", self._recv_exact(2))
            elif length == 127:
                (length,) = struct.unpack("!Q", self._recv_exact(8))
            mask = self._recv_exact(4) if masked else None
            payload = self._recv_exact(length)
            if mask is not None:
                payload = bytes(b ^ mask[i & 3] for i, b in enumerate(payload))

            if opcode == 0x9:  # Ping -> auto Pong
                self.send_frame(0xA, payload)
                continue
            if opcode == 0xA:  # Pong -> ignore
                continue
            if opcode == 0x8:  # Close
                return 0x8, payload

            if opcode != 0x0:
                msg_opcode = opcode
                fragments = bytearray(payload)
            else:
                fragments.extend(payload)

            if fin:
                return msg_opcode if msg_opcode is not None else 0x2, bytes(fragments)

    def close(self) -> None:
        if self._closed:
            return
        self._closed = True
        try:
            self.send_close(1000)
            self._sock.settimeout(1.0)
            try:
                self.recv_message()
            except Exception:
                pass
        except Exception:
            pass
        finally:
            try:
                self._sock.close()
            except Exception:
                pass


def main() -> None:
    cloud_bin = Path(os.environ.get("SMORTBOX_CLOUD_BIN", "/tmp/smortbox-cloud-target/debug/smortbox-cloud"))
    node_bin = Path(os.environ.get("SMORTBOX_NODE_BIN", str(ROOT / "rust/target/debug/smortbox")))
    runner_bin = Path(os.environ.get("SMORTBOX_RUNNER_BIN", "/tmp/smortbox-runner-target/debug/smortbox-runner"))
    desktop_bin = Path(os.environ.get("SMORTBOX_DESKTOP_BIN", "/tmp/smortbox-desktop-target/debug/smortbox-desktop"))
    bb_bin_raw = os.environ.get("SMORTBOX_BLOOD_BROWSER_BIN", "").strip()
    bb_bin = Path(bb_bin_raw) if bb_bin_raw else None

    for label, path in [("cloud", cloud_bin), ("node", node_bin), ("runner", runner_bin)]:
        if not path.is_file():
            raise SystemExit(f"missing {label} binary: {path}")

    work = Path(tempfile.mkdtemp(prefix="smortbox-e2e-"))
    procs: list[subprocess.Popen[bytes]] = []
    base_env = {**os.environ, "NO_PROXY": "127.0.0.1,localhost", "no_proxy": "127.0.0.1,localhost"}

    try:
        # 0. Optionally start a REAL blood-browser HTTP service if SMORTBOX_BLOOD_BROWSER_BIN is set
        bb_active = False
        cloud_args = [
            str(cloud_bin),
            "serve",
            "--host", "127.0.0.1",
            "--port", str(CLOUD_PORT),
            "--db", str(work / "cloud.db"),
            "--node-token", NODE_TOKEN,
            "--stripe-webhook-secret", STRIPE_WEBHOOK_SECRET,
        ]
        if bb_bin and bb_bin.is_file():
            bb_tok_file = work / "bb.token"
            bb_tok_file.write_text(BLOOD_BROWSER_TOKEN + "\n", encoding="utf-8")
            bb_tok_file.chmod(0o600)
            bb_log = (work / "blood-browser.log").open("wb")
            bb_proc = subprocess.Popen(
                [
                    str(bb_bin),
                    "serve",
                    "--port", str(BLOOD_BROWSER_PORT),
                    "--workers", "2",
                    "--token-file", str(bb_tok_file),
                ],
                env=base_env,
                stdout=bb_log,
                stderr=subprocess.STDOUT,
            )
            procs.append(bb_proc)
            wait_health(
                f"http://127.0.0.1:{BLOOD_BROWSER_PORT}",
                "blood-browser",
                bb_proc,
                path="/ready",
                headers={"Authorization": f"Bearer {BLOOD_BROWSER_TOKEN}"},
            )
            bb_active = True
            cloud_args.extend([
                "--blood-browser-url", f"http://127.0.0.1:{BLOOD_BROWSER_PORT}",
                "--blood-browser-token", BLOOD_BROWSER_TOKEN,
            ])
            print("ok  real blood-browser binary healthy on :19222 (zero Chromium, zero Playwright)")

        # 1. Start smortbox-cloud
        cloud_log = (work / "cloud.log").open("wb")
        cloud_proc = subprocess.Popen(
            cloud_args,
            env=base_env,
            stdout=cloud_log,
            stderr=subprocess.STDOUT,
        )
        procs.append(cloud_proc)
        wait_health(f"http://127.0.0.1:{CLOUD_PORT}", "smortbox-cloud", cloud_proc)
        print("ok  smortbox-cloud healthy")

        # 2. Start smortbox-node configured to auto-register with smortbox-cloud
        node_log = (work / "node.log").open("wb")
        node_env = {
            **base_env,
            "SMORTBOX_API_KEY": NODE_API_KEY,
            "SMORTBOX_PORT": str(NODE_PORT),
            "SMORTBOX_DB": str(work / "node.db"),
            "SMORTBOX_BACKEND": "fake",
            "SMORTBOX_MIN_FREE_MEMORY_MB": "0",
            "SMORTBOX_MAX_SANDBOXES": "20",
            "SMORTBOX_CLOUD_URL": f"http://127.0.0.1:{CLOUD_PORT}",
            "SMORTBOX_NODE_TOKEN": NODE_TOKEN,
            "SMORTBOX_NODE_ID": "node-local-e2e",
            "SMORTBOX_REGION": "us-east",
            "SMORTBOX_ADVERTISE_URL": f"http://127.0.0.1:{NODE_PORT}",
        }
        node_proc = subprocess.Popen(
            [str(node_bin)],
            env=node_env,
            stdout=node_log,
            stderr=subprocess.STDOUT,
        )
        procs.append(node_proc)
        wait_health(f"http://127.0.0.1:{NODE_PORT}", "smortbox-node", node_proc)
        print("ok  smortbox-node healthy")

        # 3. Start smortbox-runner wired live to smortbox-node
        runner_ws = work / "workspace"
        runner_ws.mkdir()
        runner_log = (work / "runner.log").open("wb")
        runner_proc = subprocess.Popen(
            [
                str(runner_bin),
                "serve",
                "--host", "127.0.0.1",
                "--port", str(RUNNER_PORT),
                "--db", str(work / "runner.db"),
                "--workspace", str(runner_ws),
                "--smortbox-url", f"http://127.0.0.1:{NODE_PORT}",
                "--smortbox-api-key", NODE_API_KEY,
            ],
            env=base_env,
            stdout=runner_log,
            stderr=subprocess.STDOUT,
        )
        procs.append(runner_proc)
        wait_health(f"http://127.0.0.1:{RUNNER_PORT}", "smortbox-runner", runner_proc)
        print("ok  smortbox-runner healthy")

        # 4. Exercise smortbox-cloud signup + auto-registered node + live gateway proxy
        anon_cloud = CloudClient(url=f"http://127.0.0.1:{CLOUD_PORT}", api_key="placeholder")
        signup = anon_cloud.signup(email="founder@smortbox.dev", name="Founder", org_name="SmortCorp", plan="pro")
        api_key = signup["api_key"]
        org_id = signup["org"]["id"]
        cloud = CloudClient(url=f"http://127.0.0.1:{CLOUD_PORT}", api_key=api_key, node_token=NODE_TOKEN)

        # Wait briefly for node's startup fleet registration to land
        nodes: list[dict] = []
        for _ in range(30):
            nodes = cloud.nodes()
            if any(n["id"] == "node-local-e2e" for n in nodes):
                break
            time.sleep(0.1)
        assert any(n["id"] == "node-local-e2e" for n in nodes), f"node did not auto-register: {nodes}"
        print("ok  smortbox-node auto-registered with smortbox-cloud")

        # Verify /app Cloud Console HTML (including Blood Browser Playground) and /claim Human Approval UI HTML
        opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
        with opener.open(f"http://127.0.0.1:{CLOUD_PORT}/app", timeout=5) as resp:
            app_html = resp.read().decode("utf-8")
            assert resp.status == 200 and "smortbox" in app_html.lower() and "Blood Browser" in app_html, resp.status
        with opener.open(f"http://127.0.0.1:{CLOUD_PORT}/claim?code=LIVE-2026", timeout=5) as resp:
            claim_html = resp.read().decode("utf-8")
            assert resp.status == 200 and "LIVE-2026" in claim_html, resp.status
        print("ok  smortbox-cloud /app console (with Blood Browser Playground) & /claim UI served cleanly")

        # Live gateway sandbox create -> files/content binary roundtrip -> exec -> fork -> SSH token -> audit logs
        sb = cloud.create_sandbox(name="cloud-gw-1", cpus=2, memory_mb=512, region="us-east")
        sb_id = sb["id"]
        exec_res = cloud.exec_sandbox(sb_id, "echo hello-from-cloud-gateway")
        assert "hello-from-cloud-gateway" in exec_res["stdout"], exec_res
        # Direct Smortbox SDK talking THROUGH smortbox-cloud gateway for binary file content, file listing & processes
        gw_sdk = Smortbox(url=f"http://127.0.0.1:{CLOUD_PORT}", api_key=api_key)
        gw_sb = gw_sdk.get(sb_id)
        gw_sb.write_large("/work/gw-binary.bin", b"\x00\x01smortbox-gw\xff")
        assert gw_sb.read_large("/work/gw-binary.bin") == b"\x00\x01smortbox-gw\xff"
        entries = gw_sb.list_files("/work")
        assert any(e.name == "gw-binary.bin" for e in entries), entries
        assert isinstance(gw_sb.programs(), list)
        forks = cloud.fork_sandbox(sb_id, count=1, name="cloud-gw-fork")
        fork_list = forks if isinstance(forks, list) else forks.get("forks", forks.get("sandboxes", [forks]))
        assert len(fork_list) == 1, forks
        ssh_tok = cloud.ssh_token(sb_id)
        verified_ssh = cloud.verify_ssh_token(ssh_tok["token"])
        assert verified_ssh["valid"] is True and verified_ssh["sandbox_id"] == sb_id, verified_ssh

        # Blood Browser Tri-Surface: per-sandbox browser API + ephemeral sbcdp_v1 CDP token + hybrid /v1/browser/*
        bb_start = cloud.sandbox_browser_start(sb_id, modes=["http", "cdp"])
        assert bb_start.get("ok") is True or bb_start.get("running") is True, bb_start
        bb_status = cloud.sandbox_browser_status(sb_id)
        assert bb_status.get("engine") == "blood-browser" or bb_status.get("running") is True, bb_status
        sb_md = cloud.sandbox_browser_op(sb_id, "markdown", html="<h1>Sandbox Blood Browser</h1>")
        assert sb_md, sb_md
        sb_png = cloud.sandbox_browser_op(sb_id, "screenshot", html="<h1>Shot</h1>")
        assert isinstance(sb_png, (bytes, bytearray)) and sb_png.startswith(b"\x89PNG\r\n\x1a\n"), type(sb_png)
        sb_pdf = cloud.sandbox_browser_op(sb_id, "pdf", html="<h1>Doc</h1>")
        assert isinstance(sb_pdf, (bytes, bytearray)) and sb_pdf.startswith(b"%PDF-"), type(sb_pdf)
        cdp_tok = cloud.sandbox_cdp_token(sb_id)
        assert cdp_tok["token"].startswith("sbcdp_v1."), cdp_tok
        cdp_ver = cloud.verify_cdp_token(cdp_tok["token"], expected_sandbox_id=sb_id)
        assert cdp_ver["valid"] is True and cdp_ver["sandbox_id"] == sb_id, cdp_ver
        # Hybrid /v1/browser/* (real blood-browser binary if started, else auto-routes through tenant sandbox!)
        bb_health = cloud.browser_health()
        assert bb_health.get("engine") == "blood-browser", bb_health
        real_md = cloud.browser_markdown(html="<h1>Smortcloud Blood Browser</h1><p>Zero Chromium.</p>")
        if bb_active:
            assert "Smortcloud Blood Browser" in str(real_md), real_md
        else:
            assert "Blood Browser" in str(real_md), real_md
        real_png = cloud.browser_screenshot(html="<h1 style='color:#bfff00'>Smortbox</h1>", width=320, height=180)
        assert isinstance(real_png, (bytes, bytearray)) and real_png.startswith(b"\x89PNG\r\n\x1a\n"), len(real_png)
        real_pdf = cloud.browser_pdf(html="<h1>Invoice 701</h1>")
        assert isinstance(real_pdf, (bytes, bytearray)) and real_pdf.startswith(b"%PDF-"), len(real_pdf)
        if bb_active:
            real_eval = cloud.browser_evaluate("1 + 41", html="<title>Math</title>", json_envelope=True)
            assert real_eval.get("data") == 42, real_eval
            real_ext = cloud.browser_extract({"heading": "h1"}, html="<h1>Extracted Live</h1>")
            assert "Extracted Live" in json.dumps(real_ext), real_ext
            print(
                f"ok  REAL blood-browser binary verified via smortbox-cloud "
                f"(markdown + {len(real_png)}B PNG + {len(real_pdf)}B PDF + JS eval=42 + extract + sbcdp_v1)"
            )
        else:
            print("ok  Blood Browser per-sandbox + hybrid gateway + sbcdp_v1 CDP token verified")

        # Wave 5A: Live WebSocket Terminal Proxy (smortbox-cloud -> smortbox-node)
        term_url = f"http://127.0.0.1:{CLOUD_PORT}/v1/sandboxes/{sb_id}/terminal"
        term_status, _, _ = http_request(
            opener,
            term_url,
            headers={"Authorization": f"Bearer {api_key}"},
        )
        assert term_status == 426, f"expected 426 Upgrade Required for non-WS terminal GET, got {term_status}"

        other_signup = anon_cloud.signup(
            email="other-tenant@smortbox.dev",
            name="Other Tenant",
            org_name="OtherCorp",
            plan="free",
        )
        other_api_key = other_signup["api_key"]
        xtenant_status, _, _ = http_request(
            opener,
            term_url,
            headers={"Authorization": f"Bearer {other_api_key}"},
        )
        assert xtenant_status in (403, 404), f"expected 403/404 for cross-tenant terminal access, got {xtenant_status}"

        with RawWebSocket.connect(
            "127.0.0.1",
            CLOUD_PORT,
            f"/v1/sandboxes/{sb_id}/terminal?cols=80&rows=24",
            headers={"Authorization": f"Bearer {api_key}"},
        ) as term_ws:
            assert term_ws.status == 101
            # Resize frame (text JSON Size) followed by live binary PTY input frame (fake backend echoes verbatim)
            term_ws.send_text(json.dumps({"cols": 120, "rows": 40}))
            term_payload = b"echo live-ws-terminal-ok\n"
            term_ws.send_binary(term_payload)
            rx_opcode, rx_payload = term_ws.recv_message()
            assert rx_opcode == 0x2 and rx_payload == term_payload, (rx_opcode, rx_payload)
        print("ok  live WebSocket terminal proxy (426 guard + tenant isolation + RFC 6455 101 + PTY echo) verified")

        # Wave 5B: Live WebSocket Blood Browser CDP Tunnel & Discovery (smortbox-cloud -> smortbox-node -> vsock 9224)
        cdp_token_str = cdp_tok["token"]
        for auth_label, auth_hdrs in [
            ("sbk", {"Authorization": f"Bearer {api_key}"}),
            ("sbcdp_v1", {"X-CDP-Token": cdp_token_str}),
        ]:
            v_status, _, v_body = http_request(
                opener,
                f"http://127.0.0.1:{CLOUD_PORT}/v1/sandboxes/{sb_id}/browser/cdp/json/version",
                headers=auth_hdrs,
            )
            assert v_status == 200, (auth_label, v_status, v_body)
            v_json = json.loads(v_body.decode("utf-8"))
            assert f"/v1/sandboxes/{sb_id}/browser/cdp" in v_json.get("webSocketDebuggerUrl", ""), (auth_label, v_json)

            l_status, _, l_body = http_request(
                opener,
                f"http://127.0.0.1:{CLOUD_PORT}/v1/sandboxes/{sb_id}/browser/cdp/json/list",
                headers=auth_hdrs,
            )
            assert l_status == 200, (auth_label, l_status, l_body)
            l_json = json.loads(l_body.decode("utf-8"))
            assert isinstance(l_json, list) and len(l_json) >= 1, (auth_label, l_json)
            assert f"/v1/sandboxes/{sb_id}/browser/cdp" in l_json[0].get("webSocketDebuggerUrl", ""), (auth_label, l_json)

        cdp_ws_path = f"/v1/sandboxes/{sb_id}/browser/cdp?token={urllib.parse.quote(cdp_token_str, safe='')}"
        with RawWebSocket.connect("127.0.0.1", CLOUD_PORT, cdp_ws_path) as cdp_ws:
            assert cdp_ws.status == 101
            cdp_ws.send_text(json.dumps({"id": 1, "method": "Browser.getVersion"}))
            op1, raw1 = cdp_ws.recv_message()
            assert op1 == 0x1, (op1, raw1)
            msg1 = json.loads(raw1.decode("utf-8"))
            assert msg1.get("id") == 1, msg1
            product = str(msg1.get("result", {}).get("product", "")).lower()
            assert "blood" in product, msg1

            cdp_ws.send_text(
                json.dumps({"id": 2, "method": "Runtime.evaluate", "params": {"expression": "1+1"}})
            )
            op2, raw2 = cdp_ws.recv_message()
            assert op2 == 0x1, (op2, raw2)
            msg2 = json.loads(raw2.decode("utf-8"))
            assert msg2.get("id") == 2 and msg2.get("result", {}).get("result", {}).get("value") == 2, msg2
        print("ok  live WebSocket Blood Browser CDP discovery (/json/version, /json/list) & JSON-RPC tunnel verified")

        # Wave 5C: Prometheus /metrics (node + cloud), interactive /docs Explorer, and per-org rate-limit headers
        node_m_status, node_m_hdrs, node_m_body = http_request(
            opener,
            f"http://127.0.0.1:{NODE_PORT}/metrics",
            headers={"X-API-Key": NODE_API_KEY},
        )
        node_m_text = node_m_body.decode("utf-8")
        assert node_m_status == 200, (node_m_status, node_m_text)
        assert "text/plain; version=0.0.4" in node_m_hdrs.get("content-type", ""), node_m_hdrs
        assert "smortbox_sandboxes_total" in node_m_text and "smortbox_http_requests_total" in node_m_text, node_m_text

        for m_label, m_hdrs in [
            ("node_token", {"X-Node-Token": NODE_TOKEN}),
            ("sbk_orgs_read", {"Authorization": f"Bearer {api_key}"}),
        ]:
            cm_status, cm_hdrs, cm_body = http_request(
                opener,
                f"http://127.0.0.1:{CLOUD_PORT}/metrics",
                headers=m_hdrs,
            )
            cm_text = cm_body.decode("utf-8")
            assert cm_status == 200, (m_label, cm_status, cm_text)
            assert "text/plain; version=0.0.4" in cm_hdrs.get("content-type", ""), (m_label, cm_hdrs)
            assert "smortbox_cloud_orgs_total" in cm_text and "smortbox_cloud_requests_total" in cm_text, (m_label, cm_text)

        docs_status, docs_hdrs, docs_body = http_request(opener, f"http://127.0.0.1:{CLOUD_PORT}/docs")
        docs_html = docs_body.decode("utf-8")
        assert docs_status == 200, docs_status
        assert "text/html" in docs_hdrs.get("content-type", ""), docs_hdrs
        assert docs_hdrs.get("content-security-policy"), docs_hdrs
        assert "Smortbox Cloud" in docs_html and "OpenAPI" in docs_html, docs_html[:300]

        rl_status, rl_hdrs, _ = http_request(
            opener,
            f"http://127.0.0.1:{CLOUD_PORT}/v1/usage",
            headers={"Authorization": f"Bearer {api_key}"},
        )
        assert rl_status == 200, rl_status
        assert int(rl_hdrs.get("x-ratelimit-limit", "0")) > 0, rl_hdrs
        assert "x-ratelimit-remaining" in rl_hdrs and int(rl_hdrs["x-ratelimit-remaining"]) >= 0, rl_hdrs
        print("ok  Prometheus /metrics (node + cloud), interactive /docs Explorer & X-RateLimit-* headers verified")

        # Verified Stripe Checkout webhook top-up + idempotent duplicate handling
        stripe_payload = json.dumps({
            "id": "evt_e2e_checkout_001",
            "type": "checkout.session.completed",
            "data": {
                "object": {
                    "id": "cs_test_e2e_001",
                    "amount_total": 2500,
                    "metadata": {"org_id": org_id},
                }
            },
        }).encode("utf-8")
        ts = str(int(time.time()))
        sig_v1 = hmac.new(
            STRIPE_WEBHOOK_SECRET.encode("utf-8"),
            f"{ts}.".encode("utf-8") + stripe_payload,
            hashlib.sha256,
        ).hexdigest()
        stripe_req = urllib.request.Request(
            f"http://127.0.0.1:{CLOUD_PORT}/v1/billing/webhook/stripe",
            data=stripe_payload,
            method="POST",
            headers={
                "Content-Type": "application/json",
                "Stripe-Signature": f"t={ts},v1={sig_v1}",
            },
        )
        with opener.open(stripe_req, timeout=5) as sresp:
            sbody = json.loads(sresp.read().decode("utf-8"))
            assert (
                sresp.status == 200
                and sbody.get("received") is True
                and sbody.get("duplicate") is False
                and sbody.get("amount_cents") == 2500
            ), sbody
        with opener.open(stripe_req, timeout=5) as sresp2:
            sbody2 = json.loads(sresp2.read().decode("utf-8"))
            assert sresp2.status == 200 and sbody2.get("duplicate") is True, sbody2

        audits = cloud.audit_logs(org_id)
        actions = {a["action"] for a in audits}
        assert {
            "sandbox.created",
            "sandbox.forked",
            "sandbox.terminal_connected",
            "ssh_token.issued",
            "browser.cdp_token_issued",
            "browser.cdp_connected",
            "billing.stripe_credited",
        }.issubset(actions), actions
        print("ok  live multi-node cloud gateway create/files/exec/fork/ssh-token/stripe/audit passed")

        # Agent Self-Signup Claim Flow
        reg = anon_cloud.agent_register(agent_name="ci-agent", requested_scopes=["machines:read", "billing:read"])
        cloud.agent_claim(code=reg["code"], decision="approve")
        polled = anon_cloud.agent_poll(reg["poll_token"])
        assert polled["status"] == "approved" and polled["api_key"].startswith("sbk_"), polled
        agent_cloud = CloudClient(url=f"http://127.0.0.1:{CLOUD_PORT}", api_key=polled["api_key"])
        usage = agent_cloud.usage()
        assert usage["org_id"] == org_id, usage
        print("ok  agent self-signup claim flow + scoped sbk_ key verified")

        # 5. Exercise smortbox-runner wired live to smortbox-node
        runner = RunnerClient(url=f"http://127.0.0.1:{RUNNER_PORT}")
        thread = runner.create_thread(title="Live Cloud Agent", harness="mock", mode="cloud")
        assert thread["sandbox_id"], f"expected auto-provisioned sandbox_id: {thread}"
        prompt_res = runner.send_prompt(thread["id"], "RUN_CMD: echo live-runner-to-node")
        assert any(
            "live-runner-to-node" in str(ev.get("payload", ev))
            for ev in prompt_res.get("events", [])
        ), prompt_res
        # Direct thread exec + persisted Command Guard approval workflow
        exec_ok = runner.exec(thread["id"], "echo direct-thread-exec")
        assert exec_ok["ok"] is True and "direct-thread-exec" in exec_ok["stdout"], exec_ok
        exec_ask = runner.exec(thread["id"], "git push --force")
        assert exec_ask.get("approval_required") is True and exec_ask.get("approval_id"), exec_ask
        approvals = runner.approvals(thread["id"])
        assert any(a["id"] == exec_ask["approval_id"] and a["status"] == "pending" for a in approvals), approvals
        denied = runner.resolve_approval(thread["id"], exec_ask["approval_id"], "deny")
        assert denied["approval"]["status"] == "denied", denied
        # Encrypted BYOS Credential Vault CRUD
        cred = runner.set_credential("claude_code", {"oauth_token": "tok_e2e_secret"}, label="E2E BYOS")
        assert cred["provider"] == "claude_code" and "tok_e2e_secret" not in json.dumps(cred), cred
        creds_list = runner.credentials()
        assert any(c["provider"] == "claude_code" for c in creds_list), creds_list
        assert "tok_e2e_secret" not in json.dumps(creds_list)
        runner.delete_credential("claude_code")
        guard_bad = runner.guard_check("rm -rf ~")
        assert guard_bad["verdict"] == "block", guard_bad
        swarm = runner.spawn_swarm(
            prompt="RUN_CMD: echo zerg-swarm",
            targets=[
                {"harness": "mock", "mode": "cloud", "title": "Swarm A"},
                {"harness": "mock", "mode": "cloud", "title": "Swarm B"},
            ],
            mode="cloud",
            source_sandbox_id=thread["sandbox_id"],
        )
        assert len(swarm["results"]) == 2, swarm
        assert len(swarm.get("forked_sandbox_ids", [])) == 2, swarm
        sig = runner.git_sign("tree deadbeef\n\nSigned commit\n")
        ver = runner.git_verify("tree deadbeef\n\nSigned commit\n", sig["signature"])
        assert ver["valid"] is True, ver
        print("ok  smortbox-runner live cloud sandbox + exec/approvals + BYOS vault + VM-fork Zerg swarm + Ed25519 sign verified")

        # Live Local -> Cloud Sandbox Teleport
        local_thread = runner.create_thread(title="Local To Cloud", harness="mock", mode="local")
        runner.send_prompt(local_thread["id"], "EDIT_FILE: teleported.txt:hello-teleport")
        teleported = runner.teleport(local_thread["id"], target_mode="cloud")
        target_thr = teleported["target_thread"]
        assert target_thr["mode"] == "cloud" and target_thr["sandbox_id"], teleported
        print("ok  smortbox-runner live Local -> Cloud Sandbox Teleport verified")

        # Wave 5D: Runner live browse (runner -> cloud -> node), patch/archive, search, export & automation runs
        w5_create_status, _, w5_create_body = http_request(
            opener,
            f"http://127.0.0.1:{RUNNER_PORT}/v1/threads",
            method="POST",
            headers={"Content-Type": "application/json"},
            body=json.dumps({
                "title": "Wave5 Cloud Browse Thread",
                "harness": "mock",
                "mode": "cloud",
                "smortbox_url": f"http://127.0.0.1:{CLOUD_PORT}",
                "smortbox_api_key": api_key,
            }).encode("utf-8"),
        )
        assert w5_create_status == 201, (w5_create_status, w5_create_body)
        w5_thread = json.loads(w5_create_body.decode("utf-8"))
        w5_tid = w5_thread["id"]
        assert w5_thread.get("sandbox_id"), w5_thread
        runner.send_prompt(w5_tid, "RUN_CMD: echo wave5-search-needle-7742")

        # 1. Native Blood Browser /browse routed live through smortbox-runner -> smortbox-cloud -> smortbox-node
        browse_status, _, browse_body = http_request(
            opener,
            f"http://127.0.0.1:{RUNNER_PORT}/v1/threads/{w5_tid}/browse",
            method="POST",
            headers={"Content-Type": "application/json"},
            body=json.dumps({"op": "markdown", "url": "https://example.com"}).encode("utf-8"),
        )
        assert browse_status == 200, (browse_status, browse_body)
        browse_res = json.loads(browse_body.decode("utf-8"))
        assert browse_res.get("ok") is True and browse_res.get("op") == "markdown", browse_res
        assert browse_res.get("bytes_len", 0) > 0, browse_res
        assert "example domain" in json.dumps(browse_res).lower() or "blood-browser" in json.dumps(browse_res).lower(), browse_res

        bad_scheme_status, _, _ = http_request(
            opener,
            f"http://127.0.0.1:{RUNNER_PORT}/v1/threads/{w5_tid}/browse",
            method="POST",
            headers={"Content-Type": "application/json"},
            body=json.dumps({"op": "markdown", "url": "file:///etc/passwd"}).encode("utf-8"),
        )
        assert bad_scheme_status == 400, f"expected 400 for file:// scheme, got {bad_scheme_status}"

        # 2. PATCH /v1/threads/{id} rename + archive filtering + unarchive
        renamed_title = "Wave5 Renamed Thread 9911"
        patch_status, _, patch_body = http_request(
            opener,
            f"http://127.0.0.1:{RUNNER_PORT}/v1/threads/{w5_tid}",
            method="PATCH",
            headers={"Content-Type": "application/json"},
            body=json.dumps({"title": renamed_title, "archived": True}).encode("utf-8"),
        )
        assert patch_status == 200, (patch_status, patch_body)
        patched = json.loads(patch_body.decode("utf-8"))
        assert patched.get("title") == renamed_title and patched.get("archived") is True, patched

        active_ids = {t["id"] for t in runner.threads()}
        assert w5_tid not in active_ids, f"archived thread {w5_tid} must be hidden from default GET /v1/threads"
        inc_status, _, inc_body = http_request(
            opener,
            f"http://127.0.0.1:{RUNNER_PORT}/v1/threads?include_archived=true",
        )
        assert inc_status == 200, inc_status
        inc_ids = {t["id"] for t in json.loads(inc_body.decode("utf-8"))}
        assert w5_tid in inc_ids, f"archived thread {w5_tid} must appear with ?include_archived=true"

        unarch_status, _, unarch_body = http_request(
            opener,
            f"http://127.0.0.1:{RUNNER_PORT}/v1/threads/{w5_tid}",
            method="PATCH",
            headers={"Content-Type": "application/json"},
            body=json.dumps({"archived": False}).encode("utf-8"),
        )
        assert unarch_status == 200, (unarch_status, unarch_body)
        assert json.loads(unarch_body.decode("utf-8")).get("archived") is False
        assert w5_tid in {t["id"] for t in runner.threads()}

        # 3. GET /v1/threads/search?q=... matching renamed title AND message content
        st_status, _, st_body = http_request(
            opener,
            f"http://127.0.0.1:{RUNNER_PORT}/v1/threads/search?q={urllib.parse.quote('Renamed Thread 9911')}",
        )
        assert st_status == 200, (st_status, st_body)
        st_hits = json.loads(st_body.decode("utf-8"))
        assert any(h.get("thread", {}).get("id") == w5_tid for h in st_hits), st_hits

        sm_status, _, sm_body = http_request(
            opener,
            f"http://127.0.0.1:{RUNNER_PORT}/v1/threads/search?q={urllib.parse.quote('wave5-search-needle-7742')}",
        )
        assert sm_status == 200, (sm_status, sm_body)
        sm_hits = json.loads(sm_body.decode("utf-8"))
        assert any(
            h.get("thread", {}).get("id") == w5_tid and h.get("matching_events_count", 0) >= 1
            for h in sm_hits
        ), sm_hits

        # 4. GET /v1/threads/{id}/export?format=markdown and ?format=json
        md_exp_status, md_exp_hdrs, md_exp_body = http_request(
            opener,
            f"http://127.0.0.1:{RUNNER_PORT}/v1/threads/{w5_tid}/export?format=markdown",
        )
        md_exp_text = md_exp_body.decode("utf-8")
        assert md_exp_status == 200, (md_exp_status, md_exp_text)
        assert "text/markdown" in md_exp_hdrs.get("content-type", ""), md_exp_hdrs
        assert renamed_title in md_exp_text and "wave5-search-needle-7742" in md_exp_text, md_exp_text

        js_exp_status, _, js_exp_body = http_request(
            opener,
            f"http://127.0.0.1:{RUNNER_PORT}/v1/threads/{w5_tid}/export?format=json",
        )
        assert js_exp_status == 200, (js_exp_status, js_exp_body)
        js_exp = json.loads(js_exp_body.decode("utf-8"))
        assert js_exp.get("thread", {}).get("id") == w5_tid, js_exp
        assert isinstance(js_exp.get("events"), list) and len(js_exp["events"]) >= 2, js_exp
        assert js_exp.get("exported_at"), js_exp

        # 5. Trigger automation and verify persisted GET /v1/automations/{id}/runs record
        auto = runner.create_automation(
            name="Wave5 E2E Auto",
            prompt="RUN_CMD: echo auto-run-ok",
            harness="mock",
            mode="local",
            interval_seconds=3600,
        )
        runner.run_automation(auto["id"])
        runs_status, _, runs_body = http_request(
            opener,
            f"http://127.0.0.1:{RUNNER_PORT}/v1/automations/{auto['id']}/runs",
        )
        assert runs_status == 200, (runs_status, runs_body)
        runs_list = json.loads(runs_body.decode("utf-8"))
        assert len(runs_list) >= 1, runs_list
        latest_run = runs_list[0]
        assert latest_run.get("automation_id") == auto["id"], latest_run
        assert latest_run.get("status") in ("ok", "succeeded"), latest_run
        assert latest_run.get("error") is None and latest_run.get("thread_id"), latest_run
        print("ok  smortbox-runner Wave 5 live browse (runner->cloud->node), patch/archive, search, export & automation runs verified")

        # Direct Smortbox SDK check against live node
        node_client = Smortbox(url=f"http://127.0.0.1:{NODE_PORT}", api_key=NODE_API_KEY)
        assert len(node_client.list()) >= 5
        print(f"ok  smortbox-node reports {len(node_client.list())} live sandboxes across Cloud + Runner")

        # Exercise unified npx smortbox CLI live against Cloud + Runner
        cli_bin = ROOT / "sdk" / "cli" / "bin" / "smortbox.mjs"
        cli_env = {
            **base_env,
            "SMORTBOX_API_KEY": api_key,
            "SMORTBOX_URL": f"http://127.0.0.1:{NODE_PORT}",
            "SMORTBOX_CLOUD_URL": f"http://127.0.0.1:{CLOUD_PORT}",
            "SMORTBOX_RUNNER_URL": f"http://127.0.0.1:{RUNNER_PORT}",
        }
        ssh_cli_out = subprocess.check_output(
            ["node", str(cli_bin), "ssh", sb_id, "--print-only", "--cloud-url", f"http://127.0.0.1:{CLOUD_PORT}"],
            env=cli_env,
            text=True,
        )
        assert "sbssh_v1." in ssh_cli_out, ssh_cli_out
        usage_cli_out = subprocess.check_output(
            ["node", str(cli_bin), "org", "usage", "--cloud-url", f"http://127.0.0.1:{CLOUD_PORT}"],
            env=cli_env,
            text=True,
        )
        assert org_id in usage_cli_out, usage_cli_out
        cdp_cli_out = subprocess.check_output(
            ["node", str(cli_bin), "browser", "cdp", sb_id, "--print-only", "--cloud-url", f"http://127.0.0.1:{CLOUD_PORT}"],
            env=cli_env,
            text=True,
        )
        assert "sbcdp_v1." in cdp_cli_out, cdp_cli_out
        md_cli_out = subprocess.check_output(
            ["node", str(cli_bin), "browser", "markdown", "--html", "<h1>CLI Blood Browser</h1>", "--cloud-url", f"http://127.0.0.1:{CLOUD_PORT}"],
            env=cli_env,
            text=True,
        )
        if bb_active:
            assert "CLI Blood Browser" in md_cli_out, md_cli_out
        else:
            assert "Blood Browser" in md_cli_out, md_cli_out
        print("ok  npx smortbox CLI live ssh, org usage, browser cdp & browser markdown verified")

        # 6. Run BloodUI Desktop Cockpit headless & LIVE sync checks against ALL 3 running services
        if desktop_bin.is_file():
            lib_dirs: list[str] = []
            build_dir = desktop_bin.parent / "build"
            if build_dir.is_dir():
                for lib in build_dir.glob("gpui-*/out/libbloodui_compat.*"):
                    lib_dirs.append(str(lib.parent))
            desk_env = {
                **base_env,
                "SMORTBOX_URL": f"http://127.0.0.1:{NODE_PORT}",
                "SMORTBOX_API_KEY": NODE_API_KEY,
                "SMORTBOX_RUNNER_URL": f"http://127.0.0.1:{RUNNER_PORT}",
                "SMORTBOX_CLOUD_URL": f"http://127.0.0.1:{CLOUD_PORT}",
                "SMORTBOX_CLOUD_API_KEY": api_key,
            }
            if lib_dirs:
                joined = os.pathsep.join(lib_dirs)
                desk_env["DYLD_LIBRARY_PATH"] = joined
                desk_env["LD_LIBRARY_PATH"] = joined
            out = subprocess.check_output([str(desktop_bin), "--headless"], env=desk_env, text=True)
            assert "headless verification PASSED" in out, out
            live_out = subprocess.check_output([str(desktop_bin), "--headless-live"], env=desk_env, text=True)
            assert "LIVE headless verification PASSED" in live_out, live_out
            assert "Connection badge: LIVE" in live_out, live_out
            assert "cloud_live=true" in live_out, live_out
            print("ok  smortbox-desktop (BloodUI) --headless and --headless-live (node+runner+cloud) passed")

        print("=== LIVE 4-SERVICE SMORTBOX E2E SMOKE TEST PASSED ===")
    finally:
        for p in procs:
            p.terminate()
        for p in procs:
            try:
                p.wait(timeout=5)
            except subprocess.TimeoutExpired:
                p.kill()
        shutil.rmtree(work, ignore_errors=True)


if __name__ == "__main__":
    main()
