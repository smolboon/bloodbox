//! A backend for tests, which needs nothing from the machine.

use std::collections::{BTreeMap, HashMap};
use std::io;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde_json::{Value, json};
use smortbox_agent::protocol::{
    BrowserAction, DesktopAction, ErrorKind, FileEntry, MAX_CHUNK_BYTES, Process, Request,
    Response, TerminalFrame, read_message, write_message,
};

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
            let (response, body) = fake.answer(&id, request, body);
            write_message(&mut there, &response, &body).await?;
            // A fake terminal only repeats what is typed.
            if is_terminal {
                loop {
                    if let typed @ TerminalFrame::Data(_) = TerminalFrame::read(&mut there).await? {
                        typed.write(&mut there).await?;
                    }
                }
            }
            io::Result::Ok(())
        });
        Ok(Box::new(here))
    }
}
