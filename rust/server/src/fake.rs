//! A backend for tests, which needs nothing from the machine.

use std::collections::{BTreeMap, HashMap};
use std::io;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use smortbox_agent::protocol::{
    BrowserAction, DesktopAction, ErrorKind, FileEntry, MAX_CHUNK_BYTES, Process, Request,
    Response, TerminalFrame, read_message, write_message,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use tokio_tungstenite::tungstenite::protocol::{Role, WebSocketConfig};

use crate::cdp::CDP_PORT;
use crate::orchestrator::{Orchestrator, Stream, VmError, VmSpec};

/// The files in each fake sandbox.
type FakeFiles = HashMap<String, BTreeMap<String, Vec<u8>>>;

/// Minimal valid 1x1 PNG image returned by fake Blood Browser screenshot calls.
const FAKE_PNG: &[u8] = &[
    0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, b'I', b'H', b'D', b'R',
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00, 0x00, 0x90, 0x77, 0x53,
    0xde, 0x00, 0x00, 0x00, 0x0c, b'I', b'D', b'A', b'T', 0x08, 0xd7, 0x63, 0xf8, 0xcf, 0xc0, 0x00,
    0x00, 0x03, 0x01, 0x01, 0x00, 0x18, 0xdd, 0x8d, 0xb0, 0x00, 0x00, 0x00, 0x00, b'I', b'E', b'N',
    b'D', 0xae, 0x42, 0x60, 0x82,
];

/// Minimal valid PDF document returned by fake Blood Browser PDF calls.
const FAKE_PDF: &[u8] = b"%PDF-1.4\n1 0 obj<<>>endobj\ntrailer<<>>\n%%EOF\n";

#[derive(Clone)]
struct FakeBrowserState {
    running: bool,
    modes: Vec<String>,
}

impl Default for FakeBrowserState {
    fn default() -> Self {
        Self {
            running: true,
            modes: vec!["http".into()],
        }
    }
}

/// Keeps sandboxes in memory. Files work, but commands are only echoed, never run.
#[derive(Clone, Default)]
pub struct FakeOrchestrator {
    files: Arc<Mutex<FakeFiles>>,
    saved: Arc<Mutex<FakeFiles>>,
    programs: Arc<Mutex<HashMap<String, Vec<Process>>>>,
    browsers: Arc<Mutex<HashMap<String, FakeBrowserState>>>,
}

impl FakeOrchestrator {
    fn sandboxes(&self) -> MutexGuard<'_, FakeFiles> {
        self.files.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn saves(&self) -> MutexGuard<'_, FakeFiles> {
        self.saved.lock().unwrap_or_else(PoisonError::into_inner)
    }

    #[allow(clippy::too_many_lines)]
    fn answer(&self, id: &str, request: Request, body: Vec<u8>) -> (Response, Vec<u8>) {
        let mut sandboxes = self.sandboxes();
        let missing = |message: &str| {
            let message = message.to_owned();
            (
                Response::Error {
                    kind: ErrorKind::NotFound,
                    message,
                },
                Vec::new(),
            )
        };
        let Some(files) = sandboxes.get_mut(id) else {
            return missing("no such sandbox");
        };
        match request {
            Request::Exec(command) => {
                let text = if command.argv.is_empty() {
                    format!("fake: {}\n", command.command)
                } else {
                    format!("fake-argv: {}\n", command.argv.join(" "))
                };
                let stdout = text.into_bytes();
                let response = Response::Exec {
                    exit_code: Some(0),
                    timed_out: false,
                    truncated: false,
                    stdout_bytes: stdout.len(),
                };
                (response, stdout)
            }
            Request::ReadFile { path } => match files.get(&path) {
                Some(body) => (Response::File, body.clone()),
                None => missing("no such file"),
            },
            Request::WriteFile { path } => {
                files.insert(path, body);
                (Response::Written, Vec::new())
            }
            Request::ReadFileChunk {
                path,
                offset,
                max_bytes,
            } => match files.get(&path) {
                Some(content) => {
                    let total_bytes = content.len() as u64;
                    let start = usize::try_from(offset)
                        .unwrap_or(content.len())
                        .min(content.len());
                    let limit = (max_bytes as usize).clamp(1, MAX_CHUNK_BYTES);
                    let end = start.saturating_add(limit).min(content.len());
                    let chunk = content[start..end].to_vec();
                    let eof = end >= content.len();
                    (Response::FileChunk { eof, total_bytes }, chunk)
                }
                None => missing("no such file"),
            },
            Request::WriteFileChunk {
                path,
                offset,
                truncate,
            } => {
                let entry = files.entry(path).or_default();
                if truncate {
                    entry.clear();
                }
                let start = usize::try_from(offset).unwrap_or(entry.len());
                if start > entry.len() {
                    entry.resize(start, 0);
                }
                let end = start.saturating_add(body.len());
                if end > entry.len() {
                    entry.resize(end, 0);
                }
                entry[start..end].copy_from_slice(&body);
                (Response::Written, Vec::new())
            }
            Request::Desktop(action) => match action {
                DesktopAction::Screenshot => {
                    // Minimal valid 1x1 PNG header bytes for fake desktop testing.
                    let png = b"\x89PNG\r\n\x1a\nfake-smortbox-desktop".to_vec();
                    (
                        Response::Desktop {
                            ok: true,
                            details: "image/png".into(),
                        },
                        png,
                    )
                }
                other => (
                    Response::Desktop {
                        ok: true,
                        details: format!("fake desktop action ok: {other:?}"),
                    },
                    Vec::new(),
                ),
            },
            Request::Browser(action) => self.answer_browser(id, action, &body),
            Request::ListFiles { path } => {
                if files.contains_key(&path) {
                    let message = "not a folder".to_owned();
                    let kind = ErrorKind::Invalid;
                    return (Response::Error { kind, message }, Vec::new());
                }
                let folder = format!("{}/", path.trim_end_matches('/'));
                // The same folder can hold many files, so a map lists it once.
                let entries: BTreeMap<_, _> = files
                    .iter()
                    .filter_map(|(path, body)| {
                        let rest = path.strip_prefix(&folder)?;
                        let (name, is_dir) = match rest.split_once('/') {
                            Some((name, _)) => (name.to_owned(), true),
                            None => (rest.to_owned(), false),
                        };
                        let bytes = if is_dir { 0 } else { body.len() as u64 };
                        Some((
                            name.clone(),
                            FileEntry {
                                name,
                                is_dir,
                                bytes,
                            },
                        ))
                    })
                    .collect();
                if entries.is_empty() && folder != "/" {
                    return missing("no such folder");
                }
                let entries = entries.into_values().collect();
                (Response::Files { entries }, Vec::new())
            }
            Request::Terminal { .. } => (Response::Started, Vec::new()),
            Request::Connect { port } if port == CDP_PORT => {
                let browsers = self.browsers.lock().unwrap_or_else(PoisonError::into_inner);
                let running = browsers.get(id).is_none_or(|state| state.running);
                if running {
                    (Response::Started, Vec::new())
                } else {
                    let message = format!("nothing listens on port {port} of a fake sandbox");
                    let kind = ErrorKind::Invalid;
                    (Response::Error { kind, message }, Vec::new())
                }
            }
            Request::Connect { port } => {
                let message = format!("nothing listens on port {port} of a fake sandbox");
                let kind = ErrorKind::Invalid;
                (Response::Error { kind, message }, Vec::new())
            }
            request => self
                .answer_programs(id, request)
                .unwrap_or_else(|| missing("no such process")),
        }
    }
}

impl FakeOrchestrator {
    fn answer_browser(&self, id: &str, action: BrowserAction, body: &[u8]) -> (Response, Vec<u8>) {
        let mut browsers = self.browsers.lock().unwrap_or_else(PoisonError::into_inner);
        match action {
            BrowserAction::Start { modes } => {
                let modes = if modes.is_empty() {
                    vec!["http".into()]
                } else {
                    modes
                };
                let state = FakeBrowserState {
                    running: true,
                    modes,
                };
                let payload = fake_browser_status_json(&state);
                browsers.insert(id.to_owned(), state);
                browser_json(200, &payload)
            }
            BrowserAction::Stop => {
                let state = FakeBrowserState {
                    running: false,
                    modes: Vec::new(),
                };
                let payload = fake_browser_status_json(&state);
                browsers.insert(id.to_owned(), state);
                browser_json(200, &payload)
            }
            BrowserAction::Status => {
                let state = browsers.get(id).cloned().unwrap_or_default();
                let payload = fake_browser_status_json(&state);
                browser_json(200, &payload)
            }
            BrowserAction::Request { path, .. } => {
                let entry = browsers.entry(id.to_owned()).or_default();
                if !entry.running {
                    entry.running = true;
                    if entry.modes.is_empty() {
                        entry.modes.push("http".into());
                    }
                }
                drop(browsers);
                fake_browser_api(&path, body)
            }
        }
    }

    /// Every fake program prints its command and ends.
    fn answer_programs(&self, id: &str, request: Request) -> Option<(Response, Vec<u8>)> {
        let mut programs = self.programs.lock().unwrap_or_else(PoisonError::into_inner);
        let all = programs.entry(id.to_owned()).or_default();
        let find = |id: u32| all.iter().find(|program| program.id == id).cloned();
        Some(match request {
            Request::StartProcess(command) => {
                let program = Process {
                    id: u32::try_from(all.len()).ok()? + 1,
                    command: command.command,
                    running: false,
                    exit_code: Some(0),
                };
                all.push(program.clone());
                (Response::Process(program), Vec::new())
            }
            Request::ListProcesses => (Response::Processes { all: all.clone() }, Vec::new()),
            Request::StopProcess { id } => (Response::Process(find(id)?), Vec::new()),
            Request::ReadProcess { id, offset, .. } => {
                let process = find(id)?;
                let output = format!("fake: {}\n", process.command).into_bytes();
                let skip = usize::try_from(offset).ok()?.min(output.len());
                let new = output[skip..].to_vec();
                (Response::ProcessOutput { process, offset }, new)
            }
            _ => return None,
        })
    }
}

fn missing() -> VmError {
    VmError("no such sandbox".into())
}

fn fake_browser_status_json(state: &FakeBrowserState) -> Value {
    json!({
        "engine": "blood-browser",
        "running": state.running,
        "version": "v0.1.1-fake",
        "http_port": 9222,
        "mcp_port": 9223,
        "cdp_port": 9224,
        "modes": state.modes,
    })
}

fn browser_json(status: u16, value: &Value) -> (Response, Vec<u8>) {
    let bytes = serde_json::to_vec(value).unwrap_or_default();
    let details = String::from_utf8_lossy(&bytes).into_owned();
    (
        Response::Browser {
            ok: (200..300).contains(&status),
            status,
            content_type: "application/json".into(),
            details,
        },
        bytes,
    )
}

fn fake_browser_api(path: &str, body: &[u8]) -> (Response, Vec<u8>) {
    let req_json: Option<Value> = serde_json::from_slice(body).ok();
    let url = req_json
        .as_ref()
        .and_then(|v| v.get("url"))
        .and_then(Value::as_str)
        .unwrap_or("https://example.com");
    let route = path.split_once('?').map_or(path, |(head, _)| head);
    match route {
        "/v1/screenshot" => (
            Response::Browser {
                ok: true,
                status: 200,
                content_type: "image/png".into(),
                details: "image/png".into(),
            },
            FAKE_PNG.to_vec(),
        ),
        "/v1/pdf" => (
            Response::Browser {
                ok: true,
                status: 200,
                content_type: "application/pdf".into(),
                details: "application/pdf".into(),
            },
            FAKE_PDF.to_vec(),
        ),
        other => {
            let (status, payload) = fake_browser_json_route(other, url);
            browser_json(status, &payload)
        }
    }
}

fn fake_browser_json_route(route: &str, url: &str) -> (u16, Value) {
    const HTML: &str = "<!doctype html><html><head><title>Example Domain</title></head><body><h1>Example Domain</h1></body></html>";
    let body = match route {
        "/v1/markdown" => json!({
            "engine": "blood-browser", "url": url, "title": "Example Domain",
            "markdown": "# Example Domain\n\nRendered by Blood Browser.\n",
        }),
        "/v1/html" => json!({ "engine": "blood-browser", "url": url, "html": HTML }),
        "/v1/text" => json!({
            "engine": "blood-browser", "url": url,
            "text": "Example Domain\nRendered by Blood Browser.",
        }),
        "/v1/links" => json!({
            "engine": "blood-browser", "url": url,
            "links": [{ "href": "https://www.iana.org/domains/example", "text": "More information..." }],
        }),
        "/v1/metadata" => json!({
            "engine": "blood-browser", "url": url, "title": "Example Domain",
            "description": "Fake Blood Browser metadata", "lang": "en",
        }),
        "/v1/tables" => json!({
            "engine": "blood-browser", "url": url,
            "tables": [{ "headers": ["Key", "Value"], "rows": [["Engine", "blood-browser"]] }],
        }),
        "/v1/extract" => json!({
            "engine": "blood-browser", "url": url, "data": { "title": "Example Domain" },
        }),
        "/v1/evaluate" => json!({
            "engine": "blood-browser", "url": url, "result": "Example Domain",
        }),
        "/v1/render" => json!({
            "engine": "blood-browser", "url": url, "status": 200,
            "title": "Example Domain", "html": HTML,
        }),
        "/health" | "/ready" => json!({ "ok": true, "engine": "blood-browser" }),
        "/openapi.json" => json!({
            "openapi": "3.1.0", "info": { "title": "Blood Browser", "version": "0.1.1" },
        }),
        other => return (404, json!({ "error": "not_found", "path": other })),
    };
    (200, body)
}

impl Orchestrator for FakeOrchestrator {
    async fn start(&self, spec: &VmSpec) -> Result<(), VmError> {
        let files = match &spec.snapshot {
            Some(snapshot) => self.saves().get(snapshot).cloned().ok_or_else(missing)?,
            None => BTreeMap::new(),
        };
        // Like a real backend, so that starting too much from it is noticed.
        if let Some(snapshot) = spec.snapshot.as_ref().filter(|_| spec.last_use) {
            self.saves().remove(snapshot);
        }
        self.sandboxes().insert(spec.id.clone(), files);
        Ok(())
    }

    async fn stop(&self, id: &str) -> Result<(), VmError> {
        self.sandboxes().remove(id);
        self.saves().remove(id);
        let mut programs = self.programs.lock().unwrap_or_else(PoisonError::into_inner);
        programs.remove(id);
        let mut browsers = self.browsers.lock().unwrap_or_else(PoisonError::into_inner);
        browsers.remove(id);
        Ok(())
    }

    fn can_filter(&self) -> bool {
        true
    }

    fn can_save(&self) -> bool {
        true
    }

    async fn pause(&self, id: &str) -> Result<(), VmError> {
        let files = self.sandboxes().remove(id).ok_or_else(missing)?;
        self.saves().insert(id.to_owned(), files);
        Ok(())
    }

    async fn resume(&self, spec: &VmSpec) -> Result<(), VmError> {
        let files = self.saves().remove(&spec.id).ok_or_else(missing)?;
        self.sandboxes().insert(spec.id.clone(), files);
        Ok(())
    }

    async fn snapshot(&self, id: &str, snapshot: &str) -> Result<(), VmError> {
        let files = self.sandboxes().get(id).cloned().ok_or_else(missing)?;
        self.saves().insert(snapshot.to_owned(), files);
        Ok(())
    }

    async fn saved(&self) -> Result<Vec<String>, VmError> {
        Ok(self.saves().keys().cloned().collect())
    }

    async fn delete_saved(&self, id: &str) -> Result<(), VmError> {
        self.saves().remove(id);
        Ok(())
    }

    async fn list(&self) -> Result<Vec<String>, VmError> {
        Ok(self.sandboxes().keys().cloned().collect())
    }

    async fn images(&self) -> Result<Vec<String>, VmError> {
        Ok(vec!["default".into()])
    }

    async fn connect(&self, id: &str) -> Result<Box<dyn Stream>, VmError> {
        let (here, mut there) = tokio::io::duplex(64 * 1024);
        let fake = self.clone();
        let id = id.to_owned();
        tokio::spawn(async move {
            let (request, body) = read_message(&mut there).await?;
            let is_terminal = matches!(request, Request::Terminal { .. });
            let is_cdp = matches!(request, Request::Connect { port } if port == CDP_PORT);
            let (response, body) = fake.answer(&id, request, body);
            let started = matches!(response, Response::Started);
            write_message(&mut there, &response, &body).await?;
            // A fake terminal only repeats what is typed.
            if is_terminal && started {
                loop {
                    if let typed @ TerminalFrame::Data(_) = TerminalFrame::read(&mut there).await? {
                        typed.write(&mut there).await?;
                    }
                }
            }
            if is_cdp && started {
                serve_fake_cdp(there).await?;
            }
            io::Result::Ok(())
        });
        Ok(Box::new(here))
    }
}

const FAKE_CDP_MAX_HEADER_BYTES: usize = 64 * 1024;
const FAKE_CDP_MAX_MESSAGE_BYTES: usize = 4 * 1024 * 1024;

/// In-process mock Blood Browser CDP HTTP + RFC 6455 WebSocket responder for port `9224`.
async fn serve_fake_cdp(mut stream: tokio::io::DuplexStream) -> io::Result<()> {
    let mut raw = Vec::new();
    let mut chunk = [0u8; 4096];
    let header_end = loop {
        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos;
        }
        if raw.len() >= FAKE_CDP_MAX_HEADER_BYTES {
            return write_fake_http(
                &mut stream,
                "431 Request Header Fields Too Large",
                &json!({
                    "error": "headers_too_large"
                }),
            )
            .await;
        }
        let n = stream.read(&mut chunk).await?;
        if n == 0 {
            return Ok(());
        }
        raw.extend_from_slice(&chunk[..n]);
    };

    let head = std::str::from_utf8(&raw[..header_end])
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid utf-8 headers"))?;
    let leftover = raw[header_end + 4..].to_vec();
    let mut lines = head.split("\r\n");
    let request_line = lines.next().unwrap_or_default();
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or_default();
    let target = parts.next().unwrap_or_default();
    let route = target.split_once('?').map_or(target, |(head, _)| head);

    let mut is_ws_upgrade = false;
    let mut ws_key: Option<&str> = None;
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            let value = value.trim();
            if name.eq_ignore_ascii_case("upgrade") && value.eq_ignore_ascii_case("websocket") {
                is_ws_upgrade = true;
            } else if name.eq_ignore_ascii_case("sec-websocket-key") {
                ws_key = Some(value);
            }
        }
    }

    if method == "GET"
        && is_ws_upgrade
        && let Some(key) = ws_key
    {
        return serve_fake_cdp_ws(stream, key, leftover).await;
    }

    if method != "GET" {
        return write_fake_http(
            &mut stream,
            "405 Method Not Allowed",
            &json!({ "error": "method_not_allowed" }),
        )
        .await;
    }

    match route {
        "/json/version" => {
            let body = json!({
                "Browser": "BloodBrowser/0.1.1-fake",
                "Protocol-Version": "1.3",
                "User-Agent": "Mozilla/5.0 (X11; Linux x86_64) BloodBrowser/0.1.1",
                "V8-Version": "quickjs-ng",
                "WebKit-Version": "blood-browser/0.1.1",
                "webSocketDebuggerUrl": format!("ws://127.0.0.1:{CDP_PORT}/devtools/browser"),
            });
            write_fake_http(&mut stream, "200 OK", &body).await
        }
        "/json/list" | "/json" => {
            let body = json!([
                {
                    "description": "",
                    "id": "blood-page-1",
                    "title": "Blood Browser",
                    "type": "page",
                    "url": "about:blank",
                    "webSocketDebuggerUrl": format!("ws://127.0.0.1:{CDP_PORT}/devtools/page/blood-page-1"),
                }
            ]);
            write_fake_http(&mut stream, "200 OK", &body).await
        }
        _ => {
            write_fake_http(
                &mut stream,
                "404 Not Found",
                &json!({ "error": "not_found" }),
            )
            .await
        }
    }
}

async fn write_fake_http(
    stream: &mut tokio::io::DuplexStream,
    status: &str,
    payload: &Value,
) -> io::Result<()> {
    let body = serde_json::to_vec(payload).unwrap_or_default();
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes()).await?;
    stream.write_all(&body).await?;
    stream.flush().await
}

async fn serve_fake_cdp_ws(
    mut stream: tokio::io::DuplexStream,
    ws_key: &str,
    leftover: Vec<u8>,
) -> io::Result<()> {
    let accept = derive_accept_key(ws_key.as_bytes());
    let handshake = format!(
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
    );
    stream.write_all(handshake.as_bytes()).await?;
    stream.flush().await?;

    let config = WebSocketConfig::default()
        .max_message_size(Some(FAKE_CDP_MAX_MESSAGE_BYTES))
        .max_frame_size(Some(FAKE_CDP_MAX_MESSAGE_BYTES));
    let mut ws =
        WebSocketStream::from_partially_read(stream, leftover, Role::Server, Some(config)).await;

    while let Some(Ok(message)) = ws.next().await {
        match message {
            WsMessage::Text(text) => {
                let reply = fake_cdp_rpc(text.as_str());
                if ws.send(WsMessage::text(reply.to_string())).await.is_err() {
                    break;
                }
            }
            WsMessage::Ping(payload) => {
                if ws.send(WsMessage::Pong(payload)).await.is_err() {
                    break;
                }
            }
            WsMessage::Close(frame) => {
                let _ = ws.send(WsMessage::Close(frame)).await;
                let _ = ws.close(None).await;
                break;
            }
            WsMessage::Binary(_) | WsMessage::Pong(_) | WsMessage::Frame(_) => {}
        }
    }
    Ok(())
}

fn fake_cdp_rpc(raw: &str) -> Value {
    let Ok(request) = serde_json::from_str::<Value>(raw) else {
        return json!({
            "error": { "code": -32700, "message": "Parse error" }
        });
    };
    let id = request.get("id").cloned().unwrap_or_else(|| json!(0));
    let method = request
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or_default();

    match method {
        "Browser.getVersion" => json!({
            "id": id,
            "result": {
                "protocolVersion": "1.3",
                "product": "BloodBrowser/0.1.1-fake",
                "revision": "fake",
                "userAgent": "Mozilla/5.0 (X11; Linux x86_64) BloodBrowser/0.1.1",
                "jsVersion": "quickjs-ng",
            }
        }),
        "Target.getTargets" => json!({
            "id": id,
            "result": {
                "targetInfos": [
                    {
                        "targetId": "blood-page-1",
                        "type": "page",
                        "title": "Blood Browser",
                        "url": "about:blank",
                        "attached": false,
                        "canAccessOpener": false,
                    }
                ]
            }
        }),
        "Runtime.evaluate" => {
            let expression = request
                .get("params")
                .and_then(|params| params.get("expression"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            json!({
                "id": id,
                "result": {
                    "result": fake_eval_expression(expression)
                }
            })
        }
        _ => json!({
            "id": id,
            "result": {
                "ok": true,
                "engine": "blood-browser",
            }
        }),
    }
}

fn fake_eval_expression(expression: &str) -> Value {
    let trimmed = expression.trim();
    if let Ok(number) = trimmed.parse::<i64>() {
        return json!({
            "type": "number",
            "value": number,
            "description": number.to_string(),
        });
    }
    if let Some((lhs, rhs)) = trimmed.split_once('+')
        && let (Ok(a), Ok(b)) = (lhs.trim().parse::<i64>(), rhs.trim().parse::<i64>())
    {
        let sum = a.saturating_add(b);
        return json!({
            "type": "number",
            "value": sum,
            "description": sum.to_string(),
        });
    }
    match trimmed {
        "true" => json!({ "type": "boolean", "value": true }),
        "false" => json!({ "type": "boolean", "value": false }),
        _ => json!({
            "type": "string",
            "value": trimmed,
            "description": trimmed,
        }),
    }
}
