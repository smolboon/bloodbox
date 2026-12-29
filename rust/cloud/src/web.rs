//! Self-contained, CSP-safe interactive Web Console (`GET /`, `GET /app`) and
//! Human Agent Claim Approval UI (`GET /claim`, `GET /claim/{code}`) for Smortbox Cloud.
//!
//! Uses the Smortbox Obsidian design palette (`#090b0f` background, `#11151d` cards,
//! `#222b3a` borders, `#bfff00` Electric Lime primary accent, `#22d3ee` Cyan secondary accent)
//! with zero external CDN dependencies.

use axum::extract::rejection::{PathRejection, QueryRejection};
use axum::extract::{Path, Query};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;

const CSP_HEADER: &str = "default-src 'self'; style-src 'unsafe-inline'; script-src 'unsafe-inline'; img-src 'self' data:; connect-src 'self' ws: wss:; base-uri 'none'; frame-ancestors 'none'";

/// Query parameters accepted by `GET /claim`.
#[derive(Default, Deserialize)]
pub struct ClaimPageQuery {
    #[serde(default)]
    pub code: Option<String>,
}

/// Serves the full interactive Smortbox Cloud Console (`GET /` and `GET /app`).
pub async fn console_page() -> Response {
    html_response(CONSOLE_HTML.to_owned())
}

/// Serves the self-contained interactive Smortbox Cloud API Explorer (`GET /docs`).
pub async fn docs_page() -> Response {
    html_response(DOCS_HTML.to_owned())
}

/// Serves the Human Agent Self-Signup Approval UI (`GET /claim` and `GET /claim?code=XXXX-YYYY`).
pub async fn claim_page(query: Result<Query<ClaimPageQuery>, QueryRejection>) -> Response {
    let prefill = query
        .ok()
        .and_then(|Query(q)| q.code)
        .unwrap_or_default();
    html_response(render_claim_html(&prefill))
}

/// Serves the Human Agent Self-Signup Approval UI with a path code (`GET /claim/{code}`).
pub async fn claim_page_with_path(code: Result<Path<String>, PathRejection>) -> Response {
    let prefill = code.ok().map_or_default(|Path(c)| c);
    html_response(render_claim_html(&prefill))
}

fn html_response(body: String) -> Response {
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CONTENT_SECURITY_POLICY, CSP_HEADER),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::X_FRAME_OPTIONS, "DENY"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        body,
    )
        .into_response()
}

fn escape_html_attr(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.trim().chars().take(64) {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            other => out.push(other),
        }
    }
    out
}

fn render_claim_html(raw_code: &str) -> String {
    let escaped = escape_html_attr(raw_code);
    CLAIM_HTML_TEMPLATE.replace("{{PREFILL_CODE}}", &escaped)
}

const CLAIM_HTML_TEMPLATE: &str = r#"<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <title>Smortbox Cloud — Approve Agent Claim</title>
  <style>
    :root {
      --bg: #090b0f;
      --surface: #11151d;
      --surface-alt: #0d1118;
      --border: #222b3a;
      --lime: #bfff00;
      --lime-dim: rgba(191, 255, 0, 0.14);
      --cyan: #22d3ee;
      --cyan-dim: rgba(34, 211, 238, 0.14);
      --danger: #fb7185;
      --danger-dim: rgba(251, 113, 133, 0.14);
      --text: #f1f5f9;
      --muted: #94a3b8;
      --mono: ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace;
      --sans: -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, Inter, sans-serif;
    }
    * { box-sizing: border-box; }
    body {
      margin: 0;
      min-height: 100vh;
      background: radial-gradient(circle at top right, rgba(34, 211, 238, 0.08), transparent 45%),
                  radial-gradient(circle at top left, rgba(191, 255, 0, 0.06), transparent 40%),
                  var(--bg);
      color: var(--text);
      font-family: var(--sans);
      line-height: 1.5;
      padding: 24px 16px 48px;
    }
    a { color: var(--cyan); text-decoration: none; }
    a:hover { text-decoration: underline; }
    .wrap { max-width: 760px; margin: 0 auto; }
    .topbar {
      display: flex;
      align-items: center;
      justify-content: space-between;
      margin-bottom: 24px;
      gap: 12px;
      flex-wrap: wrap;
    }
    .brand {
      display: flex;
      align-items: center;
      gap: 10px;
      font-weight: 700;
      font-size: 18px;
      letter-spacing: -0.02em;
    }
    .brand-mark {
      width: 28px;
      height: 28px;
      border-radius: 7px;
      background: var(--lime);
      color: #090b0f;
      display: grid;
      place-items: center;
      font-family: var(--mono);
      font-weight: 800;
      font-size: 14px;
    }
    .badge {
      font-family: var(--mono);
      font-size: 11px;
      padding: 3px 8px;
      border-radius: 999px;
      border: 1px solid var(--border);
      background: var(--surface);
      color: var(--cyan);
    }
    .card {
      background: var(--surface);
      border: 1px solid var(--border);
      border-radius: 14px;
      padding: 24px;
      margin-bottom: 18px;
      box-shadow: 0 12px 32px rgba(0, 0, 0, 0.35);
    }
    h1 { margin: 0 0 6px; font-size: 22px; letter-spacing: -0.02em; }
    h2 { margin: 0 0 12px; font-size: 15px; color: var(--text); }
    .sub { color: var(--muted); font-size: 14px; margin: 0 0 20px; }
    label { display: block; font-size: 12px; color: var(--muted); margin-bottom: 6px; font-weight: 600; text-transform: uppercase; letter-spacing: 0.04em; }
    input[type="text"], input[type="email"], input[type="password"], select {
      width: 100%;
      padding: 10px 12px;
      border-radius: 8px;
      border: 1px solid var(--border);
      background: var(--surface-alt);
      color: var(--text);
      font-size: 14px;
      font-family: var(--mono);
      outline: none;
    }
    input:focus, select:focus { border-color: var(--cyan); }
    .code-input {
      font-size: 22px !important;
      letter-spacing: 0.16em;
      text-transform: uppercase;
      text-align: center;
      font-weight: 700;
      color: var(--lime) !important;
    }
    .row { display: grid; grid-template-columns: repeat(auto-fit, minmax(200px, 1fr)); gap: 12px; margin-bottom: 14px; }
    .field { margin-bottom: 16px; }
    .tabs { display: flex; gap: 8px; margin-bottom: 14px; }
    .tab-btn {
      background: var(--surface-alt);
      color: var(--muted);
      border: 1px solid var(--border);
      border-radius: 8px;
      padding: 8px 12px;
      font-size: 13px;
      font-weight: 600;
      cursor: pointer;
    }
    .tab-btn.active {
      border-color: var(--cyan);
      color: var(--cyan);
      background: var(--cyan-dim);
    }
    .scopes-grid {
      display: grid;
      grid-template-columns: repeat(auto-fill, minmax(175px, 1fr));
      gap: 8px;
      margin-top: 10px;
    }
    .scope-chip {
      display: flex;
      align-items: center;
      gap: 8px;
      padding: 8px 10px;
      border-radius: 8px;
      border: 1px solid var(--border);
      background: var(--surface-alt);
      font-family: var(--mono);
      font-size: 12px;
      cursor: pointer;
      user-select: none;
    }
    .scope-chip input { accent-color: var(--lime); }
    .scope-chip:hover { border-color: var(--cyan); }
    .actions {
      display: flex;
      gap: 12px;
      flex-wrap: wrap;
      margin-top: 20px;
    }
    .btn {
      border-radius: 9px;
      padding: 11px 18px;
      font-weight: 700;
      font-size: 14px;
      cursor: pointer;
      border: 1px solid transparent;
      transition: opacity 0.15s ease, transform 0.05s ease;
    }
    .btn:active { transform: translateY(1px); }
    .btn:disabled { opacity: 0.5; cursor: not-allowed; }
    .btn-primary { background: var(--lime); color: #090b0f; }
    .btn-secondary { background: var(--surface-alt); color: var(--cyan); border-color: var(--border); }
    .btn-danger { background: var(--danger-dim); color: var(--danger); border-color: rgba(251, 113, 133, 0.35); }
    .status-box {
      display: none;
      margin-top: 18px;
      padding: 16px;
      border-radius: 10px;
      border: 1px solid var(--border);
      font-size: 13px;
    }
    .status-box.ok { display: block; border-color: var(--lime); background: var(--lime-dim); }
    .status-box.denied { display: block; border-color: var(--cyan); background: var(--cyan-dim); }
    .status-box.err { display: block; border-color: var(--danger); background: var(--danger-dim); color: #fecdd3; }
    .mono { font-family: var(--mono); }
    .hidden { display: none; }
    .helper { font-size: 12px; color: var(--muted); margin-top: 6px; }
    .toggle-row {
      display: flex;
      align-items: center;
      justify-content: space-between;
      gap: 12px;
      flex-wrap: wrap;
      margin-bottom: 8px;
    }
    .inline-check {
      display: inline-flex;
      align-items: center;
      gap: 8px;
      font-size: 13px;
      color: var(--text);
      text-transform: none;
      letter-spacing: 0;
      cursor: pointer;
      margin: 0;
    }
    .inline-check input { accent-color: var(--cyan); }
    pre.result-pre {
      margin: 10px 0 0;
      padding: 12px;
      border-radius: 8px;
      background: #090b0f;
      border: 1px solid var(--border);
      overflow-x: auto;
      font-family: var(--mono);
      font-size: 12px;
      color: var(--text);
    }
  </style>
</head>
<body>
  <div class="wrap">
    <div class="topbar">
      <div class="brand">
        <span class="brand-mark">SB</span>
        <span>Smortbox Cloud</span>
        <span class="badge">AGENT CLAIM</span>
      </div>
      <div>
        <a href="/app">Open Cloud Console &rarr;</a>
      </div>
    </div>

    <div class="card">
      <h1>Approve Agent Access Request</h1>
      <p class="sub">
        An autonomous agent initiated zero-touch self-signup and gave you a one-time claim code.
        Review its scopes, authenticate with your organization admin key (or create a new org), and approve or deny access.
      </p>

      <div class="field">
        <label for="claim-code">Agent Claim Code</label>
        <input id="claim-code" class="code-input" type="text" placeholder="XXXX-YYYY" value="{{PREFILL_CODE}}" autocomplete="off" spellcheck="false">
      </div>

      <div class="field">
        <label>Approver Organization Credentials</label>
        <div class="tabs">
          <button type="button" id="tab-existing" class="tab-btn active" onclick="setAuthTab('existing')">Use Existing sbk_... Key</button>
          <button type="button" id="tab-signup" class="tab-btn" onclick="setAuthTab('signup')">Create Fresh Organization</button>
        </div>

        <div id="pane-existing">
          <input id="admin-key" type="password" placeholder="sbk_..." autocomplete="off">
          <div class="helper">Requires an org API key with <span class="mono">agents:approve</span> (or wildcard <span class="mono">*</span>).</div>
        </div>

        <div id="pane-signup" class="hidden">
          <div class="row">
            <div>
              <label for="su-email">Email</label>
              <input id="su-email" type="email" placeholder="you@company.dev">
            </div>
            <div>
              <label for="su-name">Your Name</label>
              <input id="su-name" type="text" placeholder="Ada Lovelace">
            </div>
          </div>
          <div class="row">
            <div>
              <label for="su-slug">Org Slug (optional)</label>
              <input id="su-slug" type="text" placeholder="acme-sandboxes">
            </div>
            <div>
              <label for="su-plan">Plan Tier</label>
              <select id="su-plan">
                <option value="free">Free ($5 credits)</option>
                <option value="pro" selected>Pro ($30 credits)</option>
                <option value="builder">Builder ($110 credits + GPU)</option>
                <option value="team">Team ($350 credits + GPU)</option>
              </select>
            </div>
          </div>
          <button type="button" class="btn btn-secondary" id="btn-create-org" onclick="createFreshOrg()">Create Org &amp; Populate Key</button>
          <div id="signup-msg" class="helper"></div>
        </div>
      </div>

      <div class="field">
        <div class="toggle-row">
          <label style="margin:0;">Granted Scopes</label>
          <label class="inline-check">
            <input type="checkbox" id="narrow-scopes" checked onchange="toggleScopeGrid()">
            <span>Explicitly select narrowed scopes</span>
          </label>
        </div>
        <div id="scopes-grid" class="scopes-grid">
          <label class="scope-chip"><input type="checkbox" name="scope" value="machines:read" checked> machines:read</label>
          <label class="scope-chip"><input type="checkbox" name="scope" value="machines:write" checked> machines:write</label>
          <label class="scope-chip"><input type="checkbox" name="scope" value="machines:delete"> machines:delete</label>
          <label class="scope-chip"><input type="checkbox" name="scope" value="sandboxes:write" checked> sandboxes:write</label>
          <label class="scope-chip"><input type="checkbox" name="scope" value="browser:read" checked> browser:read</label>
          <label class="scope-chip"><input type="checkbox" name="scope" value="browser:write"> browser:write</label>
          <label class="scope-chip"><input type="checkbox" name="scope" value="billing:read" checked> billing:read</label>
          <label class="scope-chip"><input type="checkbox" name="scope" value="billing:write"> billing:write</label>
          <label class="scope-chip"><input type="checkbox" name="scope" value="secrets:read"> secrets:read</label>
          <label class="scope-chip"><input type="checkbox" name="scope" value="secrets:write"> secrets:write</label>
          <label class="scope-chip"><input type="checkbox" name="scope" value="keys:read"> keys:read</label>
          <label class="scope-chip"><input type="checkbox" name="scope" value="keys:write"> keys:write</label>
          <label class="scope-chip"><input type="checkbox" name="scope" value="nodes:read"> nodes:read</label>
          <label class="scope-chip"><input type="checkbox" name="scope" value="webhooks:read"> webhooks:read</label>
          <label class="scope-chip"><input type="checkbox" name="scope" value="webhooks:write"> webhooks:write</label>
          <label class="scope-chip"><input type="checkbox" name="scope" value="audit:read"> audit:read</label>
          <label class="scope-chip"><input type="checkbox" name="scope" value="orgs:read"> orgs:read</label>
        </div>
        <div class="helper">Uncheck "Explicitly select narrowed scopes" to grant the exact scopes the agent requested.</div>
      </div>

      <div class="actions">
        <button type="button" class="btn btn-primary" id="btn-approve" onclick="submitClaim('approve')">Approve Agent</button>
        <button type="button" class="btn btn-danger" id="btn-deny" onclick="submitClaim('deny')">Deny</button>
      </div>

      <div id="status-box" class="status-box" role="status" aria-live="polite"></div>
    </div>
  </div>

  <script>
    const KEY_STORAGE = 'smortbox_cloud_api_key';

    function esc(s) {
      return String(s ?? '').replace(/[&<>"']/g, c => ({
        '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;'
      }[c]));
    }

    (function init() {
      const saved = sessionStorage.getItem(KEY_STORAGE);
      if (saved) {
        document.getElementById('admin-key').value = saved;
      }
      const codeEl = document.getElementById('claim-code');
      if (!codeEl.value) {
        const params = new URLSearchParams(window.location.search);
        const qCode = params.get('code');
        if (qCode) codeEl.value = qCode.trim().toUpperCase();
      }
    })();

    function setAuthTab(tab) {
      const existing = tab === 'existing';
      document.getElementById('tab-existing').classList.toggle('active', existing);
      document.getElementById('tab-signup').classList.toggle('active', !existing);
      document.getElementById('pane-existing').classList.toggle('hidden', !existing);
      document.getElementById('pane-signup').classList.toggle('hidden', existing);
    }

    function toggleScopeGrid() {
      const enabled = document.getElementById('narrow-scopes').checked;
      document.getElementById('scopes-grid').style.opacity = enabled ? '1' : '0.45';
      document.querySelectorAll('input[name="scope"]').forEach(el => { el.disabled = !enabled; });
    }

    async function createFreshOrg() {
      const email = document.getElementById('su-email').value.trim();
      const name = document.getElementById('su-name').value.trim();
      const orgSlug = document.getElementById('su-slug').value.trim();
      const plan = document.getElementById('su-plan').value;
      const msg = document.getElementById('signup-msg');
      if (!email || !name) {
        msg.textContent = 'Email and name are required.';
        msg.style.color = 'var(--danger)';
        return;
      }
      const payload = { email, name, plan };
      if (orgSlug) payload.org_slug = orgSlug;
      try {
        const res = await fetch('/v1/auth/signup', {
          method: 'POST',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify(payload),
        });
        const data = await res.json();
        if (!res.ok) {
          msg.textContent = (data.error && data.error.message) || 'Signup failed';
          msg.style.color = 'var(--danger)';
          return;
        }
        document.getElementById('admin-key').value = data.api_key;
        sessionStorage.setItem(KEY_STORAGE, data.api_key);
        msg.innerHTML = 'Created org <span class="mono">' + esc(data.org.slug) + '</span>. Admin key saved and pre-filled.';
        msg.style.color = 'var(--lime)';
        setAuthTab('existing');
      } catch (err) {
        msg.textContent = 'Network error: ' + err.message;
        msg.style.color = 'var(--danger)';
      }
    }

    async function submitClaim(decision) {
      const code = document.getElementById('claim-code').value.trim().toUpperCase();
      const apiKey = document.getElementById('admin-key').value.trim();
      const box = document.getElementById('status-box');
      if (!code) {
        box.className = 'status-box err';
        box.textContent = 'Enter a claim code (XXXX-YYYY) first.';
        return;
      }
      if (!apiKey) {
        box.className = 'status-box err';
        box.textContent = 'Provide an sbk_... org admin API key (or create a fresh org above).';
        return;
      }
      sessionStorage.setItem(KEY_STORAGE, apiKey);

      const payload = { code, decision };
      if (decision === 'approve' && document.getElementById('narrow-scopes').checked) {
        const scopes = Array.from(document.querySelectorAll('input[name="scope"]:checked')).map(el => el.value);
        if (scopes.length === 0) {
          box.className = 'status-box err';
          box.textContent = 'Select at least one scope to grant, or uncheck narrowed scopes.';
          return;
        }
        payload.scopes = scopes;
      }

      document.getElementById('btn-approve').disabled = true;
      document.getElementById('btn-deny').disabled = true;
      try {
        const res = await fetch('/v1/agent-auth/claim', {
          method: 'POST',
          headers: {
            'Content-Type': 'application/json',
            'X-API-Key': apiKey,
          },
          body: JSON.stringify(payload),
        });
        const data = await res.json();
        if (!res.ok) {
          box.className = 'status-box err';
          const codeStr = data.error ? data.error.code : res.status;
          const errMsg = data.error ? data.error.message : 'Request failed';
          box.innerHTML = '<strong>Error (' + esc(codeStr) + '):</strong> ' + esc(errMsg);
          return;
        }
        if (data.status === 'approved') {
          box.className = 'status-box ok';
          box.innerHTML = '<strong>Agent Approved!</strong> Agent <span class="mono">' + esc(data.agent_name) +
            '</span> can now retrieve its one-time scoped API key via <span class="mono">GET /v1/agent-auth/poll</span>.' +
            '<pre class="result-pre">' + esc(JSON.stringify(data, null, 2)) + '</pre>';
        } else {
          box.className = 'status-box denied';
          box.innerHTML = '<strong>Claim Denied.</strong> Agent <span class="mono">' + esc(data.agent_name) +
            '</span> was not issued credentials.' +
            '<pre class="result-pre">' + esc(JSON.stringify(data, null, 2)) + '</pre>';
        }
      } catch (err) {
        box.className = 'status-box err';
        box.textContent = 'Network error: ' + err.message;
      } finally {
        document.getElementById('btn-approve').disabled = false;
        document.getElementById('btn-deny').disabled = false;
      }
    }
  </script>
</body>
</html>
"#;

const CONSOLE_HTML: &str = r#"<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <title>Smortbox Cloud Console</title>
  <style>
    :root {
      --bg: #090b0f;
      --surface: #11151d;
      --surface-alt: #0d1118;
      --border: #222b3a;
      --lime: #bfff00;
      --lime-dim: rgba(191, 255, 0, 0.13);
      --cyan: #22d3ee;
      --cyan-dim: rgba(34, 211, 238, 0.13);
      --amber: #f59e0b;
      --danger: #fb7185;
      --danger-dim: rgba(251, 113, 133, 0.13);
      --text: #f1f5f9;
      --muted: #94a3b8;
      --mono: ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace;
      --sans: -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, Inter, sans-serif;
    }
    * { box-sizing: border-box; }
    body {
      margin: 0;
      min-height: 100vh;
      background: var(--bg);
      color: var(--text);
      font-family: var(--sans);
      line-height: 1.45;
    }
    a { color: var(--cyan); text-decoration: none; }
    a:hover { text-decoration: underline; }
    .header {
      position: sticky;
      top: 0;
      z-index: 20;
      background: rgba(9, 11, 15, 0.92);
      backdrop-filter: blur(8px);
      border-bottom: 1px solid var(--border);
      padding: 12px 20px;
      display: flex;
      align-items: center;
      justify-content: space-between;
      gap: 14px;
      flex-wrap: wrap;
    }
    .brand {
      display: flex;
      align-items: center;
      gap: 10px;
      font-weight: 800;
      font-size: 16px;
      letter-spacing: -0.02em;
    }
    .brand-mark {
      width: 28px;
      height: 28px;
      border-radius: 7px;
      background: var(--lime);
      color: #090b0f;
      display: grid;
      place-items: center;
      font-family: var(--mono);
      font-weight: 900;
      font-size: 13px;
    }
    .header-meta {
      display: flex;
      align-items: center;
      gap: 10px;
      flex-wrap: wrap;
      font-size: 13px;
    }
    .pill {
      display: inline-flex;
      align-items: center;
      gap: 6px;
      font-family: var(--mono);
      font-size: 11px;
      padding: 3px 9px;
      border-radius: 999px;
      border: 1px solid var(--border);
      background: var(--surface);
      color: var(--muted);
    }
    .pill.lime { color: var(--lime); border-color: rgba(191, 255, 0, 0.35); background: var(--lime-dim); }
    .pill.cyan { color: var(--cyan); border-color: rgba(34, 211, 238, 0.35); background: var(--cyan-dim); }
    .pill.danger { color: var(--danger); border-color: rgba(251, 113, 133, 0.35); background: var(--danger-dim); }
    .container { max-width: 1220px; margin: 0 auto; padding: 20px; }
    .card {
      background: var(--surface);
      border: 1px solid var(--border);
      border-radius: 12px;
      padding: 18px;
      margin-bottom: 16px;
    }
    .auth-shell { max-width: 560px; margin: 48px auto; }
    h1 { margin: 0 0 8px; font-size: 22px; }
    h2 { margin: 0 0 12px; font-size: 16px; display: flex; align-items: center; justify-content: space-between; gap: 10px; }
    h3 { margin: 0 0 10px; font-size: 14px; color: var(--cyan); }
    .muted { color: var(--muted); font-size: 13px; }
    .mono { font-family: var(--mono); }
    .hidden { display: none !important; }
    label {
      display: block;
      font-size: 11px;
      font-weight: 700;
      text-transform: uppercase;
      letter-spacing: 0.05em;
      color: var(--muted);
      margin-bottom: 5px;
    }
    input[type="text"], input[type="email"], input[type="password"], input[type="number"], select, textarea {
      width: 100%;
      padding: 9px 11px;
      border-radius: 8px;
      border: 1px solid var(--border);
      background: var(--surface-alt);
      color: var(--text);
      font-size: 13px;
      font-family: var(--mono);
      outline: none;
    }
    input:focus, select:focus, textarea:focus { border-color: var(--cyan); }
    .grid { display: grid; gap: 12px; }
    .grid-2 { grid-template-columns: repeat(auto-fit, minmax(220px, 1fr)); }
    .grid-3 { grid-template-columns: repeat(auto-fit, minmax(170px, 1fr)); }
    .grid-4 { grid-template-columns: repeat(auto-fit, minmax(150px, 1fr)); }
    .stat-card {
      background: var(--surface-alt);
      border: 1px solid var(--border);
      border-radius: 10px;
      padding: 14px;
    }
    .stat-label { font-size: 11px; color: var(--muted); text-transform: uppercase; letter-spacing: 0.05em; }
    .stat-value { font-size: 22px; font-weight: 800; font-family: var(--mono); margin-top: 4px; color: var(--lime); }
    .stat-sub { font-size: 12px; color: var(--cyan); margin-top: 2px; font-family: var(--mono); }
    .nav {
      display: flex;
      gap: 6px;
      flex-wrap: wrap;
      margin-bottom: 18px;
      border-bottom: 1px solid var(--border);
      padding-bottom: 12px;
    }
    .nav-btn {
      background: var(--surface);
      color: var(--muted);
      border: 1px solid var(--border);
      border-radius: 8px;
      padding: 8px 14px;
      font-size: 13px;
      font-weight: 600;
      cursor: pointer;
    }
    .nav-btn.active {
      background: var(--lime-dim);
      border-color: var(--lime);
      color: var(--lime);
    }
    .btn {
      border-radius: 8px;
      padding: 8px 14px;
      font-size: 13px;
      font-weight: 700;
      cursor: pointer;
      border: 1px solid transparent;
      display: inline-flex;
      align-items: center;
      gap: 6px;
    }
    .btn-sm { padding: 5px 9px; font-size: 12px; border-radius: 6px; }
    .btn-primary { background: var(--lime); color: #090b0f; }
    .btn-cyan { background: var(--cyan-dim); color: var(--cyan); border-color: rgba(34, 211, 238, 0.35); }
    .btn-ghost { background: var(--surface-alt); color: var(--text); border-color: var(--border); }
    .btn-danger { background: var(--danger-dim); color: var(--danger); border-color: rgba(251, 113, 133, 0.35); }
    .btn:disabled { opacity: 0.5; cursor: not-allowed; }
    .btn-group { display: flex; gap: 6px; flex-wrap: wrap; align-items: center; }
    table { width: 100%; border-collapse: collapse; font-size: 13px; }
    th, td { text-align: left; padding: 9px 10px; border-bottom: 1px solid var(--border); vertical-align: top; }
    th { font-size: 11px; text-transform: uppercase; letter-spacing: 0.05em; color: var(--muted); }
    .table-wrap { overflow-x: auto; }
    .bar { height: 7px; border-radius: 999px; background: #1e2636; overflow: hidden; margin-top: 4px; }
    .bar-fill { height: 100%; background: linear-gradient(90deg, var(--cyan), var(--lime)); }
    .banner {
      padding: 12px 14px;
      border-radius: 10px;
      margin-bottom: 14px;
      border: 1px solid var(--border);
      font-size: 13px;
    }
    .banner.ok { background: var(--lime-dim); border-color: var(--lime); color: var(--text); }
    .banner.info { background: var(--cyan-dim); border-color: var(--cyan); color: var(--text); }
    .banner.err { background: var(--danger-dim); border-color: var(--danger); color: #fecdd3; }
    pre.codebox {
      margin: 8px 0 0;
      padding: 12px;
      border-radius: 8px;
      background: #090b0f;
      border: 1px solid var(--border);
      font-family: var(--mono);
      font-size: 12px;
      overflow-x: auto;
      white-space: pre-wrap;
      word-break: break-all;
    }
    .scope-list { display: flex; flex-wrap: wrap; gap: 6px; margin-top: 4px; }
    .scope-opt {
      display: inline-flex;
      align-items: center;
      gap: 6px;
      padding: 5px 8px;
      border: 1px solid var(--border);
      border-radius: 6px;
      background: var(--surface-alt);
      font-family: var(--mono);
      font-size: 11px;
      cursor: pointer;
    }
    .scope-opt input { accent-color: var(--lime); }
    .activity-card {
      background: linear-gradient(90deg, rgba(191, 255, 0, 0.06), rgba(34, 211, 238, 0.05)), var(--surface);
      border: 1px solid var(--border);
      border-radius: 12px;
      padding: 12px 16px;
      margin-bottom: 16px;
    }
    .activity-head {
      display: flex;
      align-items: center;
      justify-content: space-between;
      gap: 10px;
      flex-wrap: wrap;
      margin-bottom: 8px;
    }
    .activity-list {
      display: flex;
      flex-direction: column;
      gap: 5px;
      max-height: 132px;
      overflow-y: auto;
      font-family: var(--mono);
      font-size: 12px;
    }
    .activity-item {
      display: flex;
      align-items: center;
      gap: 8px;
      padding: 5px 8px;
      border-radius: 7px;
      background: var(--surface-alt);
      border: 1px solid var(--border);
    }
    .term-drawer {
      position: fixed;
      right: 20px;
      bottom: 20px;
      width: min(680px, calc(100vw - 40px));
      z-index: 40;
      background: var(--surface);
      border: 1px solid var(--lime);
      border-radius: 12px;
      padding: 14px;
      box-shadow: 0 18px 48px rgba(0, 0, 0, 0.65);
    }
    .term-screen {
      height: 240px;
      overflow-y: auto;
      margin: 8px 0 10px;
      padding: 10px 12px;
      border-radius: 8px;
      background: #05070b;
      border: 1px solid var(--border);
      color: var(--lime);
      font-family: var(--mono);
      font-size: 12px;
      white-space: pre-wrap;
      word-break: break-word;
    }
  </style>
</head>
<body>
  <header class="header">
    <div class="brand">
      <span class="brand-mark">SB</span>
      <span>Smortbox Cloud</span>
      <span class="pill lime">CONSOLE</span>
    </div>
    <div class="header-meta">
      <span id="hdr-org" class="pill cyan hidden"></span>
      <span id="hdr-balance" class="pill lime hidden"></span>
      <a href="/docs" class="pill">API Docs</a>
      <a href="/claim" class="pill">Approve Agent</a>
      <a href="/llms.txt" class="pill">llms.txt</a>
      <button id="btn-refresh" type="button" class="btn btn-sm btn-ghost hidden" onclick="refreshAll()">Refresh</button>
      <button id="btn-signout" type="button" class="btn btn-sm btn-danger hidden" onclick="signOut()">Sign Out</button>
    </div>
  </header>

  <main class="container">
    <div id="global-banner" class="banner hidden" role="status"></div>

    <!-- Auth Gate -->
    <section id="auth-view" class="auth-shell">
      <div class="card">
        <h1>Smortbox Cloud Control Plane</h1>
        <p class="muted">Sign in with your <span class="mono">sbk_...</span> API key (kept only in <span class="mono">sessionStorage</span>) or create a new organization.</p>

        <div class="btn-group" style="margin: 14px 0 16px;">
          <button type="button" id="auth-tab-signin" class="nav-btn active" onclick="setAuthMode('signin')">Sign In with API Key</button>
          <button type="button" id="auth-tab-signup" class="nav-btn" onclick="setAuthMode('signup')">Sign Up New Org</button>
        </div>

        <form id="form-signin" onsubmit="handleSignIn(event)">
          <div style="margin-bottom: 14px;">
            <label for="signin-key">API Key</label>
            <input id="signin-key" type="password" placeholder="sbk_..." required autocomplete="off">
          </div>
          <button type="submit" class="btn btn-primary">Connect to Console</button>
        </form>

        <form id="form-signup" class="hidden" onsubmit="handleSignUp(event)">
          <div class="grid grid-2" style="margin-bottom: 12px;">
            <div>
              <label for="signup-email">Email</label>
              <input id="signup-email" type="email" placeholder="founder@acme.dev" required>
            </div>
            <div>
              <label for="signup-name">Full Name</label>
              <input id="signup-name" type="text" placeholder="Ada Lovelace" required>
            </div>
          </div>
          <div class="grid grid-2" style="margin-bottom: 14px;">
            <div>
              <label for="signup-slug">Org Slug (optional)</label>
              <input id="signup-slug" type="text" placeholder="acme-cloud">
            </div>
            <div>
              <label for="signup-plan">Plan Tier</label>
              <select id="signup-plan">
                <option value="free">Free ($5 included)</option>
                <option value="pro" selected>Pro ($30 included)</option>
                <option value="builder">Builder ($110 included + GPU)</option>
                <option value="team">Team ($350 included + GPU)</option>
              </select>
            </div>
          </div>
          <button type="submit" class="btn btn-primary">Create Organization &amp; Sign In</button>
        </form>
      </div>
    </section>

    <!-- Main Console -->
    <section id="console-view" class="hidden">
      <div id="secret-reveal-banner" class="banner ok hidden"></div>

      <!-- Live Activity Stream Ticker (SSE /v1/events) -->
      <section id="activity-stream-card" class="activity-card" aria-label="Live Activity Stream">
        <div class="activity-head">
          <div class="btn-group">
            <strong style="font-size:13px; letter-spacing:0.03em; text-transform:uppercase;">Live Activity Stream</strong>
            <span id="sse-status-pill" class="pill cyan">connecting...</span>
          </div>
          <div class="btn-group">
            <input id="sse-kind-filter" type="text" placeholder="Filter kind (e.g. sandbox., template.)" style="width:220px; padding:5px 9px; font-size:12px;">
            <button type="button" class="btn btn-sm btn-ghost" onclick="connectEventStream()">Reconnect</button>
          </div>
        </div>
        <div id="activity-feed" class="activity-list">
          <div class="muted">Listening for org-scoped events on /v1/events...</div>
        </div>
      </section>

      <nav class="nav" aria-label="Console Panels">
        <button type="button" class="nav-btn active" data-panel="sandboxes" onclick="showPanel('sandboxes')">Sandboxes</button>
        <button type="button" class="nav-btn" data-panel="browser" onclick="showPanel('browser')">Browser</button>
        <button type="button" class="nav-btn" data-panel="nodes" onclick="showPanel('nodes')">Fleet Nodes</button>
        <button type="button" class="nav-btn" data-panel="keys" onclick="showPanel('keys')">API Keys</button>
        <button type="button" class="nav-btn" data-panel="secrets" onclick="showPanel('secrets')">Org Secrets Vault</button>
        <button type="button" class="nav-btn" data-panel="billing" onclick="showPanel('billing')">Billing &amp; Credits</button>
        <button type="button" class="nav-btn" data-panel="webhooks" onclick="showPanel('webhooks')">Webhooks &amp; Audit Logs</button>
      </nav>

      <!-- Panel: Sandboxes -->
      <section id="panel-sandboxes" class="panel">
        <div class="card">
          <h2>Launch MicroVM Sandbox</h2>
          <form onsubmit="createSandbox(event)">
            <div class="grid grid-4" style="margin-bottom: 12px;">
              <div>
                <label for="sbx-name">Name</label>
                <input id="sbx-name" type="text" placeholder="agent-worker-1">
              </div>
              <div>
                <label for="sbx-region">Region (optional)</label>
                <input id="sbx-region" type="text" placeholder="us-east-1">
              </div>
              <div>
                <label for="sbx-cpus">vCPUs</label>
                <input id="sbx-cpus" type="number" min="1" max="64" value="1">
              </div>
              <div>
                <label for="sbx-mem">Memory (MiB)</label>
                <input id="sbx-mem" type="number" min="128" max="262144" value="512">
              </div>
            </div>
            <div class="grid grid-3" style="margin-bottom: 12px;">
              <div>
                <label for="sbx-disk">Disk (GB)</label>
                <input id="sbx-disk" type="number" min="1" max="1000" value="4">
              </div>
              <div>
                <label for="sbx-snap">Snapshot ID (optional)</label>
                <input id="sbx-snap" type="text" placeholder="snap-base">
              </div>
              <div>
                <label for="sbx-template">Template (optional)</label>
                <select id="sbx-template">
                  <option value="">(None — custom specs)</option>
                </select>
              </div>
            </div>
            <div style="display:flex; justify-content:flex-end;">
              <button type="submit" class="btn btn-primary">Create Sandbox</button>
            </div>
          </form>
        </div>

        <div class="card" id="templates-card">
          <h2>
            <span>Templates</span>
            <button type="button" class="btn btn-sm btn-ghost" onclick="loadTemplates()">Reload</button>
          </h2>
          <form onsubmit="createTemplate(event)" style="margin-bottom: 14px;">
            <div class="grid grid-4" style="margin-bottom: 10px;">
              <div>
                <label for="tpl-name">Template Name</label>
                <input id="tpl-name" type="text" placeholder="python-ml" required>
              </div>
              <div>
                <label for="tpl-image">Image (optional)</label>
                <input id="tpl-image" type="text" placeholder="ubuntu-24.04">
              </div>
              <div>
                <label for="tpl-cpus">vCPUs</label>
                <input id="tpl-cpus" type="number" min="1" max="64" value="2">
              </div>
              <div>
                <label for="tpl-mem">Memory (MiB)</label>
                <input id="tpl-mem" type="number" min="128" max="262144" value="1024">
              </div>
            </div>
            <div class="grid grid-4" style="margin-bottom: 10px;">
              <div>
                <label for="tpl-disk">Disk (MiB)</label>
                <input id="tpl-disk" type="number" min="256" max="1048576" value="4096">
              </div>
              <div>
                <label for="tpl-desc">Description</label>
                <input id="tpl-desc" type="text" placeholder="Reusable agent dev template">
              </div>
              <div style="display:flex; align-items:center; gap:12px; padding-top:18px;">
                <label class="scope-opt"><input id="tpl-internet" type="checkbox" checked> internet</label>
                <label class="scope-opt"><input id="tpl-browser" type="checkbox"> blood_browser</label>
              </div>
              <div style="display:flex; align-items:flex-end;">
                <button type="submit" class="btn btn-cyan" style="width:100%; justify-content:center;">Create Template</button>
              </div>
            </div>
          </form>
          <div class="table-wrap">
            <table>
              <thead>
                <tr>
                  <th>Template</th>
                  <th>Image &amp; Spec</th>
                  <th>Flags</th>
                  <th>Actions</th>
                </tr>
              </thead>
              <tbody id="templates-tbody">
                <tr><td colspan="4" class="muted">Loading templates...</td></tr>
              </tbody>
            </table>
          </div>
        </div>

        <div class="card">
          <h2>
            <span>Sandboxes</span>
            <button type="button" class="btn btn-sm btn-ghost" onclick="loadSandboxes()">Reload</button>
          </h2>
          <div class="table-wrap">
            <table>
              <thead>
                <tr>
                  <th>Sandbox</th>
                  <th>State</th>
                  <th>Placement</th>
                  <th>Resources</th>
                  <th>Actions</th>
                </tr>
              </thead>
              <tbody id="sandboxes-tbody">
                <tr><td colspan="5" class="muted">Loading sandboxes...</td></tr>
              </tbody>
            </table>
          </div>
        </div>

        <div id="sbx-tool-card" class="card hidden">
          <h2 id="sbx-tool-title">Sandbox Output</h2>
          <div id="sbx-tool-body"></div>
        </div>
      </section>

      <!-- Panel: Blood Browser Playground -->
      <section id="panel-browser" class="panel hidden">
        <div class="card">
          <h2>
            <span>Blood Browser Playground <span class="pill cyan" style="margin-left:8px;">26 MB Native Engine · Zero Chromium</span></span>
            <span id="brw-health-pill" class="pill">checking...</span>
          </h2>
          <p class="muted" style="margin:0 0 14px;">
            Run serverless or per-sandbox Firecracker browser jobs via <span class="mono">POST /v1/browser/{op}</span> with tenant-isolated sessions, SSRF protection, and microdollar metering.
          </p>
          <form onsubmit="runBrowserJob(event)">
            <div class="grid grid-3" style="margin-bottom: 12px;">
              <div>
                <label for="brw-op">Operation</label>
                <select id="brw-op">
                  <option value="markdown" selected>markdown — Clean LLM Markdown</option>
                  <option value="screenshot">screenshot — Inline PNG Preview</option>
                  <option value="extract">extract — CSS Selector JSON</option>
                  <option value="html">html — Rendered DOM HTML</option>
                  <option value="links">links — Extracted Links</option>
                  <option value="pdf">pdf — Native PDF Render</option>
                  <option value="evaluate">evaluate — Execute JS (browser:write)</option>
                  <option value="render">render — Full Page Render</option>
                  <option value="text">text — Plain Text</option>
                  <option value="metadata">metadata — Page Metadata</option>
                  <option value="tables">tables — Structured Tables</option>
                </select>
              </div>
              <div style="grid-column: span 2;">
                <label for="brw-url">Target URL (http:// or https://)</label>
                <input id="brw-url" type="text" placeholder="https://example.com" value="https://example.com">
              </div>
            </div>

            <div style="margin-bottom: 12px;">
              <label for="brw-html">Raw HTML Snippet (optional — overrides or supplements URL)</label>
              <textarea id="brw-html" rows="3" placeholder="<h1>Hello Blood Browser</h1><p>Zero Chromium, native speed.</p>"></textarea>
            </div>

            <div class="grid grid-2" style="margin-bottom: 12px;">
              <div>
                <label for="brw-extract">CSS Extraction JSON (optional, for extract)</label>
                <textarea id="brw-extract" rows="2" placeholder='{"title": "h1", "links": "a@href"}'></textarea>
              </div>
              <div>
                <label for="brw-script">JS Expression / Script (optional, for evaluate / actions)</label>
                <textarea id="brw-script" rows="2" placeholder="document.title"></textarea>
              </div>
            </div>

            <div class="grid grid-3" style="margin-bottom: 12px;">
              <div>
                <label for="brw-session">Session Name (optional, tenant-isolated)</label>
                <input id="brw-session" type="text" placeholder="agent-session-1">
              </div>
              <div>
                <label for="brw-sandbox-id">Target sandbox_id (optional — isolated microVM)</label>
                <input id="brw-sandbox-id" type="text" placeholder="sbx_... (blank = shared pool)">
              </div>
              <div style="display:flex; align-items:flex-end;">
                <button type="submit" id="btn-run-browser" class="btn btn-primary" style="width:100%; justify-content:center;">Run Blood Browser</button>
              </div>
            </div>
          </form>
        </div>

        <div id="brw-result-card" class="card hidden">
          <h2>
            <span id="brw-result-title">Blood Browser Output</span>
            <span class="btn-group">
              <span id="brw-engine-pill" class="pill cyan hidden">blood-browser</span>
              <span id="brw-elapsed" class="pill lime">0 ms</span>
            </span>
          </h2>
          <div id="brw-img-wrap" class="hidden" style="margin-bottom: 12px;">
            <img id="brw-img-preview" alt="Blood Browser screenshot preview" style="max-width: 100%; border-radius: 8px; border: 1px solid var(--border); display: block;">
          </div>
          <pre id="brw-output" class="codebox">Ready.</pre>
        </div>
      </section>

      <!-- Panel: Fleet Nodes -->
      <section id="panel-nodes" class="panel hidden">
        <div class="card">
          <h2>
            <span>Fleet Compute Nodes</span>
            <button type="button" class="btn btn-sm btn-ghost" onclick="loadNodes()">Reload</button>
          </h2>
          <div class="table-wrap">
            <table>
              <thead>
                <tr>
                  <th>Node</th>
                  <th>Region</th>
                  <th>Status</th>
                  <th>CPU Utilization</th>
                  <th>RAM Utilization</th>
                  <th>Cached Snapshots</th>
                </tr>
              </thead>
              <tbody id="nodes-tbody">
                <tr><td colspan="6" class="muted">Loading fleet nodes...</td></tr>
              </tbody>
            </table>
          </div>
        </div>

        <div class="card">
          <h2>Fleet Snapshot Inventory</h2>
          <div class="table-wrap">
            <table>
              <thead>
                <tr>
                  <th>Snapshot ID</th>
                  <th>Nodes</th>
                  <th>Regions</th>
                </tr>
              </thead>
              <tbody id="snapshots-tbody">
                <tr><td colspan="3" class="muted">Loading snapshots...</td></tr>
              </tbody>
            </table>
          </div>
        </div>
      </section>

      <!-- Panel: API Keys -->
      <section id="panel-keys" class="panel hidden">
        <div class="card">
          <h2>Mint Scoped API Key</h2>
          <form onsubmit="createApiKey(event)">
            <div class="grid grid-2" style="margin-bottom: 10px;">
              <div>
                <label for="key-name">Key Name</label>
                <input id="key-name" type="text" placeholder="ci-runner" required>
              </div>
              <div>
                <label for="key-ttl">Expires In Seconds (optional)</label>
                <input id="key-ttl" type="number" min="60" placeholder="86400">
              </div>
            </div>
            <label>Scopes</label>
            <div class="scope-list" style="margin-bottom: 12px;">
              <label class="scope-opt"><input type="checkbox" name="key-scope" value="machines:read" checked> machines:read</label>
              <label class="scope-opt"><input type="checkbox" name="key-scope" value="machines:write" checked> machines:write</label>
              <label class="scope-opt"><input type="checkbox" name="key-scope" value="machines:delete"> machines:delete</label>
              <label class="scope-opt"><input type="checkbox" name="key-scope" value="sandboxes:write"> sandboxes:write</label>
              <label class="scope-opt"><input type="checkbox" name="key-scope" value="browser:read" checked> browser:read</label>
              <label class="scope-opt"><input type="checkbox" name="key-scope" value="browser:write"> browser:write</label>
              <label class="scope-opt"><input type="checkbox" name="key-scope" value="billing:read"> billing:read</label>
              <label class="scope-opt"><input type="checkbox" name="key-scope" value="billing:write"> billing:write</label>
              <label class="scope-opt"><input type="checkbox" name="key-scope" value="secrets:read"> secrets:read</label>
              <label class="scope-opt"><input type="checkbox" name="key-scope" value="secrets:write"> secrets:write</label>
              <label class="scope-opt"><input type="checkbox" name="key-scope" value="keys:read"> keys:read</label>
              <label class="scope-opt"><input type="checkbox" name="key-scope" value="keys:write"> keys:write</label>
              <label class="scope-opt"><input type="checkbox" name="key-scope" value="nodes:read"> nodes:read</label>
              <label class="scope-opt"><input type="checkbox" name="key-scope" value="webhooks:read"> webhooks:read</label>
              <label class="scope-opt"><input type="checkbox" name="key-scope" value="webhooks:write"> webhooks:write</label>
              <label class="scope-opt"><input type="checkbox" name="key-scope" value="audit:read"> audit:read</label>
              <label class="scope-opt"><input type="checkbox" name="key-scope" value="agents:approve"> agents:approve</label>
              <label class="scope-opt"><input type="checkbox" name="key-scope" value="*"> * (admin)</label>
            </div>
            <button type="submit" class="btn btn-primary">Mint sbk_... Key</button>
          </form>
        </div>

        <div class="card">
          <h2>
            <span>Organization API Keys</span>
            <button type="button" class="btn btn-sm btn-ghost" onclick="loadKeys()">Reload</button>
          </h2>
          <div class="table-wrap">
            <table>
              <thead>
                <tr>
                  <th>Name / Prefix</th>
                  <th>Scopes</th>
                  <th>Status</th>
                  <th>Created / Last Used</th>
                  <th>Action</th>
                </tr>
              </thead>
              <tbody id="keys-tbody">
                <tr><td colspan="5" class="muted">Loading keys...</td></tr>
              </tbody>
            </table>
          </div>
        </div>
      </section>

      <!-- Panel: Org Secrets Vault -->
      <section id="panel-secrets" class="panel hidden">
        <div class="card">
          <h2>Store Host-Bound Encrypted Secret (AES-256-GCM)</h2>
          <form onsubmit="createSecret(event)">
            <div class="grid grid-3" style="margin-bottom: 12px;">
              <div>
                <label for="sec-name">Secret Name</label>
                <input id="sec-name" type="text" placeholder="OPENAI_API_KEY" required>
              </div>
              <div>
                <label for="sec-value">Secret Value (encrypted at rest)</label>
                <input id="sec-value" type="password" placeholder="sk-..." required>
              </div>
              <div>
                <label for="sec-hosts">Allowed Hosts (comma-separated)</label>
                <input id="sec-hosts" type="text" placeholder="api.openai.com, *.openai.com" required>
              </div>
            </div>
            <button type="submit" class="btn btn-primary">Encrypt &amp; Mint sbsec_... Placeholder</button>
          </form>
        </div>

        <div class="card">
          <h2>
            <span>Organization Secrets Vault</span>
            <button type="button" class="btn btn-sm btn-ghost" onclick="loadSecrets()">Reload</button>
          </h2>
          <div class="table-wrap">
            <table>
              <thead>
                <tr>
                  <th>Name</th>
                  <th>Zero-Secret Placeholder</th>
                  <th>Allowed Hosts</th>
                  <th>Updated</th>
                  <th>Action</th>
                </tr>
              </thead>
              <tbody id="secrets-tbody">
                <tr><td colspan="5" class="muted">Loading secrets...</td></tr>
              </tbody>
            </table>
          </div>
        </div>
      </section>

      <!-- Panel: Billing & Credits -->
      <section id="panel-billing" class="panel hidden">
        <div class="grid grid-4" style="margin-bottom: 16px;" id="billing-stats"></div>

        <div class="card">
          <h2>
            <span>Add Prepaid Credits</span>
            <button type="button" id="btn-export-usage-csv" class="btn btn-sm btn-cyan" onclick="exportUsageCsv()">Export Usage CSV</button>
          </h2>
          <form onsubmit="addCredits(event)">
            <div class="grid grid-3">
              <div>
                <label for="cred-usd">Amount (USD)</label>
                <input id="cred-usd" type="number" step="0.01" min="0.01" value="25.00" required>
              </div>
              <div>
                <label for="cred-desc">Description</label>
                <input id="cred-desc" type="text" placeholder="Manual credit top-up">
              </div>
              <div style="display:flex; align-items:flex-end;">
                <button type="submit" class="btn btn-primary" style="width:100%; justify-content:center;">Add Credits</button>
              </div>
            </div>
          </form>
        </div>

        <div class="grid grid-2">
          <div class="card">
            <h2>Recent Credit Ledger</h2>
            <div class="table-wrap">
              <table>
                <thead><tr><th>Kind</th><th>Delta (USD)</th><th>Description</th><th>Time</th></tr></thead>
                <tbody id="ledger-tbody"><tr><td colspan="4" class="muted">Loading...</td></tr></tbody>
              </table>
            </div>
          </div>
          <div class="card">
            <h2>Recent Metered Usage</h2>
            <div class="table-wrap">
              <table>
                <thead><tr><th>Sandbox</th><th>Duration</th><th>Cost (USD)</th><th>Recorded</th></tr></thead>
                <tbody id="usage-tbody"><tr><td colspan="4" class="muted">Loading...</td></tr></tbody>
              </table>
            </div>
          </div>
        </div>
      </section>

      <!-- Panel: Webhooks & Audit Logs -->
      <section id="panel-webhooks" class="panel hidden">
        <div class="card">
          <h2>Register Signed Webhook Endpoint</h2>
          <form onsubmit="createWebhook(event)">
            <div class="grid grid-2" style="margin-bottom: 12px;">
              <div>
                <label for="wh-url">Endpoint URL</label>
                <input id="wh-url" type="text" placeholder="https://hooks.example.com/smortbox" required>
              </div>
              <div>
                <label for="wh-events">Events (comma-separated)</label>
                <input id="wh-events" type="text" value="sandbox.created, sandbox.deleted, sandbox.forked" required>
              </div>
            </div>
            <button type="submit" class="btn btn-primary">Create Webhook</button>
          </form>
        </div>

        <div class="card">
          <h2>
            <span>Configured Webhooks</span>
            <button type="button" class="btn btn-sm btn-ghost" onclick="loadWebhooks()">Reload</button>
          </h2>
          <div class="table-wrap">
            <table>
              <thead><tr><th>URL</th><th>Subscribed Events</th><th>Created</th><th>Actions</th></tr></thead>
              <tbody id="webhooks-tbody"><tr><td colspan="4" class="muted">Loading webhooks...</td></tr></tbody>
            </table>
          </div>
          <div id="deliveries-box" class="hidden" style="margin-top: 16px;">
            <h3 id="deliveries-title">Delivery Receipts</h3>
            <div class="table-wrap">
              <table>
                <thead><tr><th>Event</th><th>HTTP Status</th><th>Attempt</th><th>Result</th><th>Time</th></tr></thead>
                <tbody id="deliveries-tbody"></tbody>
              </table>
            </div>
          </div>
        </div>

        <div class="card">
          <h2>
            <span>Immutable Audit Trail</span>
            <div class="btn-group">
              <input id="audit-filter" type="text" placeholder="Filter action (e.g. sandbox.created)" style="width:240px;">
              <button type="button" class="btn btn-sm btn-cyan" onclick="loadAuditLogs()">Filter</button>
            </div>
          </h2>
          <div class="table-wrap">
            <table>
              <thead><tr><th>Action</th><th>Actor</th><th>Target</th><th>Metadata</th><th>Timestamp</th></tr></thead>
              <tbody id="audit-tbody"><tr><td colspan="5" class="muted">Loading audit logs...</td></tr></tbody>
            </table>
          </div>
        </div>
      </section>

      <!-- WebSocket Terminal Drawer (/v1/sandboxes/{id}/terminal) -->
      <aside id="terminal-drawer" class="term-drawer hidden" aria-label="WebSocket Terminal">
        <div class="activity-head" style="margin-bottom:6px;">
          <div class="btn-group">
            <strong id="term-title" style="font-size:13px;">WebSocket Terminal</strong>
            <span id="term-status" class="pill">disconnected</span>
          </div>
          <div class="btn-group">
            <button type="button" class="btn btn-sm btn-ghost" onclick="disconnectTerminal()">Disconnect</button>
            <button type="button" class="btn btn-sm btn-danger" onclick="closeTerminal()">Close</button>
          </div>
        </div>
        <pre id="term-output" class="term-screen">Select a sandbox and click Terminal to connect via WebSocket.</pre>
        <form onsubmit="sendTerminalInput(event)" class="btn-group">
          <input id="term-input" type="text" placeholder="Type command and press Enter..." style="flex:1;" autocomplete="off">
          <button type="submit" class="btn btn-sm btn-primary">Send</button>
        </form>
      </aside>
    </section>
  </main>

  <script>
    const KEY_STORAGE = 'smortbox_cloud_api_key';
    const state = {
      apiKey: '',
      orgId: '',
      orgSlug: '',
      activePanel: 'sandboxes',
      sseAbort: null,
      eventSource: null,
      activityItems: [],
      termWs: null,
      termSandboxId: '',
    };

    function esc(s) {
      return String(s ?? '').replace(/[&<>"']/g, c => ({
        '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;'
      }[c]));
    }

    function showBanner(kind, html) {
      const el = document.getElementById('global-banner');
      el.className = 'banner ' + kind;
      el.innerHTML = html;
      el.classList.remove('hidden');
    }

    function clearBanner() {
      document.getElementById('global-banner').classList.add('hidden');
    }

    function showReveal(title, secret) {
      const el = document.getElementById('secret-reveal-banner');
      el.innerHTML = '<strong>' + esc(title) + '</strong> (shown once — copy now): ' +
        '<span class="mono" style="color:var(--lime);">' + esc(secret) + '</span> ' +
        '<button type="button" class="btn btn-sm btn-ghost" onclick="copyText(\'' + esc(secret) + '\')">Copy</button>';
      el.classList.remove('hidden');
    }

    async function copyText(text) {
      try { await navigator.clipboard.writeText(text); showBanner('info', 'Copied to clipboard.'); }
      catch (_) { showBanner('info', 'Copy manually: <span class="mono">' + esc(text) + '</span>'); }
    }

    async function api(method, path, body, extraHeaders) {
      const headers = Object.assign({}, extraHeaders || {});
      if (state.apiKey) headers['X-API-Key'] = state.apiKey;
      const opts = { method, headers };
      if (body !== undefined && body !== null) {
        headers['Content-Type'] = 'application/json';
        opts.body = JSON.stringify(body);
      }
      const res = await fetch(path, opts);
      const text = await res.text();
      let data = null;
      if (text) {
        try { data = JSON.parse(text); } catch (_) { data = text; }
      }
      if (!res.ok) {
        const msg = (data && data.error && (data.error.code + ': ' + data.error.message)) || ('HTTP ' + res.status);
        throw new Error(msg);
      }
      return data;
    }

    function setAuthMode(mode) {
      const isIn = mode === 'signin';
      document.getElementById('auth-tab-signin').classList.toggle('active', isIn);
      document.getElementById('auth-tab-signup').classList.toggle('active', !isIn);
      document.getElementById('form-signin').classList.toggle('hidden', !isIn);
      document.getElementById('form-signup').classList.toggle('hidden', isIn);
    }

    async function handleSignIn(e) {
      e.preventDefault();
      clearBanner();
      const key = document.getElementById('signin-key').value.trim();
      if (!key) return;
      await enterConsole(key);
    }

    async function handleSignUp(e) {
      e.preventDefault();
      clearBanner();
      const email = document.getElementById('signup-email').value.trim();
      const name = document.getElementById('signup-name').value.trim();
      const slug = document.getElementById('signup-slug').value.trim();
      const plan = document.getElementById('signup-plan').value;
      const payload = { email, name, plan };
      if (slug) payload.org_slug = slug;
      try {
        const created = await api('POST', '/v1/auth/signup', payload);
        showReveal('New Organization Admin API Key', created.api_key);
        await enterConsole(created.api_key);
      } catch (err) {
        showBanner('err', esc(err.message));
      }
    }

    async function enterConsole(key) {
      state.apiKey = key;
      sessionStorage.setItem(KEY_STORAGE, key);
      try {
        let orgId = '';
        let orgSlug = '';
        try {
          const usage = await api('GET', '/v1/usage');
          orgId = usage.org_id || '';
          document.getElementById('hdr-balance').textContent = '$' + Number(usage.credit_balance_usd || 0).toFixed(2) + ' · ' + String(usage.plan || '').toUpperCase();
          document.getElementById('hdr-balance').classList.remove('hidden');
        } catch (_) {}
        try {
          const orgs = await api('GET', '/v1/orgs');
          if (orgs && Array.isArray(orgs.orgs) && orgs.orgs.length > 0) {
            const match = orgs.orgs.find(o => o.id === orgId) || orgs.orgs[0];
            orgId = match.id;
            orgSlug = match.slug;
          }
        } catch (_) {}
        if (!orgId) {
          // Verify key is valid even if key only has machines:read
          await api('GET', '/v1/sandboxes');
        }
        state.orgId = orgId;
        state.orgSlug = orgSlug || orgId;
        if (state.orgSlug) {
          document.getElementById('hdr-org').textContent = state.orgSlug;
          document.getElementById('hdr-org').classList.remove('hidden');
        }
        document.getElementById('auth-view').classList.add('hidden');
        document.getElementById('console-view').classList.remove('hidden');
        document.getElementById('btn-refresh').classList.remove('hidden');
        document.getElementById('btn-signout').classList.remove('hidden');
        await refreshAll();
        connectEventStream();
      } catch (err) {
        state.apiKey = '';
        sessionStorage.removeItem(KEY_STORAGE);
        showBanner('err', 'Authentication failed: ' + esc(err.message));
      }
    }

    function signOut() {
      disconnectEventStream();
      closeTerminal();
      state.apiKey = '';
      state.orgId = '';
      state.orgSlug = '';
      state.activityItems = [];
      sessionStorage.removeItem(KEY_STORAGE);
      document.getElementById('console-view').classList.add('hidden');
      document.getElementById('auth-view').classList.remove('hidden');
      document.getElementById('hdr-org').classList.add('hidden');
      document.getElementById('hdr-balance').classList.add('hidden');
      document.getElementById('btn-refresh').classList.add('hidden');
      document.getElementById('btn-signout').classList.add('hidden');
      document.getElementById('secret-reveal-banner').classList.add('hidden');
      clearBanner();
    }

    function showPanel(name) {
      state.activePanel = name;
      document.querySelectorAll('.nav-btn[data-panel]').forEach(b => {
        b.classList.toggle('active', b.getAttribute('data-panel') === name);
      });
      document.querySelectorAll('.panel').forEach(p => {
        p.classList.toggle('hidden', p.id !== 'panel-' + name);
      });
      refreshPanel(name);
    }

    async function refreshPanel(name) {
      if (name === 'sandboxes') { await loadSandboxes(); await loadTemplates(); }
      if (name === 'browser') await loadBrowserHealth();
      if (name === 'nodes') await loadNodes();
      if (name === 'keys') await loadKeys();
      if (name === 'secrets') await loadSecrets();
      if (name === 'billing') await loadBilling();
      if (name === 'webhooks') { await loadWebhooks(); await loadAuditLogs(); }
    }

    async function refreshAll() {
      await Promise.allSettled([
        loadSandboxes(),
        loadTemplates(),
        loadBrowserHealth(),
        loadNodes(),
        loadKeys(),
        loadSecrets(),
        loadBilling(),
        loadWebhooks(),
        loadAuditLogs(),
      ]);
    }

    // --- Live Activity Stream (SSE /v1/events) ---
    function disconnectEventStream() {
      if (state.sseAbort) {
        try { state.sseAbort.abort(); } catch (_) {}
        state.sseAbort = null;
      }
      if (state.eventSource) {
        try { state.eventSource.close(); } catch (_) {}
        state.eventSource = null;
      }
    }

    function renderActivityFeed() {
      const feed = document.getElementById('activity-feed');
      if (!feed) return;
      if (state.activityItems.length === 0) {
        feed.innerHTML = '<div class="muted">Listening for org-scoped events on /v1/events...</div>';
        return;
      }
      feed.innerHTML = state.activityItems.map(item =>
        '<div class="activity-item">' +
          '<span class="pill lime">' + esc(item.event) + '</span>' +
          '<span>' + esc(item.resource_id || 'org') + '</span>' +
          '<span class="muted" style="margin-left:auto;">' + esc(item.timestamp || '') + '</span>' +
        '</div>'
      ).join('');
    }

    function pushActivityEvent(ev) {
      state.activityItems.unshift(ev);
      if (state.activityItems.length > 25) state.activityItems.length = 25;
      renderActivityFeed();
    }

    async function connectEventStream() {
      disconnectEventStream();
      if (!state.apiKey) return;
      const pill = document.getElementById('sse-status-pill');
      const kind = (document.getElementById('sse-kind-filter') && document.getElementById('sse-kind-filter').value || '').trim();
      const qs = kind ? ('?kind=' + encodeURIComponent(kind)) : '';
      const controller = new AbortController();
      state.sseAbort = controller;
      if (pill) { pill.className = 'pill cyan'; pill.textContent = 'connecting...'; }

      try {
        const res = await fetch('/v1/events' + qs, {
          headers: { 'X-API-Key': state.apiKey, 'Accept': 'text/event-stream' },
          signal: controller.signal,
        });
        if (!res.ok || !res.body) {
          if (pill) { pill.className = 'pill danger'; pill.textContent = 'SSE HTTP ' + res.status; }
          return;
        }
        if (pill) { pill.className = 'pill lime'; pill.textContent = 'LIVE SSE'; }
        const reader = res.body.getReader();
        const decoder = new TextDecoder();
        let buffer = '';
        while (true) {
          const chunk = await reader.read();
          if (chunk.done) break;
          buffer += decoder.decode(chunk.value, { stream: true });
          let idx;
          while ((idx = buffer.indexOf('\n\n')) !== -1) {
            const rawBlock = buffer.slice(0, idx);
            buffer = buffer.slice(idx + 2);
            const lines = rawBlock.split('\n');
            let evType = '';
            let dataLine = '';
            for (const line of lines) {
              if (line.startsWith('event:')) evType = line.slice(6).trim();
              else if (line.startsWith('data:')) dataLine += line.slice(5).trim();
            }
            if (dataLine) {
              try {
                const parsed = JSON.parse(dataLine);
                pushActivityEvent(parsed);
              } catch (_) {
                pushActivityEvent({ event: evType || 'event', resource_id: dataLine, timestamp: '' });
              }
            }
          }
        }
      } catch (err) {
        if (controller.signal.aborted) return;
        if (pill) { pill.className = 'pill danger'; pill.textContent = 'disconnected'; }
      }
    }

    // --- Blood Browser Playground ---
    async function loadBrowserHealth() {
      const pill = document.getElementById('brw-health-pill');
      if (!pill) return;
      try {
        const res = await api('GET', '/v1/browser/health');
        const mode = (res && res.mode) || 'unknown';
        pill.className = 'pill ' + (res && res.ok ? 'lime' : 'danger');
        pill.textContent = (res && res.engine ? res.engine : 'blood-browser') + ' · ' + mode;
      } catch (err) {
        pill.className = 'pill danger';
        pill.textContent = err.message;
      }
    }

    function arrayBufferToBase64(buf) {
      const bytes = new Uint8Array(buf);
      let binary = '';
      const chunk = 0x8000;
      for (let i = 0; i < bytes.length; i += chunk) {
        binary += String.fromCharCode.apply(null, bytes.subarray(i, i + chunk));
      }
      return btoa(binary);
    }

    async function runBrowserJob(e) {
      e.preventDefault();
      clearBanner();
      const op = document.getElementById('brw-op').value;
      const url = document.getElementById('brw-url').value.trim();
      const html = document.getElementById('brw-html').value.trim();
      const extractRaw = document.getElementById('brw-extract').value.trim();
      const script = document.getElementById('brw-script').value.trim();
      const session = document.getElementById('brw-session').value.trim();
      const sandboxId = document.getElementById('brw-sandbox-id').value.trim();

      const payload = {};
      if (url) payload.url = url;
      if (html) payload.html = html;
      if (session) payload.session = session;
      if (sandboxId) payload.sandbox_id = sandboxId;
      if (extractRaw) {
        try {
          const parsed = JSON.parse(extractRaw);
          payload.selectors = parsed;
          payload.schema = parsed;
        } catch (err) {
          showBanner('err', 'CSS Extraction JSON is invalid: ' + esc(err.message));
          return;
        }
      }
      if (script) {
        payload.script = script;
        if (op === 'evaluate') payload.expression = script;
      }

      const btn = document.getElementById('btn-run-browser');
      const card = document.getElementById('brw-result-card');
      const titleEl = document.getElementById('brw-result-title');
      const engineEl = document.getElementById('brw-engine-pill');
      const elapsedEl = document.getElementById('brw-elapsed');
      const imgWrap = document.getElementById('brw-img-wrap');
      const imgEl = document.getElementById('brw-img-preview');
      const outEl = document.getElementById('brw-output');

      btn.disabled = true;
      card.classList.remove('hidden');
      imgWrap.classList.add('hidden');
      titleEl.textContent = 'Running /v1/browser/' + op + '...';
      outEl.textContent = 'Executing Blood Browser job...';

      const started = performance.now();
      try {
        const headers = { 'Content-Type': 'application/json' };
        if (state.apiKey) headers['X-API-Key'] = state.apiKey;
        const res = await fetch('/v1/browser/' + encodeURIComponent(op), {
          method: 'POST',
          headers,
          body: JSON.stringify(payload),
        });
        const elapsedMs = Math.max(1, Math.round(performance.now() - started));
        elapsedEl.textContent = elapsedMs + ' ms';
        const engine = res.headers.get('X-Smortbox-Engine');
        if (engine) {
          engineEl.textContent = engine;
          engineEl.classList.remove('hidden');
        }
        const ct = (res.headers.get('Content-Type') || '').toLowerCase();
        titleEl.textContent = 'POST /v1/browser/' + op + ' (' + res.status + ')';

        if (ct.startsWith('image/')) {
          const buf = await res.arrayBuffer();
          const b64 = arrayBufferToBase64(buf);
          imgEl.src = 'data:' + ct.split(';')[0] + ';base64,' + b64;
          imgWrap.classList.remove('hidden');
          outEl.textContent = 'Captured ' + ct + ' (' + buf.byteLength + ' bytes) in ' + elapsedMs + ' ms.';
        } else if (ct.startsWith('application/pdf')) {
          const buf = await res.arrayBuffer();
          outEl.textContent = 'Rendered PDF (' + buf.byteLength + ' bytes) in ' + elapsedMs + ' ms.';
        } else {
          const text = await res.text();
          let parsed = null;
          try { parsed = JSON.parse(text); } catch (_) {}
          if (!res.ok) {
            const msg = (parsed && parsed.error && (parsed.error.code + ': ' + parsed.error.message)) || ('HTTP ' + res.status);
            showBanner('err', esc(msg));
            outEl.textContent = parsed ? JSON.stringify(parsed, null, 2) : text;
          } else if (parsed && typeof parsed === 'object') {
            const imgB64 = parsed.image_base64 || parsed.screenshot_base64 || parsed.png_base64 || (op === 'screenshot' && typeof parsed.data === 'string' ? parsed.data : null);
            if (imgB64) {
              imgEl.src = imgB64.startsWith('data:') ? imgB64 : ('data:image/png;base64,' + imgB64);
              imgWrap.classList.remove('hidden');
            }
            if (op === 'markdown' && typeof parsed.markdown === 'string') {
              outEl.textContent = parsed.markdown;
            } else {
              outEl.textContent = JSON.stringify(parsed, null, 2);
            }
          } else {
            outEl.textContent = text || '(empty response)';
          }
        }
        loadBilling();
      } catch (err) {
        const elapsedMs = Math.max(1, Math.round(performance.now() - started));
        elapsedEl.textContent = elapsedMs + ' ms';
        showBanner('err', esc(err.message));
        outEl.textContent = 'Error: ' + err.message;
      } finally {
        btn.disabled = false;
      }
    }

    // --- Sandboxes ---
    async function loadSandboxes() {
      const tbody = document.getElementById('sandboxes-tbody');
      try {
        const data = await api('GET', '/v1/sandboxes');
        const list = (data && data.sandboxes) || [];
        if (list.length === 0) {
          tbody.innerHTML = '<tr><td colspan="5" class="muted">No active sandboxes yet. Launch one above.</td></tr>';
          return;
        }
        tbody.innerHTML = list.map(s => {
          const pillCls = s.state === 'running' ? 'lime' : (s.state === 'paused' ? 'cyan' : 'danger');
          const toggleBtn = s.state === 'paused'
            ? '<button type="button" class="btn btn-sm btn-cyan" onclick="sandboxAction(\'' + esc(s.id) + '\',\'resume\')">Resume</button>'
            : '<button type="button" class="btn btn-sm btn-ghost" onclick="sandboxAction(\'' + esc(s.id) + '\',\'pause\')">Pause</button>';
          return '<tr>' +
            '<td><strong>' + esc(s.name) + '</strong><div class="mono muted">' + esc(s.id) + '</div></td>' +
            '<td><span class="pill ' + pillCls + '">' + esc(s.state) + '</span></td>' +
            '<td class="mono">' + esc(s.node_id) + '<div class="muted">' + esc(s.region) + '</div></td>' +
            '<td class="mono">' + esc(s.cpus) + ' vCPU · ' + esc(s.memory_mb) + ' MiB · ' + esc(s.disk_gb) + ' GB</td>' +
            '<td><div class="btn-group">' +
              '<button type="button" class="btn btn-sm btn-cyan" onclick="openExec(\'' + esc(s.id) + '\')">Exec</button>' +
              '<button type="button" class="btn btn-sm btn-cyan" onclick="openTerminal(\'' + esc(s.id) + '\')">Terminal</button>' +
              toggleBtn +
              '<button type="button" class="btn btn-sm btn-ghost" onclick="sandboxAction(\'' + esc(s.id) + '\',\'fork\')">Fork</button>' +
              '<button type="button" class="btn btn-sm btn-ghost" onclick="mintSsh(\'' + esc(s.id) + '\')">SSH</button>' +
              '<button type="button" class="btn btn-sm btn-danger" onclick="deleteSandbox(\'' + esc(s.id) + '\')">Delete</button>' +
            '</div></td></tr>';
        }).join('');
      } catch (err) {
        tbody.innerHTML = '<tr><td colspan="5" class="muted">' + esc(err.message) + '</td></tr>';
      }
    }

    async function createSandbox(e) {
      e.preventDefault();
      clearBanner();
      const tplId = (document.getElementById('sbx-template') && document.getElementById('sbx-template').value || '').trim();
      const payload = {};
      if (tplId) {
        payload.template_id = tplId;
      } else {
        payload.cpus = Number(document.getElementById('sbx-cpus').value || 1);
        payload.memory_mb = Number(document.getElementById('sbx-mem').value || 512);
        payload.disk_gb = Number(document.getElementById('sbx-disk').value || 4);
      }
      const name = document.getElementById('sbx-name').value.trim();
      const region = document.getElementById('sbx-region').value.trim();
      const snap = document.getElementById('sbx-snap').value.trim();
      if (name) payload.name = name;
      if (region) payload.region = region;
      if (snap) payload.snapshot = snap;
      try {
        const res = await api('POST', '/v1/sandboxes', payload);
        showBanner('ok', 'Sandbox created: <span class="mono">' + esc(res.id || res.sandbox_id) + '</span> on <span class="mono">' + esc(res.node_id) + '</span>');
        await loadSandboxes();
      } catch (err) {
        showBanner('err', esc(err.message));
      }
    }

    // --- Per-Org Sandbox Templates (/v1/templates) ---
    async function loadTemplates() {
      const tbody = document.getElementById('templates-tbody');
      const sel = document.getElementById('sbx-template');
      if (!tbody) return;
      try {
        const data = await api('GET', '/v1/templates');
        const list = (data && data.templates) || [];
        if (sel) {
          const prev = sel.value;
          sel.innerHTML = '<option value="">(None — custom specs)</option>' +
            list.map(t => '<option value="' + esc(t.id) + '">' + esc(t.name) + ' (' + esc(t.cpus) + 'c / ' + esc(t.memory_mb) + 'M)</option>').join('');
          sel.value = prev;
        }
        if (list.length === 0) {
          tbody.innerHTML = '<tr><td colspan="4" class="muted">No reusable templates yet. Create one above.</td></tr>';
          return;
        }
        tbody.innerHTML = list.map(t =>
          '<tr>' +
            '<td><strong>' + esc(t.name) + '</strong><div class="mono muted">' + esc(t.id) + (t.description ? ' · ' + esc(t.description) : '') + '</div></td>' +
            '<td class="mono">' + esc(t.image || 'default') + '<div class="muted">' + esc(t.cpus) + ' vCPU · ' + esc(t.memory_mb) + ' MiB · ' + esc(t.disk_mb) + ' MiB disk</div></td>' +
            '<td>' +
              '<span class="pill ' + (t.internet ? 'lime' : 'danger') + '">' + (t.internet ? 'internet' : 'offline') + '</span> ' +
              (t.blood_browser ? '<span class="pill cyan">blood-browser</span>' : '') +
            '</td>' +
            '<td><div class="btn-group">' +
              '<button type="button" class="btn btn-sm btn-primary" onclick="launchFromTemplate(\'' + esc(t.id) + '\')">Quick Launch</button>' +
              '<button type="button" class="btn btn-sm btn-danger" onclick="deleteTemplate(\'' + esc(t.id) + '\')">Delete</button>' +
            '</div></td></tr>'
        ).join('');
      } catch (err) {
        tbody.innerHTML = '<tr><td colspan="4" class="muted">' + esc(err.message) + '</td></tr>';
      }
    }

    async function createTemplate(e) {
      e.preventDefault();
      clearBanner();
      const payload = {
        name: document.getElementById('tpl-name').value.trim(),
        description: document.getElementById('tpl-desc').value.trim(),
        cpus: Number(document.getElementById('tpl-cpus').value || 1),
        memory_mb: Number(document.getElementById('tpl-mem').value || 512),
        disk_mb: Number(document.getElementById('tpl-disk').value || 4096),
        internet: Boolean(document.getElementById('tpl-internet').checked),
        blood_browser: Boolean(document.getElementById('tpl-browser').checked),
      };
      const image = document.getElementById('tpl-image').value.trim();
      if (image) payload.image = image;
      try {
        const created = await api('POST', '/v1/templates', payload);
        document.getElementById('tpl-name').value = '';
        showBanner('ok', 'Template created: <span class="mono">' + esc(created.name) + '</span> (' + esc(created.id) + ')');
        await loadTemplates();
      } catch (err) {
        showBanner('err', esc(err.message));
      }
    }

    async function launchFromTemplate(templateId) {
      clearBanner();
      try {
        const res = await api('POST', '/v1/sandboxes', { template_id: templateId });
        showBanner('ok', 'Launched sandbox <span class="mono">' + esc(res.id || res.sandbox_id) + '</span> from template <span class="mono">' + esc(templateId) + '</span>');
        await loadSandboxes();
      } catch (err) {
        showBanner('err', esc(err.message));
      }
    }

    async function deleteTemplate(templateId) {
      clearBanner();
      try {
        await api('DELETE', '/v1/templates/' + encodeURIComponent(templateId));
        showBanner('ok', 'Deleted template <span class="mono">' + esc(templateId) + '</span>.');
        await loadTemplates();
      } catch (err) {
        showBanner('err', esc(err.message));
      }
    }

    // --- WebSocket Terminal Drawer (/v1/sandboxes/{id}/terminal) ---
    function disconnectTerminal() {
      if (state.termWs) {
        try { state.termWs.close(); } catch (_) {}
        state.termWs = null;
      }
      const st = document.getElementById('term-status');
      if (st) { st.className = 'pill'; st.textContent = 'disconnected'; }
    }

    function closeTerminal() {
      disconnectTerminal();
      const drawer = document.getElementById('terminal-drawer');
      if (drawer) drawer.classList.add('hidden');
    }

    function openTerminal(sandboxId) {
      disconnectTerminal();
      state.termSandboxId = sandboxId;
      const drawer = document.getElementById('terminal-drawer');
      const title = document.getElementById('term-title');
      const st = document.getElementById('term-status');
      const out = document.getElementById('term-output');
      drawer.classList.remove('hidden');
      title.textContent = 'WebSocket Terminal · ' + sandboxId;
      st.className = 'pill cyan';
      st.textContent = 'connecting...';
      out.textContent = 'Connecting to /v1/sandboxes/' + sandboxId + '/terminal...\n';

      const proto = window.location.protocol === 'https:' ? 'wss:' : 'ws:';
      const url = proto + '//' + window.location.host + '/v1/sandboxes/' + encodeURIComponent(sandboxId) + '/terminal?cols=120&rows=36&token=' + encodeURIComponent(state.apiKey);
      try {
        const ws = new WebSocket(url);
        ws.binaryType = 'arraybuffer';
        state.termWs = ws;
        ws.onopen = () => {
          st.className = 'pill lime';
          st.textContent = 'connected';
          out.textContent += '[connected]\n';
        };
        ws.onmessage = (ev) => {
          const text = typeof ev.data === 'string'
            ? ev.data
            : new TextDecoder().decode(new Uint8Array(ev.data));
          out.textContent += text;
          out.scrollTop = out.scrollHeight;
        };
        ws.onerror = () => {
          st.className = 'pill danger';
          st.textContent = 'error';
        };
        ws.onclose = () => {
          st.className = 'pill';
          st.textContent = 'disconnected';
        };
      } catch (err) {
        st.className = 'pill danger';
        st.textContent = 'failed';
        out.textContent += 'Error: ' + err.message + '\n';
      }
    }

    function sendTerminalInput(e) {
      e.preventDefault();
      const inp = document.getElementById('term-input');
      const cmd = inp.value;
      if (!state.termWs || state.termWs.readyState !== WebSocket.OPEN) {
        showBanner('err', 'WebSocket terminal is not connected.');
        return;
      }
      state.termWs.send(new TextEncoder().encode(cmd + '\n'));
      inp.value = '';
    }

    async function sandboxAction(id, action) {
      clearBanner();
      try {
        const body = action === 'fork' ? { count: 1 } : null;
        const res = await api('POST', '/v1/sandboxes/' + encodeURIComponent(id) + '/' + action, body);
        showBanner('ok', 'Sandbox <span class="mono">' + esc(id) + '</span>: ' + esc(action) + ' succeeded.');
        if (action === 'fork') {
          const card = document.getElementById('sbx-tool-card');
          document.getElementById('sbx-tool-title').textContent = 'Fork Result (' + id + ')';
          document.getElementById('sbx-tool-body').innerHTML = '<pre class="codebox">' + esc(JSON.stringify(res, null, 2)) + '</pre>';
          card.classList.remove('hidden');
        }
        await loadSandboxes();
      } catch (err) {
        showBanner('err', esc(err.message));
      }
    }

    function openExec(id) {
      const card = document.getElementById('sbx-tool-card');
      document.getElementById('sbx-tool-title').textContent = 'Exec Command in ' + id;
      document.getElementById('sbx-tool-body').innerHTML =
        '<form onsubmit="runExec(event,\'' + esc(id) + '\')" class="btn-group" style="margin-bottom:10px;">' +
          '<input id="exec-cmd-input" type="text" placeholder="uname -a" value="uname -a" style="flex:1; min-width:220px;" required>' +
          '<button type="submit" class="btn btn-primary">Run Command</button>' +
        '</form>' +
        '<pre id="exec-output" class="codebox">Ready.</pre>';
      card.classList.remove('hidden');
    }

    async function runExec(e, id) {
      e.preventDefault();
      const cmd = document.getElementById('exec-cmd-input').value;
      const out = document.getElementById('exec-output');
      out.textContent = 'Running...';
      try {
        const res = await api('POST', '/v1/sandboxes/' + encodeURIComponent(id) + '/exec', { command: cmd });
        out.textContent = JSON.stringify(res, null, 2);
      } catch (err) {
        out.textContent = 'Error: ' + err.message;
      }
    }

    async function mintSsh(id) {
      clearBanner();
      try {
        const res = await api('POST', '/v1/sandboxes/' + encodeURIComponent(id) + '/ssh-token', { ttl_seconds: 300 });
        const card = document.getElementById('sbx-tool-card');
        document.getElementById('sbx-tool-title').textContent = 'Ephemeral Ed25519 SSH Token (' + id + ')';
        document.getElementById('sbx-tool-body').innerHTML =
          '<div class="muted" style="margin-bottom:8px;">Expires at <span class="mono">' + esc(res.expires_at) + '</span></div>' +
          '<div style="margin-bottom:8px;"><button type="button" class="btn btn-sm btn-primary" onclick="copyText(\'' + esc(res.ssh_command) + '\')">Copy SSH Command</button></div>' +
          '<pre class="codebox">' + esc(res.ssh_command) + '\n\nToken: ' + esc(res.token) + '\nConnect URL: ' + esc(res.connect_url) + '</pre>';
        card.classList.remove('hidden');
      } catch (err) {
        showBanner('err', esc(err.message));
      }
    }

    async function deleteSandbox(id) {
      clearBanner();
      try {
        await api('DELETE', '/v1/sandboxes/' + encodeURIComponent(id), null, { 'X-Confirm-Delete': id });
        showBanner('ok', 'Deleted sandbox <span class="mono">' + esc(id) + '</span>.');
        await loadSandboxes();
        await loadBilling();
      } catch (err) {
        showBanner('err', esc(err.message));
      }
    }

    // --- Fleet Nodes & Snapshots ---
    async function loadNodes() {
      const tbody = document.getElementById('nodes-tbody');
      try {
        const data = await api('GET', '/v1/nodes');
        const list = (data && data.nodes) || [];
        if (list.length === 0) {
          tbody.innerHTML = '<tr><td colspan="6" class="muted">No fleet compute nodes registered.</td></tr>';
        } else {
          tbody.innerHTML = list.map(n => {
            const cpuPct = Math.min(100, Math.round((n.used_cpus / Math.max(1, n.total_cpus)) * 100));
            const memPct = Math.min(100, Math.round((n.used_memory_mb / Math.max(1, n.total_memory_mb)) * 100));
            const eff = n.effective_status || n.status;
            const stCls = (eff === 'healthy' || eff === 'online') ? 'lime' : (eff === 'draining' ? 'cyan' : 'danger');
            const snaps = (n.snapshots || []).map(s => '<span class="pill">' + esc(s) + '</span>').join(' ') || '<span class="muted">none</span>';
            return '<tr>' +
              '<td class="mono"><strong>' + esc(n.id) + '</strong><div class="muted">' + esc(n.url) + '</div></td>' +
              '<td class="mono">' + esc(n.region) + '</td>' +
              '<td><span class="pill ' + stCls + '">' + esc(eff) + '</span></td>' +
              '<td class="mono">' + esc(n.used_cpus) + '/' + esc(n.total_cpus) + ' vCPU<div class="bar"><div class="bar-fill" style="width:' + cpuPct + '%"></div></div></td>' +
              '<td class="mono">' + esc(n.used_memory_mb) + '/' + esc(n.total_memory_mb) + ' MiB<div class="bar"><div class="bar-fill" style="width:' + memPct + '%"></div></div></td>' +
              '<td>' + snaps + '</td></tr>';
          }).join('');
        }
      } catch (err) {
        tbody.innerHTML = '<tr><td colspan="6" class="muted">' + esc(err.message) + '</td></tr>';
      }

      const stbody = document.getElementById('snapshots-tbody');
      try {
        const snapData = await api('GET', '/v1/snapshots');
        const snaps = (snapData && snapData.snapshots) || [];
        if (snaps.length === 0) {
          stbody.innerHTML = '<tr><td colspan="3" class="muted">No cached snapshots across online nodes.</td></tr>';
        } else {
          stbody.innerHTML = snaps.map(s =>
            '<tr><td class="mono">' + esc(s.id) + '</td>' +
            '<td class="mono">' + esc((s.node_ids || []).join(', ')) + '</td>' +
            '<td class="mono">' + esc((s.regions || []).join(', ')) + '</td></tr>'
          ).join('');
        }
      } catch (err) {
        stbody.innerHTML = '<tr><td colspan="3" class="muted">' + esc(err.message) + '</td></tr>';
      }
    }

    // --- API Keys ---
    async function loadKeys() {
      const tbody = document.getElementById('keys-tbody');
      try {
        const data = await api('GET', '/v1/keys');
        const list = (data && data.keys) || [];
        if (list.length === 0) {
          tbody.innerHTML = '<tr><td colspan="5" class="muted">No API keys found.</td></tr>';
          return;
        }
        tbody.innerHTML = list.map(k => {
          const active = !k.revoked_at;
          return '<tr>' +
            '<td><strong>' + esc(k.name) + '</strong><div class="mono muted">' + esc(k.prefix) + '... (' + esc(k.id) + ')</div></td>' +
            '<td class="mono">' + esc((k.scopes || []).join(', ')) + '</td>' +
            '<td><span class="pill ' + (active ? 'lime' : 'danger') + '">' + (active ? 'active' : 'revoked') + '</span></td>' +
            '<td class="mono muted">' + esc(k.created_at) + (k.last_used_at ? '<br>used: ' + esc(k.last_used_at) : '') + '</td>' +
            '<td>' + (active
              ? '<div class="btn-group">' +
                  '<button type="button" class="btn btn-sm btn-cyan" onclick="rotateKey(\'' + esc(k.id) + '\')">Rotate</button>' +
                  '<button type="button" class="btn btn-sm btn-danger" onclick="revokeKey(\'' + esc(k.id) + '\')">Revoke</button>' +
                '</div>'
              : '<span class="muted">—</span>') + '</td></tr>';
        }).join('');
      } catch (err) {
        tbody.innerHTML = '<tr><td colspan="5" class="muted">' + esc(err.message) + '</td></tr>';
      }
    }

    async function createApiKey(e) {
      e.preventDefault();
      clearBanner();
      const name = document.getElementById('key-name').value.trim();
      const ttl = document.getElementById('key-ttl').value.trim();
      const scopes = Array.from(document.querySelectorAll('input[name="key-scope"]:checked')).map(el => el.value);
      if (scopes.length === 0) { showBanner('err', 'Select at least one scope.'); return; }
      const payload = { name, scopes };
      if (ttl) payload.expires_in_seconds = Number(ttl);
      try {
        const created = await api('POST', '/v1/keys', payload);
        showReveal('New Scoped API Key (' + name + ')', created.api_key);
        document.getElementById('key-name').value = '';
        await loadKeys();
      } catch (err) {
        showBanner('err', esc(err.message));
      }
    }

    async function revokeKey(id) {
      clearBanner();
      try {
        await api('DELETE', '/v1/keys/' + encodeURIComponent(id));
        showBanner('ok', 'Revoked API key <span class="mono">' + esc(id) + '</span>.');
        await loadKeys();
      } catch (err) {
        showBanner('err', esc(err.message));
      }
    }

    async function rotateKey(id) {
      clearBanner();
      try {
        const res = await api('POST', '/v1/keys/' + encodeURIComponent(id) + '/rotate');
        showReveal('Rotated API Key (replaces ' + id + ')', res.plaintext || res.api_key);
        await loadKeys();
      } catch (err) {
        showBanner('err', esc(err.message));
      }
    }

    // --- Org Secrets Vault ---
    async function loadSecrets() {
      const tbody = document.getElementById('secrets-tbody');
      if (!state.orgId) { tbody.innerHTML = '<tr><td colspan="5" class="muted">Org ID unavailable for this key.</td></tr>'; return; }
      try {
        const data = await api('GET', '/v1/orgs/' + encodeURIComponent(state.orgId) + '/secrets');
        const list = (data && data.secrets) || [];
        if (list.length === 0) {
          tbody.innerHTML = '<tr><td colspan="5" class="muted">No organization secrets stored yet.</td></tr>';
          return;
        }
        tbody.innerHTML = list.map(s =>
          '<tr>' +
            '<td class="mono"><strong>' + esc(s.name) + '</strong></td>' +
            '<td class="mono" style="color:var(--lime);">' + esc(s.placeholder) +
              ' <button type="button" class="btn btn-sm btn-ghost" onclick="copyText(\'' + esc(s.placeholder) + '\')">Copy</button></td>' +
            '<td class="mono">' + esc((s.allowed_hosts || []).join(', ')) + '</td>' +
            '<td class="mono muted">' + esc(s.updated_at) + '</td>' +
            '<td><button type="button" class="btn btn-sm btn-danger" onclick="deleteSecret(\'' + esc(s.id) + '\')">Delete</button></td></tr>'
        ).join('');
      } catch (err) {
        tbody.innerHTML = '<tr><td colspan="5" class="muted">' + esc(err.message) + '</td></tr>';
      }
    }

    async function createSecret(e) {
      e.preventDefault();
      clearBanner();
      if (!state.orgId) return;
      const name = document.getElementById('sec-name').value.trim();
      const value = document.getElementById('sec-value').value;
      const allowed_hosts = document.getElementById('sec-hosts').value.split(',').map(s => s.trim()).filter(Boolean);
      try {
        const meta = await api('POST', '/v1/orgs/' + encodeURIComponent(state.orgId) + '/secrets', { name, value, allowed_hosts });
        document.getElementById('sec-value').value = '';
        showBanner('ok', 'Stored secret <span class="mono">' + esc(meta.name) + '</span> &rarr; placeholder <span class="mono">' + esc(meta.placeholder) + '</span>');
        await loadSecrets();
      } catch (err) {
        showBanner('err', esc(err.message));
      }
    }

    async function deleteSecret(id) {
      clearBanner();
      if (!state.orgId) return;
      try {
        await api('DELETE', '/v1/orgs/' + encodeURIComponent(state.orgId) + '/secrets/' + encodeURIComponent(id));
        showBanner('ok', 'Deleted secret <span class="mono">' + esc(id) + '</span>.');
        await loadSecrets();
      } catch (err) {
        showBanner('err', esc(err.message));
      }
    }

    // --- Billing & Credits ---
    async function loadBilling() {
      const statsEl = document.getElementById('billing-stats');
      const ledgerEl = document.getElementById('ledger-tbody');
      const usageEl = document.getElementById('usage-tbody');
      try {
        const u = await api('GET', '/v1/usage');
        document.getElementById('hdr-balance').textContent = '$' + Number(u.credit_balance_usd || 0).toFixed(2) + ' · ' + String(u.plan || '').toUpperCase();
        document.getElementById('hdr-balance').classList.remove('hidden');
        statsEl.innerHTML =
          '<div class="stat-card"><div class="stat-label">Credit Balance</div><div class="stat-value">$' + esc(Number(u.credit_balance_usd || 0).toFixed(4)) + '</div><div class="stat-sub">' + esc(u.credit_balance_microdollars) + ' µ$</div></div>' +
          '<div class="stat-card"><div class="stat-label">Plan Tier</div><div class="stat-value">' + esc(String(u.plan || '').toUpperCase()) + '</div><div class="stat-sub">GPU: ' + (u.limits && u.limits.gpu_allowed ? 'enabled' : 'locked') + '</div></div>' +
          '<div class="stat-card"><div class="stat-label">Machines</div><div class="stat-value">' + esc(u.running_machines) + ' / ' + esc(u.limits ? u.limits.max_running : 0) + '</div><div class="stat-sub">Total: ' + esc(u.total_machines) + ' / ' + esc(u.limits ? u.limits.max_machines : 0) + '</div></div>' +
          '<div class="stat-card"><div class="stat-label">Metered Spend</div><div class="stat-value">$' + esc(Number((u.totals && u.totals.total_cost_usd) || 0).toFixed(4)) + '</div><div class="stat-sub">CPU-s: ' + esc(u.totals ? u.totals.cpu_seconds : 0) + '</div></div>';

        const ledger = u.recent_ledger || [];
        ledgerEl.innerHTML = ledger.length === 0
          ? '<tr><td colspan="4" class="muted">No ledger entries.</td></tr>'
          : ledger.map(r =>
              '<tr><td class="mono">' + esc(r.kind) + '</td>' +
              '<td class="mono" style="color:' + (r.delta_microdollars >= 0 ? 'var(--lime)' : 'var(--danger)') + ';">' +
                (r.delta_microdollars >= 0 ? '+' : '') + '$' + esc(Number(r.delta_usd || 0).toFixed(4)) + '</td>' +
              '<td>' + esc(r.description) + '</td>' +
              '<td class="mono muted">' + esc(r.created_at) + '</td></tr>'
            ).join('');

        const events = u.recent_usage_events || [];
        usageEl.innerHTML = events.length === 0
          ? '<tr><td colspan="4" class="muted">No metered usage events yet.</td></tr>'
          : events.map(ev =>
              '<tr><td class="mono">' + esc(ev.sandbox_id || 'org') + '</td>' +
              '<td class="mono">' + esc(ev.duration_secs) + 's (' + esc(ev.cpus) + 'c/' + esc(ev.memory_mb) + 'M)</td>' +
              '<td class="mono">$' + esc(Number(ev.cost_usd || 0).toFixed(5)) + '</td>' +
              '<td class="mono muted">' + esc(ev.recorded_at) + '</td></tr>'
            ).join('');
      } catch (err) {
        statsEl.innerHTML = '<div class="muted">' + esc(err.message) + '</div>';
      }
    }

    async function addCredits(e) {
      e.preventDefault();
      clearBanner();
      const amount_usd = Number(document.getElementById('cred-usd').value);
      const description = document.getElementById('cred-desc').value.trim();
      const payload = { amount_usd };
      if (description) payload.description = description;
      try {
        const res = await api('POST', '/v1/billing/credits', payload);
        showBanner('ok', 'Added $' + amount_usd.toFixed(2) + '. New balance: <strong>$' + Number(res.balance_usd || 0).toFixed(2) + '</strong>');
        await loadBilling();
      } catch (err) {
        showBanner('err', esc(err.message));
      }
    }

    async function exportUsageCsv() {
      clearBanner();
      try {
        const headers = {};
        if (state.apiKey) headers['X-API-Key'] = state.apiKey;
        const res = await fetch('/v1/usage/export?format=csv', { headers });
        if (!res.ok) throw new Error('HTTP ' + res.status);
        const csv = await res.text();
        const blob = new Blob([csv], { type: 'text/csv;charset=utf-8' });
        const url = URL.createObjectURL(blob);
        const a = document.createElement('a');
        a.href = url;
        a.download = 'smortbox-usage.csv';
        document.body.appendChild(a);
        a.click();
        a.remove();
        URL.revokeObjectURL(url);
        showBanner('ok', 'Exported organization usage CSV (<span class="mono">smortbox-usage.csv</span>).');
      } catch (err) {
        showBanner('err', 'Usage CSV export failed: ' + esc(err.message));
      }
    }

    // --- Webhooks & Audit Logs ---
    async function loadWebhooks() {
      const tbody = document.getElementById('webhooks-tbody');
      if (!state.orgId) { tbody.innerHTML = '<tr><td colspan="4" class="muted">Org ID unavailable.</td></tr>'; return; }
      try {
        const data = await api('GET', '/v1/orgs/' + encodeURIComponent(state.orgId) + '/webhooks');
        const list = (data && data.webhooks) || [];
        if (list.length === 0) {
          tbody.innerHTML = '<tr><td colspan="4" class="muted">No webhooks registered.</td></tr>';
          return;
        }
        tbody.innerHTML = list.map(w =>
          '<tr><td class="mono">' + esc(w.url) + '</td>' +
          '<td class="mono">' + esc((w.events || []).join(', ')) + '</td>' +
          '<td class="mono muted">' + esc(w.created_at) + '</td>' +
          '<td><div class="btn-group">' +
            '<button type="button" class="btn btn-sm btn-cyan" onclick="loadDeliveries(\'' + esc(w.id) + '\')">Deliveries</button>' +
            '<button type="button" class="btn btn-sm btn-danger" onclick="deleteWebhook(\'' + esc(w.id) + '\')">Delete</button>' +
          '</div></td></tr>'
        ).join('');
      } catch (err) {
        tbody.innerHTML = '<tr><td colspan="4" class="muted">' + esc(err.message) + '</td></tr>';
      }
    }

    async function createWebhook(e) {
      e.preventDefault();
      clearBanner();
      if (!state.orgId) return;
      const url = document.getElementById('wh-url').value.trim();
      const events = document.getElementById('wh-events').value.split(',').map(s => s.trim()).filter(Boolean);
      try {
        const created = await api('POST', '/v1/orgs/' + encodeURIComponent(state.orgId) + '/webhooks', { url, events });
        document.getElementById('wh-url').value = '';
        showReveal('Webhook Signing Secret (X-Smortbox-Signature)', created.signing_secret);
        await loadWebhooks();
      } catch (err) {
        showBanner('err', esc(err.message));
      }
    }

    async function deleteWebhook(id) {
      clearBanner();
      if (!state.orgId) return;
      try {
        await api('DELETE', '/v1/orgs/' + encodeURIComponent(state.orgId) + '/webhooks/' + encodeURIComponent(id));
        showBanner('ok', 'Deleted webhook <span class="mono">' + esc(id) + '</span>.');
        await loadWebhooks();
      } catch (err) {
        showBanner('err', esc(err.message));
      }
    }

    async function loadDeliveries(webhookId) {
      if (!state.orgId) return;
      const box = document.getElementById('deliveries-box');
      const tbody = document.getElementById('deliveries-tbody');
      document.getElementById('deliveries-title').textContent = 'Delivery Receipts for ' + webhookId;
      box.classList.remove('hidden');
      try {
        const data = await api('GET', '/v1/orgs/' + encodeURIComponent(state.orgId) + '/webhooks/' + encodeURIComponent(webhookId) + '/deliveries');
        const list = (data && data.deliveries) || [];
        tbody.innerHTML = list.length === 0
          ? '<tr><td colspan="5" class="muted">No delivery attempts recorded yet.</td></tr>'
          : list.map(d =>
              '<tr><td class="mono">' + esc(d.event) + '</td>' +
              '<td class="mono">' + esc(d.status_code ?? '—') + '</td>' +
              '<td class="mono">#' + esc(d.attempts) + '</td>' +
              '<td><span class="pill ' + (d.ok ? 'lime' : 'danger') + '">' + (d.ok ? 'ok' : esc(d.error || 'failed')) + '</span></td>' +
              '<td class="mono muted">' + esc(d.created_at) + '</td></tr>'
            ).join('');
      } catch (err) {
        tbody.innerHTML = '<tr><td colspan="5" class="muted">' + esc(err.message) + '</td></tr>';
      }
    }

    async function loadAuditLogs() {
      const tbody = document.getElementById('audit-tbody');
      if (!state.orgId) { tbody.innerHTML = '<tr><td colspan="5" class="muted">Org ID unavailable.</td></tr>'; return; }
      const action = (document.getElementById('audit-filter').value || '').trim();
      const qs = action ? '?action=' + encodeURIComponent(action) : '';
      try {
        const data = await api('GET', '/v1/orgs/' + encodeURIComponent(state.orgId) + '/audit-logs' + qs);
        const list = (data && data.audit_logs) || [];
        tbody.innerHTML = list.length === 0
          ? '<tr><td colspan="5" class="muted">No audit log entries match.</td></tr>'
          : list.map(row =>
              '<tr><td class="mono" style="color:var(--cyan);">' + esc(row.action) + '</td>' +
              '<td class="mono">' + esc(row.actor) + '</td>' +
              '<td class="mono">' + esc(row.target_id || '—') + '</td>' +
              '<td class="mono muted">' + esc(JSON.stringify(row.metadata || {})) + '</td>' +
              '<td class="mono muted">' + esc(row.created_at) + '</td></tr>'
            ).join('');
      } catch (err) {
        tbody.innerHTML = '<tr><td colspan="5" class="muted">' + esc(err.message) + '</td></tr>';
      }
    }

    (function boot() {
      const saved = sessionStorage.getItem(KEY_STORAGE);
      if (saved) {
        document.getElementById('signin-key').value = saved;
        enterConsole(saved);
      }
    })();
  </script>
</body>
</html>
"#;

const DOCS_HTML: &str = r#"<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <title>Smortbox Cloud — Interactive API Explorer</title>
  <style>
    :root {
      --bg: #090b0f;
      --surface: #11151d;
      --surface-alt: #0d1118;
      --border: #222b3a;
      --lime: #bfff00;
      --lime-dim: rgba(191, 255, 0, 0.13);
      --cyan: #22d3ee;
      --cyan-dim: rgba(34, 211, 238, 0.13);
      --amber: #f59e0b;
      --amber-dim: rgba(245, 158, 11, 0.14);
      --danger: #fb7185;
      --danger-dim: rgba(251, 113, 133, 0.14);
      --purple: #c084fc;
      --purple-dim: rgba(192, 132, 252, 0.14);
      --text: #f1f5f9;
      --muted: #94a3b8;
      --mono: ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace;
      --sans: -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, Inter, sans-serif;
    }
    * { box-sizing: border-box; }
    body {
      margin: 0;
      min-height: 100vh;
      background:
        radial-gradient(circle at 90% 0%, rgba(34, 211, 238, 0.08), transparent 40%),
        radial-gradient(circle at 10% 0%, rgba(191, 255, 0, 0.06), transparent 38%),
        var(--bg);
      color: var(--text);
      font-family: var(--sans);
      line-height: 1.45;
    }
    a { color: var(--cyan); text-decoration: none; }
    a:hover { text-decoration: underline; }
    .topbar {
      position: sticky;
      top: 0;
      z-index: 30;
      background: rgba(9, 11, 15, 0.94);
      backdrop-filter: blur(8px);
      border-bottom: 1px solid var(--border);
      padding: 12px 20px;
      display: flex;
      align-items: center;
      justify-content: space-between;
      gap: 12px;
      flex-wrap: wrap;
    }
    .brand {
      display: flex;
      align-items: center;
      gap: 10px;
      font-weight: 800;
      font-size: 16px;
      letter-spacing: -0.02em;
    }
    .brand-mark {
      width: 28px;
      height: 28px;
      border-radius: 7px;
      background: var(--lime);
      color: #090b0f;
      display: grid;
      place-items: center;
      font-family: var(--mono);
      font-weight: 900;
      font-size: 13px;
    }
    .pill {
      display: inline-flex;
      align-items: center;
      gap: 6px;
      font-family: var(--mono);
      font-size: 11px;
      padding: 3px 9px;
      border-radius: 999px;
      border: 1px solid var(--border);
      background: var(--surface);
      color: var(--muted);
    }
    .pill.lime { color: var(--lime); border-color: rgba(191, 255, 0, 0.35); background: var(--lime-dim); }
    .pill.cyan { color: var(--cyan); border-color: rgba(34, 211, 238, 0.35); background: var(--cyan-dim); }
    .pill.danger { color: var(--danger); border-color: rgba(251, 113, 133, 0.35); background: var(--danger-dim); }
    .pill.amber { color: var(--amber); border-color: rgba(245, 158, 11, 0.35); background: var(--amber-dim); }
    .topbar-right {
      display: flex;
      align-items: center;
      gap: 8px;
      flex-wrap: wrap;
    }
    .layout {
      max-width: 1380px;
      margin: 0 auto;
      padding: 20px;
      display: grid;
      grid-template-columns: minmax(0, 1.35fr) minmax(340px, 0.95fr);
      gap: 18px;
      align-items: start;
    }
    @media (max-width: 980px) {
      .layout { grid-template-columns: 1fr; }
      .drawer { position: static !important; max-height: none !important; }
    }
    .card {
      background: var(--surface);
      border: 1px solid var(--border);
      border-radius: 12px;
      padding: 16px;
      margin-bottom: 14px;
    }
    h1 { margin: 0 0 6px; font-size: 21px; letter-spacing: -0.02em; }
    h2 { margin: 0 0 10px; font-size: 14px; text-transform: uppercase; letter-spacing: 0.06em; color: var(--cyan); }
    .muted { color: var(--muted); font-size: 13px; }
    .mono { font-family: var(--mono); }
    label {
      display: block;
      font-size: 11px;
      font-weight: 700;
      text-transform: uppercase;
      letter-spacing: 0.05em;
      color: var(--muted);
      margin-bottom: 5px;
    }
    input[type="text"], input[type="password"], select, textarea {
      width: 100%;
      padding: 9px 11px;
      border-radius: 8px;
      border: 1px solid var(--border);
      background: var(--surface-alt);
      color: var(--text);
      font-size: 13px;
      font-family: var(--mono);
      outline: none;
    }
    textarea { min-height: 116px; resize: vertical; line-height: 1.45; }
    input:focus, select:focus, textarea:focus { border-color: var(--cyan); }
    .controls {
      display: grid;
      grid-template-columns: 1fr auto;
      gap: 10px;
      margin-bottom: 12px;
    }
    .group-chips {
      display: flex;
      gap: 6px;
      flex-wrap: wrap;
      margin-bottom: 14px;
    }
    .chip {
      background: var(--surface-alt);
      color: var(--muted);
      border: 1px solid var(--border);
      border-radius: 999px;
      padding: 5px 11px;
      font-size: 12px;
      font-weight: 600;
      cursor: pointer;
    }
    .chip.active {
      background: var(--lime-dim);
      border-color: var(--lime);
      color: var(--lime);
    }
    .domain-block { margin-bottom: 16px; }
    .domain-head {
      display: flex;
      align-items: center;
      justify-content: space-between;
      margin-bottom: 8px;
      padding-bottom: 6px;
      border-bottom: 1px solid var(--border);
    }
    .ep-row {
      display: flex;
      align-items: center;
      gap: 10px;
      padding: 10px 12px;
      border-radius: 9px;
      border: 1px solid var(--border);
      background: var(--surface-alt);
      margin-bottom: 7px;
      cursor: pointer;
      transition: border-color 0.12s ease, background 0.12s ease;
    }
    .ep-row:hover { border-color: var(--cyan); }
    .ep-row.selected {
      border-color: var(--lime);
      background: rgba(191, 255, 0, 0.06);
    }
    .method {
      font-family: var(--mono);
      font-weight: 800;
      font-size: 11px;
      padding: 3px 7px;
      border-radius: 6px;
      min-width: 60px;
      text-align: center;
      text-transform: uppercase;
      flex-shrink: 0;
    }
    .m-get { background: var(--cyan-dim); color: var(--cyan); border: 1px solid rgba(34, 211, 238, 0.35); }
    .m-post { background: var(--lime-dim); color: var(--lime); border: 1px solid rgba(191, 255, 0, 0.35); }
    .m-put { background: var(--amber-dim); color: var(--amber); border: 1px solid rgba(245, 158, 11, 0.35); }
    .m-patch { background: var(--amber-dim); color: var(--amber); border: 1px solid rgba(245, 158, 11, 0.35); }
    .m-delete { background: var(--danger-dim); color: var(--danger); border: 1px solid rgba(251, 113, 133, 0.35); }
    .m-ws { background: var(--purple-dim); color: var(--purple); border: 1px solid rgba(192, 132, 252, 0.35); }
    .ep-meta { min-width: 0; flex: 1; }
    .ep-path { font-family: var(--mono); font-size: 13px; font-weight: 700; word-break: break-all; }
    .ep-summary { font-size: 12px; color: var(--muted); margin-top: 2px; }
    .drawer {
      position: sticky;
      top: 72px;
      max-height: calc(100vh - 92px);
      overflow-y: auto;
      background: var(--surface);
      border: 1px solid var(--border);
      border-radius: 12px;
      padding: 18px;
      box-shadow: 0 14px 38px rgba(0, 0, 0, 0.38);
    }
    .field { margin-bottom: 12px; }
    .row-2 { display: grid; grid-template-columns: 1fr 1fr; gap: 10px; }
    .btn {
      border-radius: 8px;
      padding: 9px 14px;
      font-size: 13px;
      font-weight: 700;
      cursor: pointer;
      border: 1px solid transparent;
      display: inline-flex;
      align-items: center;
      gap: 6px;
    }
    .btn-primary { background: var(--lime); color: #090b0f; }
    .btn-ghost { background: var(--surface-alt); color: var(--text); border-color: var(--border); }
    .btn:disabled { opacity: 0.5; cursor: not-allowed; }
    .btn-row { display: flex; gap: 8px; flex-wrap: wrap; align-items: center; margin-top: 10px; }
    pre.codebox {
      margin: 8px 0 0;
      padding: 11px;
      border-radius: 8px;
      background: #090b0f;
      border: 1px solid var(--border);
      font-family: var(--mono);
      font-size: 12px;
      overflow-x: auto;
      white-space: pre-wrap;
      word-break: break-word;
      max-height: 340px;
    }
    .resp-meta {
      display: flex;
      gap: 8px;
      flex-wrap: wrap;
      align-items: center;
      margin: 12px 0 8px;
    }
    .hidden { display: none !important; }
  </style>
</head>
<body>
  <header class="topbar">
    <div class="brand">
      <span class="brand-mark">SB</span>
      <span>Smortbox Cloud</span>
      <span class="pill lime">API EXPLORER</span>
      <span id="spec-version" class="pill cyan">OpenAPI 3.1.0</span>
    </div>
    <div class="topbar-right">
      <span id="endpoint-count" class="pill">Loading spec...</span>
      <a href="/app" class="pill">Cloud Console</a>
      <a href="/claim" class="pill">Approve Agent</a>
      <a href="/v1/openapi.json" class="pill">openapi.json</a>
      <a href="/llms.txt" class="pill">llms.txt</a>
    </div>
  </header>

  <main class="layout">
    <section>
      <div class="card">
        <h1>Smortbox Cloud Interactive API Explorer</h1>
        <p id="spec-desc" class="muted" style="margin:0 0 14px;">
          Dynamically loaded from <span class="mono">/v1/openapi.json</span>. Select any route to inspect parameters and send live authenticated requests.
        </p>
        <div class="controls">
          <input id="search-input" type="text" placeholder="Filter endpoints by path, method, or description (e.g. browser, cdp, terminal, billing)...">
          <button type="button" class="btn btn-ghost" onclick="loadSpec()">Reload Spec</button>
        </div>
        <div id="domain-chips" class="group-chips"></div>
      </div>

      <div id="endpoints-root">
        <div class="card muted">Loading <span class="mono">/v1/openapi.json</span>...</div>
      </div>
    </section>

    <aside class="drawer" id="try-drawer" aria-label="Try Request Drawer">
      <h2>Try Request</h2>
      <div class="field">
        <label for="drawer-auth-mode">Authentication Header</label>
        <div class="row-2">
          <select id="drawer-auth-mode" onchange="updateCurlPreview()">
            <option value="x-api-key">X-API-Key (sbk_...)</option>
            <option value="bearer">Authorization: Bearer</option>
            <option value="x-node-token">X-Node-Token</option>
            <option value="x-cdp-token">X-CDP-Token (sbcdp_v1...)</option>
            <option value="none">No Auth</option>
          </select>
          <input id="drawer-token" type="password" placeholder="sbk_... / token" autocomplete="off" oninput="saveToken(); updateCurlPreview()">
        </div>
      </div>

      <div class="field">
        <label>Selected Operation</label>
        <div id="selected-op-header" class="card" style="padding:10px 12px;margin:0;background:var(--surface-alt);">
          <div style="display:flex;align-items:center;gap:8px;">
            <span id="sel-method" class="method m-get">GET</span>
            <span id="sel-path" class="mono" style="font-size:13px;font-weight:700;">/healthz</span>
          </div>
          <div id="sel-summary" class="muted" style="font-size:12px;margin-top:4px;">Service health check</div>
        </div>
      </div>

      <div id="path-params-wrap" class="field hidden">
        <label>Path Parameters</label>
        <div id="path-params-grid" class="row-2"></div>
      </div>

      <div class="field">
        <label for="drawer-query">Query String (optional)</label>
        <input id="drawer-query" type="text" placeholder="region=us-east-1&status=online" oninput="updateCurlPreview()">
      </div>

      <div id="body-wrap" class="field hidden">
        <label for="drawer-body">JSON Request Body</label>
        <textarea id="drawer-body" spellcheck="false" oninput="updateCurlPreview()">{}</textarea>
      </div>

      <div id="ws-note" class="card hidden" style="padding:10px 12px;border-color:rgba(192,132,252,0.45);background:var(--purple-dim);font-size:12px;">
        <strong>WebSocket Upgrade Route:</strong> HTTP <span class="mono">fetch()</span> returns <span class="mono">426 Upgrade Required</span>. Connect with a WebSocket client (<span class="mono">ws://</span> / <span class="mono">wss://</span>) or Playwright <span class="mono">connectOverCDP</span>.
      </div>

      <div class="btn-row">
        <button id="btn-send" type="button" class="btn btn-primary" onclick="sendRequest()">Send Request</button>
        <button type="button" class="btn btn-ghost" onclick="copyCurl()">Copy curl</button>
        <span id="copy-status" class="muted" style="font-size:12px;"></span>
      </div>

      <div class="field" style="margin-top:12px;">
        <label>Command Preview</label>
        <pre id="curl-preview" class="codebox"></pre>
      </div>

      <div id="response-panel" class="hidden">
        <div class="resp-meta">
          <span id="resp-status" class="pill lime">200 OK</span>
          <span id="resp-time" class="pill">0 ms</span>
          <span id="resp-rl" class="pill cyan hidden"></span>
        </div>
        <label>Response Headers</label>
        <pre id="resp-headers" class="codebox" style="max-height:140px;"></pre>
        <label style="margin-top:10px;">Response Body</label>
        <pre id="resp-body" class="codebox"></pre>
      </div>
    </aside>
  </main>

  <script>
    const KEY_STORAGE = 'smortbox_cloud_api_key';
    const DOMAINS = [
      'All',
      'Auth & Orgs',
      'Fleet & Sandboxes',
      'Blood Browser',
      'SSH & CDP Tokens',
      'Billing & Usage',
      'Webhooks & Secrets',
      'MCP & Discovery'
    ];

    let endpoints = [];
    let activeDomain = 'All';
    let selected = { method: 'GET', path: '/healthz', summary: 'Service health check', isWs: false };

    function esc(s) {
      return String(s ?? '').replace(/[&<>"']/g, c => ({
        '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;'
      }[c]));
    }

    function classifyDomain(path) {
      if (path.includes('ssh-token') || path.includes('cdp-token') || path.endsWith('/terminal') || path.includes('/browser/cdp')) {
        return 'SSH & CDP Tokens';
      }
      if (path.startsWith('/v1/browser') || path.includes('/browser/')) {
        return 'Blood Browser';
      }
      if (path.startsWith('/v1/usage') || path.startsWith('/v1/billing')) {
        return 'Billing & Usage';
      }
      if (path.includes('/webhooks') || path.includes('/secrets')) {
        return 'Webhooks & Secrets';
      }
      if (path.startsWith('/v1/auth') || path.startsWith('/v1/orgs') || path.startsWith('/v1/keys') || path.startsWith('/v1/agent-auth')) {
        return 'Auth & Orgs';
      }
      if (path.startsWith('/v1/nodes') || path.startsWith('/v1/schedule') || path.startsWith('/v1/snapshots') || path.startsWith('/v1/sandboxes') || path.startsWith('/v1/templates') || path.startsWith('/v1/events')) {
        return 'Fleet & Sandboxes';
      }
      return 'MCP & Discovery';
    }

    function defaultBodyFor(method, path) {
      if (method === 'GET' || method === 'DELETE') return '';
      if (path === '/v1/auth/signup') return JSON.stringify({ email: 'dev@example.com', name: 'Ada', org_slug: 'acme-dev', plan: 'pro' }, null, 2);
      if (path === '/v1/templates') return JSON.stringify({ name: 'python-ml', description: 'Python sandbox template', image: 'ubuntu-24.04', cpus: 2, memory_mb: 1024, disk_mb: 8192 }, null, 2);
      if (path === '/v1/nodes/{id}') return JSON.stringify({ status: 'draining', tags: ['maintenance'] }, null, 2);
      if (path === '/v1/sandboxes') return JSON.stringify({ name: 'agent-vm', cpus: 2, memory_mb: 1024 }, null, 2);
      if (path === '/v1/sandboxes/{id}/exec') return JSON.stringify({ command: 'uname -a' }, null, 2);
      if (path === '/v1/browser/{op}' || path === '/v1/sandboxes/{id}/browser/{op}') return JSON.stringify({ url: 'https://example.com' }, null, 2);
      if (path === '/v1/sandboxes/{id}/browser/cdp-token' || path === '/v1/sandboxes/{id}/ssh-token') return JSON.stringify({ ttl_seconds: 300 }, null, 2);
      if (path === '/mcp') return JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'tools/list', params: {} }, null, 2);
      return '{}';
    }

    function saveToken() {
      const val = document.getElementById('drawer-token').value.trim();
      if (val) sessionStorage.setItem(KEY_STORAGE, val);
    }

    function renderChips() {
      const root = document.getElementById('domain-chips');
      root.innerHTML = DOMAINS.map(d =>
        '<button type="button" class="chip ' + (activeDomain === d ? 'active' : '') + '" onclick="setDomain(' + JSON.stringify(d) + ')">' + esc(d) + '</button>'
      ).join('');
    }

    function setDomain(domain) {
      activeDomain = domain;
      renderChips();
      renderEndpoints();
    }

    function renderEndpoints() {
      const q = (document.getElementById('search-input').value || '').trim().toLowerCase();
      const filtered = endpoints.filter(ep => {
        if (activeDomain !== 'All' && ep.domain !== activeDomain) return false;
        if (!q) return true;
        return ep.path.toLowerCase().includes(q)
          || ep.method.toLowerCase().includes(q)
          || ep.summary.toLowerCase().includes(q)
          || ep.domain.toLowerCase().includes(q);
      });

      const root = document.getElementById('endpoints-root');
      if (filtered.length === 0) {
        root.innerHTML = '<div class="card muted">No endpoints match the current filter.</div>';
        return;
      }

      const byDomain = new Map();
      for (const ep of filtered) {
        if (!byDomain.has(ep.domain)) byDomain.set(ep.domain, []);
        byDomain.get(ep.domain).push(ep);
      }

      let html = '';
      for (const domain of DOMAINS.slice(1)) {
        const list = byDomain.get(domain);
        if (!list || list.length === 0) continue;
        html += '<div class="card domain-block">';
        html += '<div class="domain-head"><h2 style="margin:0;">' + esc(domain) + '</h2><span class="pill">' + list.length + '</span></div>';
        for (const ep of list) {
          const isSel = selected.method === ep.method && selected.path === ep.path;
          const badgeClass = ep.isWs ? 'm-ws' : 'm-' + ep.method.toLowerCase();
          const badgeLabel = ep.isWs ? 'WS' : ep.method;
          html += '<div class="ep-row ' + (isSel ? 'selected' : '') + '" onclick="selectEndpoint(' + ep.idx + ')">';
          html += '<span class="method ' + badgeClass + '">' + esc(badgeLabel) + '</span>';
          html += '<div class="ep-meta"><div class="ep-path">' + esc(ep.path) + '</div><div class="ep-summary">' + esc(ep.summary) + '</div></div>';
          html += '</div>';
        }
        html += '</div>';
      }
      root.innerHTML = html;
    }

    function extractPathParams(path) {
      const matches = path.match(/\{([^}]+)\}/g) || [];
      return matches.map(m => m.slice(1, -1));
    }

    function selectEndpoint(idx) {
      const ep = endpoints[idx];
      if (!ep) return;
      selected = ep;
      const badgeEl = document.getElementById('sel-method');
      badgeEl.className = 'method ' + (ep.isWs ? 'm-ws' : 'm-' + ep.method.toLowerCase());
      badgeEl.textContent = ep.isWs ? 'WS' : ep.method;
      document.getElementById('sel-path').textContent = ep.path;
      document.getElementById('sel-summary').textContent = ep.summary;

      const params = extractPathParams(ep.path);
      const wrap = document.getElementById('path-params-wrap');
      const grid = document.getElementById('path-params-grid');
      if (params.length > 0) {
        wrap.classList.remove('hidden');
        grid.innerHTML = params.map(p =>
          '<div><label for="pp-' + esc(p) + '">{' + esc(p) + '}</label>' +
          '<input id="pp-' + esc(p) + '" data-param="' + esc(p) + '" type="text" placeholder="' + esc(p) + '" oninput="updateCurlPreview()"></div>'
        ).join('');
      } else {
        wrap.classList.add('hidden');
        grid.innerHTML = '';
      }

      const hasBody = ep.method === 'POST' || ep.method === 'PUT' || ep.method === 'PATCH';
      document.getElementById('body-wrap').classList.toggle('hidden', !hasBody);
      document.getElementById('drawer-body').value = defaultBodyFor(ep.method, ep.path);
      document.getElementById('ws-note').classList.toggle('hidden', !ep.isWs);
      document.getElementById('drawer-query').value = '';

      renderEndpoints();
      updateCurlPreview();
    }

    function resolvedUrlPath() {
      let p = selected.path;
      document.querySelectorAll('#path-params-grid input[data-param]').forEach(el => {
        const name = el.getAttribute('data-param');
        const val = el.value.trim() || ('<' + name + '>');
        p = p.replace('{' + name + '}', encodeURIComponent(val));
      });
      const qs = document.getElementById('drawer-query').value.trim().replace(/^\?/, '');
      return qs ? (p + '?' + qs) : p;
    }

    function updateCurlPreview() {
      const urlPath = resolvedUrlPath();
      const origin = window.location.origin;
      const mode = document.getElementById('drawer-auth-mode').value;
      const tok = document.getElementById('drawer-token').value.trim();
      const hasBody = selected.method === 'POST' || selected.method === 'PUT' || selected.method === 'PATCH';
      const body = hasBody ? document.getElementById('drawer-body').value.trim() : '';

      if (selected.isWs) {
        const wsOrigin = origin.replace(/^http/, 'ws');
        const authFlag = tok ? " -H 'Authorization: Bearer " + tok + "'" : " -H 'Authorization: Bearer sbk_...'";
        document.getElementById('curl-preview').textContent = 'websocat' + authFlag + ' ' + JSON.stringify(wsOrigin + urlPath);
        return;
      }

      const parts = ['curl -i -X ' + selected.method];
      if (mode !== 'none') {
        const displayTok = tok || (mode === 'x-cdp-token' ? 'sbcdp_v1...' : mode === 'x-node-token' ? 'NODE_TOKEN' : 'sbk_...');
        if (mode === 'x-api-key') parts.push("-H 'X-API-Key: " + displayTok + "'");
        else if (mode === 'bearer') parts.push("-H 'Authorization: Bearer " + displayTok + "'");
        else if (mode === 'x-node-token') parts.push("-H 'X-Node-Token: " + displayTok + "'");
        else if (mode === 'x-cdp-token') parts.push("-H 'X-CDP-Token: " + displayTok + "'");
      }
      if (hasBody && body) {
        parts.push("-H 'Content-Type: application/json'");
        parts.push("-d '" + body.replace(/'/g, "'\\''") + "'");
      }
      parts.push("'" + origin + urlPath + "'");
      document.getElementById('curl-preview').textContent = parts.join(' \\\n  ');
    }

    async function copyCurl() {
      const txt = document.getElementById('curl-preview').textContent;
      const st = document.getElementById('copy-status');
      try {
        await navigator.clipboard.writeText(txt);
        st.textContent = 'Copied!';
        setTimeout(() => { st.textContent = ''; }, 1500);
      } catch (_) {
        st.textContent = 'Copy unavailable';
      }
    }

    async function sendRequest() {
      const urlPath = resolvedUrlPath();
      const mode = document.getElementById('drawer-auth-mode').value;
      const tok = document.getElementById('drawer-token').value.trim();
      const headers = {};
      if (tok && mode !== 'none') {
        if (mode === 'x-api-key') headers['X-API-Key'] = tok;
        else if (mode === 'bearer') headers['Authorization'] = 'Bearer ' + tok;
        else if (mode === 'x-node-token') headers['X-Node-Token'] = tok;
        else if (mode === 'x-cdp-token') headers['X-CDP-Token'] = tok;
      }

      const opts = { method: selected.method, headers };
      const hasBody = selected.method === 'POST' || selected.method === 'PUT' || selected.method === 'PATCH';
      if (hasBody) {
        const rawBody = document.getElementById('drawer-body').value.trim();
        if (rawBody) {
          headers['Content-Type'] = 'application/json';
          opts.body = rawBody;
        }
      }

      const btn = document.getElementById('btn-send');
      btn.disabled = true;
      const started = performance.now();
      try {
        const res = await fetch(urlPath, opts);
        const elapsed = Math.round(performance.now() - started);
        const rawText = await res.text();

        const panel = document.getElementById('response-panel');
        panel.classList.remove('hidden');

        const statusEl = document.getElementById('resp-status');
        statusEl.textContent = res.status + ' ' + (res.statusText || '');
        statusEl.className = 'pill ' + (res.status < 300 ? 'lime' : res.status < 500 ? 'amber' : 'danger');
        document.getElementById('resp-time').textContent = elapsed + ' ms';

        const rlLim = res.headers.get('x-ratelimit-limit');
        const rlRem = res.headers.get('x-ratelimit-remaining');
        const rlEl = document.getElementById('resp-rl');
        if (rlLim !== null) {
          rlEl.textContent = 'RateLimit ' + (rlRem ?? '?') + '/' + rlLim;
          rlEl.classList.remove('hidden');
        } else {
          rlEl.classList.add('hidden');
        }

        const hdrLines = [];
        res.headers.forEach((v, k) => hdrLines.push(k + ': ' + v));
        document.getElementById('resp-headers').textContent = hdrLines.sort().join('\n') || '(none)';

        let formatted = rawText;
        try {
          formatted = JSON.stringify(JSON.parse(rawText), null, 2);
        } catch (_) {}
        document.getElementById('resp-body').textContent = formatted || '(empty response body)';
      } catch (err) {
        const panel = document.getElementById('response-panel');
        panel.classList.remove('hidden');
        const statusEl = document.getElementById('resp-status');
        statusEl.textContent = 'NETWORK ERROR';
        statusEl.className = 'pill danger';
        document.getElementById('resp-headers').textContent = '';
        document.getElementById('resp-body').textContent = String(err && err.message ? err.message : err);
      } finally {
        btn.disabled = false;
      }
    }

    async function loadSpec() {
      const root = document.getElementById('endpoints-root');
      try {
        const res = await fetch('/v1/openapi.json');
        const spec = await res.json();
        document.getElementById('spec-version').textContent = 'OpenAPI ' + (spec.openapi || '3.1.0') + ' · v' + ((spec.info && spec.info.version) || '0.2.0');
        if (spec.info && spec.info.description) {
          document.getElementById('spec-desc').textContent = spec.info.description;
        }
        const rows = [];
        const paths = spec.paths || {};
        for (const [path, ops] of Object.entries(paths)) {
          for (const [m, detail] of Object.entries(ops || {})) {
            const method = m.toUpperCase();
            const isWs = path.endsWith('/terminal') || path.endsWith('/browser/cdp');
            rows.push({
              idx: rows.length,
              method,
              path,
              summary: (detail && detail.summary) || '',
              domain: classifyDomain(path),
              isWs,
            });
          }
        }
        endpoints = rows;
        document.getElementById('endpoint-count').textContent = endpoints.length + ' operations';
        renderChips();
        renderEndpoints();
        if (endpoints.length > 0) {
          selectEndpoint(0);
        }
      } catch (err) {
        root.innerHTML = '<div class="card" style="border-color:var(--danger);color:#fecdd3;">Failed to load /v1/openapi.json: ' + esc(err.message) + '</div>';
      }
    }

    (function boot() {
      const saved = sessionStorage.getItem(KEY_STORAGE);
      if (saved) document.getElementById('drawer-token').value = saved;
      document.getElementById('search-input').addEventListener('input', renderEndpoints);
      loadSpec();
    })();
  </script>
</body>
</html>
"#;
