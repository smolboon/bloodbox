# Blood Browser Integration (`docs/BROWSER.md`)

Smortbox integrates **[Blood Browser](https://github.com/context-dot-dev/blood-browser)** — a standalone **26 MB** browser engine written from scratch in Blood with **zero Chromium** and **zero Playwright browser downloads** — across the Cloud gateway, Firecracker microVMs, Org Templates (`blood_browser: true`), Python & TypeScript SDKs, `npx smortbox browser` CLI, BloodUI Computer tab, and the **44-tool unified MCP server**.

---

## Why Blood Browser Instead of Headless Chromium?

Headless Chromium ships ~273 MB on disk and routinely burns 1+ GB of RAM on multi-page scrapes, forcing bloated 4–8 GB browser sandboxes. Blood Browser packs HTML, CSS (Flexbox, Grid, transforms, web fonts, SVG), JavaScript (ESM, async/await, promises, generators), layout, PNG/JPEG/PDF rasterization, Markdown conversion, structured CSS extraction, CDP, WebDriver, and BiDi into one 26 MB binary:

| Benchmark | Blood Browser | Headless Chromium (`chrome-headless-shell` 151) | Difference |
|---|---:|---:|---|
| Memory to crawl 933 pages (PSS) | **29 MB** | 1,011 MB | **34× less RAM** |
| Time to crawl 933 pages | **3.8 s** | 14.5 s | **3.8× faster** |
| CPU time for 933-page crawl | **1.3 s** | 21.2 s | **16× less CPU** |
| 100 runs of a Puppeteer script | **0.58 s** | 4.4 s | **7.6× faster** |
| Launch to screenshot (small page) | **20 ms** | 144 ms | **7× faster** |
| HTML from 240 real pages | **8.6 pages/s** | 4.7 pages/s | **1.8× faster** |
| Binary size on disk | **26 MB** | 273 MB | **10× smaller** |

Because Blood Browser uses ~16–32 MB PSS instead of gigabytes, you can pack browser automation inside lean **512 MB – 1 GB Firecracker microVMs** and CoW-fork warm browser sessions across Zerg swarms in ~1.5 seconds.

---

## Hybrid Execution Architecture

Smortbox supports two complementary execution paths behind one unified API:

```
CLI (`smortbox browser`) / Python & TS SDKs / 44-Tool MCP (`smortbox-mcp`)
                                   │
                                   ▼
                     ┌───────────────────────────┐
                     │      smortbox-cloud       │  (:8090)
                     │  • API Key Auth & Scopes  │
                     │  • SSRF URL Validation    │
                     │  • Org-Namespaced Sessions│
                     │  • Ed25519 sbcdp_v1 CA    │
                     └──────┬─────────────┬──────┘
                            │             │
        no sandbox_id       │             │  sandbox_id set (or direct /sandboxes/{id}/browser/*)
        (serverless pool)   ▼             ▼  (Firecracker microVM isolation)
            ┌───────────────────┐   ┌───────────────────────────────┐
            │   blood-browser   │   │  smortbox-node -> Firecracker │
            │  hardened `api`   │   │  • Isolated guest Blood Browser│
            │  internal :9222   │   │  • Zero-Secret Outbound Proxy │
            └───────────────────┘   │  • Ephemeral sbcdp_v1 CDP     │
                                    └───────────────────────────────┘
```

1. **Per-Sandbox Isolated Mode (Firecracker MicroVM)**
   - Runs `blood-browser` inside a hardware-isolated Firecracker microVM via `/v1/sandboxes/{id}/browser/*` (or by passing `sandbox_id` to `/v1/browser/{op}`).
   - Recommended for untrusted third-party sites, authenticated flows using Smortbox's host outbound secret proxy, persistent local dev servers, and Playwright/Puppeteer scripts over ephemeral `sbcdp_v1` CDP tokens.
   - Works on both self-hosted single-node `smortbox` servers and multi-node `smortbox-cloud`.

2. **Optional Serverless Blood Browser Pool (`SMORTBOX_BLOOD_BROWSER_URL`)**
   - When `SMORTBOX_BLOOD_BROWSER_URL` (e.g. `http://blood-browser:9222` in Compose or `http://127.0.0.1:9223` on bare metal) and `SMORTBOX_BLOOD_BROWSER_TOKEN` are configured on `smortbox-cloud`, requests to `POST /v1/browser/{op}` without a `sandbox_id` execute directly on a hardened internal Blood Browser API worker for ~20 ms latency.
   - Deployed out of the box in [`deploy/compose.yml`](../deploy/compose.yml) with `user: "65534:65534"`, `read_only: true`, `cap_drop: [ALL]`, `no-new-privileges:true`, `tmpfs: [/tmp]`, and `mem_limit: 2g` on the internal Docker network only.
   - On bare-metal Debian/Ubuntu KVM hosts, pass `--with-blood-browser` (or `SMORTBOX_INSTALL_BLOOD_BROWSER=1`) to [`deploy/install.sh`](../deploy/install.sh) to install the SHA-256-verified official `blood-browser` `v0.1.12` binary (overridable via `SMORTBOX_BLOOD_BROWSER_BINARY`), generate `SMORTBOX_BLOOD_BROWSER_TOKEN` in `/etc/smortbox/smortbox.env`, and enable the hardened systemd unit `smortbox-blood-browser.service` bound exclusively to `127.0.0.1:9223`.

---

## REST API Endpoints

### Serverless / Hybrid Pool Endpoints (`smortbox-cloud`)

| Method & Path | Purpose | Default Output |
|---|---|---|
| `GET /v1/browser/health` | Check Blood Browser gateway & pool readiness | JSON status |
| `POST /v1/browser/render` | Multi-output render (`outputs`: `markdown`, `html`, `text`, `screenshot`, `data`) in one page load | JSON object |
| `POST /v1/browser/markdown` | Render JS page and return clean LLM-ready Markdown | `text/markdown` or JSON |
| `POST /v1/browser/screenshot` | Capture PNG or JPEG screenshot (`width`, `height`, `full_page`, `selector`, `dark`, `format`) | Raw PNG/JPEG bytes (or JSON with `"json": true`) |
| `POST /v1/browser/html` | Post-JavaScript rendered DOM HTML | `text/html` or JSON |
| `POST /v1/browser/text` | Visible plain text after JavaScript | `text/plain` or JSON |
| `POST /v1/browser/links` | Resolved hyperlinks (`url`, `text`, `rel`, `internal`) | JSON array |
| `POST /v1/browser/metadata` | Title, meta tags, Open Graph & JSON-LD metadata | JSON object |
| `POST /v1/browser/tables` | Extracted HTML tables (`format: "json" \| "csv"`) | JSON or CSV |
| `POST /v1/browser/extract` | Structured JSON extraction from CSS `spec` | JSON object |
| `POST /v1/browser/evaluate` | Evaluate JavaScript `script` (+ optional `actions`) | JSON value |
| `POST /v1/browser/pdf` | Print page to PDF (`paper`, `landscape`) | Raw PDF bytes (or JSON with `"json": true`) |

Common POST JSON fields:
`url`, `html`, `sandbox_id`, `session`, `width`, `height`, `full_page`, `selector`, `script`, `spec`, `actions`, `outputs`, `wait_until` (`settled`, `load`, `domcontentloaded`, `networkidle`), `wait_for`, `timeout_ms`, `format`, `dark`, `paper`, `landscape`, `main_only`, `json` (boolean envelope toggle).

### Per-Sandbox Isolated Browser, Live CDP Discovery & WebSocket Tunnel Endpoints

| Method & Path | Purpose |
|---|---|
| `POST /v1/sandboxes/{id}/browser/start` | Start isolated Blood Browser daemon inside sandbox (`{"modes": ["http", "cdp"]}`) |
| `POST /v1/sandboxes/{id}/browser/stop` | Stop sandbox Blood Browser daemon |
| `GET /v1/sandboxes/{id}/browser/status` | Inspect sandbox Blood Browser status & active protocol modes |
| `POST /v1/sandboxes/{id}/browser/{op}` | Run any browser op (`render`, `markdown`, `screenshot`, `extract`, `evaluate`, `pdf`, ...) strictly inside sandbox `{id}` |
| `POST /v1/sandboxes/{id}/browser/cdp-token` | Mint short-lived Ed25519-signed `sbcdp_v1` CDP compatibility token (`{"ttl_seconds": 300}`) |
| `POST /v1/browser/cdp-token/verify` | Verify `sbcdp_v1` token signature, expiry, and optional `(expected_org_id, expected_sandbox_id, expected_node_id)` claims |
| `GET /v1/sandboxes/{id}/browser/cdp/json/version` | Live CDP version discovery bridged to guest port `9224` with rewritten `webSocketDebuggerUrl` (accepts `sbk_...` or `sbcdp_v1...`) |
| `GET /v1/sandboxes/{id}/browser/cdp/json/list` | Live CDP target list bridged to guest port `9224` with rewritten `webSocketDebuggerUrl` (accepts `sbk_...` or `sbcdp_v1...`) |
| `GET /v1/sandboxes/{id}/browser/cdp` *(WS Upgrade)* | Live RFC 6455 WebSocket CDP tunnel (`smortbox-cloud` → `smortbox-node` → guest vsock port `9224`); authenticates via `X-API-Key` / `Authorization: Bearer sbk_...` (`browser:write` or `machines:write`) or ephemeral `sbcdp_v1...` (`X-CDP-Token`, `Authorization: Bearer`, or `?token=`) |

### Native Coding Agent Tool in `smortbox-runner`

Coding agent threads in `smortbox-runner` can drive Blood Browser directly via `POST /v1/threads/{id}/browse` (routing through the thread's Cloud sandbox or a configured `--blood-browser-url` pool) or inline during prompt turns using the `BROWSE:` directive:

```text
BROWSE: markdown https://example.com
```

Non-`http(s)://` URLs (such as `file://`) are rejected with HTTP `400`, `evaluate` is blocked when `computer_access` is `off`, and every call records durable `tool.call` / `tool.result` journal events. See [docs/RUNNER.md](RUNNER.md) for full parameters.

---

## Security Model

1. **Org-Namespaced Sessions**: Any `session` name submitted to `/v1/browser/{op}` is strictly namespaced to the authenticated organization (`org_id`) by `smortbox-cloud`, preventing cross-tenant cookie jar or HTTP cache sharing.
2. **SSRF Protection**: `smortbox-cloud` validates target URLs before dispatching to the serverless Blood Browser pool, rejecting non-HTTP(S) schemes (`file://`, `gopher://`, etc.), loopback (`127.0.0.0/8`, `::1`), link-local / cloud metadata (`169.254.169.254`), and private RFC1918 / IPv6 ULA ranges. Inside a Firecracker sandbox, Linux network isolation prevents reaching the host or peer sandboxes regardless of DNS rebinding.
3. **Zero-Secret Outbound Proxy**: Never pass raw API keys or credentials into Blood Browser cookies or headers inside an untrusted browsing context. Store secrets in the host AES-256-GCM vault (`sbsec_...`) and let the Smortbox outbound proxy substitute them strictly for matching `allow_hosts` outside the microVM.
4. **Hardened Sidecar Deployment**: Never publish Blood Browser's port `9222` to the public internet. Keep `blood-browser` on a private Docker/loopback network behind `smortbox-cloud` with `user: 65534:65534`, `read_only: true`, `cap_drop: [ALL]`, `no-new-privileges:true`, `tmpfs: [/tmp]`, and `BLOOD_BROWSER_TOKEN` required on every request.
5. **Ephemeral Ed25519 CDP Tokens (`sbcdp_v1`)**: Like `sbssh_v1` SSH tokens, CDP tokens are short-lived (default 300 s, max 3600 s) and cryptographically bound to `(org_id, sandbox_id, node_id)`.

---

## Drop-In CDP Migration from Playwright & Puppeteer

Existing Playwright and Puppeteer scripts work without installing Chromium — mint an ephemeral `sbcdp_v1` token for a sandbox and change a single connection line:

```sh
npx smortbox@latest browser cdp sbx_12345 --ttl 300 --print-only
```

**Playwright (`playwright-core`, zero Chromium download):**

```js
import { chromium } from "playwright-core";
import { CloudClient } from "smortbox/platform";

const cloud = new CloudClient();
const { cdp_url } = await cloud.sandboxCdpToken("sbx_12345", { ttl_seconds: 300 });

const browser = await chromium.connectOverCDP(cdp_url);
const page = await browser.newPage();
await page.goto("https://example.com");
console.log(await page.title());
await page.screenshot({ path: "page.png" });
await browser.close();
```

**Puppeteer (`puppeteer-core`):**

```js
import puppeteer from "puppeteer-core";

const browser = await puppeteer.connect({ browserURL: cdp_url });
const page = await browser.newPage();
await page.goto("https://example.com");
await browser.close();
```

---

## SDK, CLI & 44-Tool Unified MCP Usage

### CLI (`npx smortbox@latest browser`)

```sh
# Check Blood Browser gateway health
npx smortbox@latest browser health

# Convert any JS-rendered page to clean LLM-ready Markdown
npx smortbox@latest browser markdown https://example.com --main-only

# Capture a full-page dark-mode PNG screenshot to disk
npx smortbox@latest browser screenshot https://example.com --full-page --dark --width 1280 --height 800 -o page.png

# Structured CSS JSON extraction
npx smortbox@latest browser extract https://example.com --spec '{"heading":"h1","about":"p"}'

# Evaluate JavaScript on rendered page
npx smortbox@latest browser eval https://example.com --script 'document.title'

# Multi-output render in one load (markdown + screenshot + data)
npx smortbox@latest browser render https://example.com --outputs markdown,screenshot,data --script 'document.links.length'

# Print page to PDF inside a specific isolated Firecracker sandbox
npx smortbox@latest browser pdf https://example.com --sandbox sbx_12345 -o page.pdf

# Mint ephemeral sbcdp_v1 CDP token for Playwright/Puppeteer
npx smortbox@latest browser cdp sbx_12345 --ttl 600 --print-only
```

### Python SDK (`sdk/python`)

```python
from smortbox import Smortbox
from smortbox.cloud import CloudClient

# Hybrid / serverless via CloudClient
cloud = CloudClient()
md = cloud.browser_markdown("https://example.com", main_only=True)
png_bytes = cloud.browser_screenshot("https://example.com", width=1280, height=720, full_page=True)
data = cloud.browser_extract({"title": "h1", "body": "p"}, url="https://example.com")
cdp = cloud.sandbox_cdp_token("sbx_12345", ttl_seconds=300)

# Isolated Firecracker microVM via Sandbox
with Smortbox().create(image="agent-browser") as sbx:
    sbx.browser_start(modes=["api", "cdp"])
    pdf_bytes = sbx.browser_pdf("https://example.com", paper="A4")
    result = sbx.browser_evaluate("document.title", url="https://example.com")
```

### TypeScript SDK (`sdk/typescript`)

```ts
import { CloudClient } from "smortbox/platform";

const cloud = new CloudClient();
const md = await cloud.browserMarkdown("https://example.com", { main_only: true });
const png: Uint8Array = await cloud.browserScreenshot("https://example.com", { full_page: true, dark: true });
const extracted = await cloud.browserExtract({ title: "h1" }, { url: "https://example.com" });
const token = await cloud.sandboxCdpToken("sbx_12345", { ttl_seconds: 300 });
```

### Unified 44-Tool Stdio MCP (`smortbox-mcp`)

`smortbox-mcp` exposes **44 tools** (23 Sandbox + 5 Cloud + 8 Runner + **8 Blood Browser** — plus `smortbox_runner_browse` for agent-thread browsing and `smortbox_cloud_create_template` for reusable `blood_browser: true` templates):

1. `smortbox_browser_render` — multi-output render (`markdown`, `html`, `text`, `screenshot`, `data`)
2. `smortbox_browser_markdown` — rendered page to clean LLM-ready Markdown
3. `smortbox_browser_screenshot` — PNG/JPEG screenshot (base64 + byte length)
4. `smortbox_browser_extract` — structured CSS JSON extraction
5. `smortbox_browser_evaluate` — JavaScript evaluation + optional page actions
6. `smortbox_browser_pdf` — print page to PDF (base64 + byte length)
7. `smortbox_browser_links` — extract resolved page links (`url`, `text`, `rel`, `internal`)
8. `smortbox_browser_cdp_token` — mint ephemeral `sbcdp_v1` CDP compatibility token for a sandbox

---

## Honest Caveats & Current Limitations

Blood Browser is fast, tiny, and already handles real-world scraping, screenshots, PDFs, Markdown extraction, and common Playwright/Puppeteer/Selenium flows — and we want to be transparent about what it does **not** do yet (see upstream `blood-browser/docs/SUPPORT.md`):

- **Not pixel-identical to Chrome.** Many complex web pages still differ from Chrome in layout or rendering detail.
- **Audio and video do not play.** Media is neither fetched nor decoded (`canPlayType` answers like Chrome so players render their cover UI, while `play()` rejects).
- **No stealth or anti-bot evasion.** Blood Browser identifies itself honestly; websites that actively block automated browsers will block Blood Browser too.
- **Pre-alpha & unaudited TLS.** Blood Browser is pre-alpha software and its custom TLS stack has not undergone an independent security audit. **Never trust it directly with sensitive secrets** — run untrusted web browsing inside a Smortbox Firecracker microVM and keep credentials isolated in Smortbox's host outbound proxy (`sbsec_...`).
- **Partial WebDriver & DevTools coverage.** Some upstream WebDriver conformance tests that Chrome passes still fail. DevTools traces emit fewer events than Chrome, JavaScript coverage is function-level (not block-level), and cross-site frame targets, WebRTC, WebTransport, and prerendering are not implemented.
- **Bounded software WebGL draws.** To prevent runaway pages from starving CPU, the software WebGL renderer caps individual draws at **1.2 seconds** (while context total draw time is under **2.4 seconds**), then **350 ms** per draw plus an instruction budget; truncated draws report `OUT_OF_MEMORY`.
- **Heavy single-page apps.** On lightweight and medium pages Blood Browser is 2–7× faster than Chromium, while on very heavy JS applications the speed gap narrows and Chrome can win on some sites.
