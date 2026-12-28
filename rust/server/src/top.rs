//! Interactive terminal dashboard (`smortbox top`) ported cleanly to pure Rust.

use std::fmt::Write as _;
use std::io::{self, Read, Write};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use rustix::termios::{OptionalActions, Termios, tcgetattr, tcsetattr};
use serde::Deserialize;

use crate::store::{Sandbox, State};

#[derive(Debug, Clone, Deserialize)]
pub struct TopInfo {
    pub limits: TopLimits,
    pub used: TopUsage,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TopLimits {
    pub max_sandboxes: u32,
    pub cpus: u32,
    pub memory_mb: u32,
    pub max_saved: u32,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TopUsage {
    pub sandboxes: u32,
    pub cpus: u32,
    pub memory_mb: u32,
    pub saved: u32,
}

/// Renders one ANSI frame of `smortbox top` (pure function so it can be unit-tested).
#[must_use]
pub fn render_frame(
    info: &TopInfo,
    sandboxes: &[Sandbox],
    selected: usize,
    status: &str,
) -> String {
    let mut out = String::new();
    // Clear screen & home cursor.
    out.push_str("\x1b[2J\x1b[H");
    out.push_str("\x1b[1;38;2;191;255;0m▀▄ smortbox top\x1b[0m  ");
    out.push_str("\x1b[38;2;139;152;173m[n] new  [p] pause/resume  [f] fork  [d] delete  [r] refresh  [q] quit\x1b[0m\r\n");
    out.push_str(
        "────────────────────────────────────────────────────────────────────────────────\r\n",
    );
    let _ = write!(
        out,
        "  Boxes: {} {}/{}   CPUs: {} {}/{}   RAM: {} {}/{} MB   Saved: {}/{}\r\n\r\n",
        bar(info.used.sandboxes, info.limits.max_sandboxes, 10),
        info.used.sandboxes,
        info.limits.max_sandboxes,
        bar(info.used.cpus, info.limits.cpus, 10),
        info.used.cpus,
        info.limits.cpus,
        bar(info.used.memory_mb, info.limits.memory_mb, 10),
        info.used.memory_mb,
        info.limits.memory_mb,
        info.used.saved,
        info.limits.max_saved,
    );
    out.push_str("  SEL  ID            NAME                STATE     IMAGE       SIZE\r\n");
    if sandboxes.is_empty() {
        out.push_str("       (no sandboxes — press 'n' to create one)\r\n");
    } else {
        for (idx, sb) in sandboxes.iter().enumerate() {
            let marker = if idx == selected {
                "\x1b[1;38;2;191;255;0m▶\x1b[0m"
            } else {
                " "
            };
            let state_color = match sb.state {
                State::Running => "\x1b[38;2;74;222;128m",
                State::Paused | State::Pausing => "\x1b[38;2;251;191;36m",
                State::Failed => "\x1b[38;2;248;113;113m",
                _ => "\x1b[38;2;34;211;238m",
            };
            let short_id = &sb.id[..sb.id.len().min(12)];
            let name = if sb.name.is_empty() {
                "-"
            } else {
                sb.name.as_str()
            };
            let _ = write!(
                out,
                "   {marker}   {short_id:<12}  {name:<18}  {state_color}{:<8}\x1b[0m  {:<10}  {}vCPU/{}MB\r\n",
                sb.state.as_str(),
                sb.image,
                sb.cpus,
                sb.memory_mb,
            );
        }
    }
    if !status.is_empty() {
        let _ = write!(out, "\r\n  \x1b[38;2;34;211;238m> {status}\x1b[0m\r\n");
    }
    out
}

fn bar(used: u32, max: u32, width: usize) -> String {
    let filled = if max == 0 {
        0
    } else {
        usize::try_from((u64::from(used) * width as u64) / u64::from(max))
            .unwrap_or(width)
            .min(width)
    };
    let mut s = String::with_capacity(width + 2);
    s.push('[');
    for i in 0..width {
        s.push(if i < filled { '█' } else { '░' });
    }
    s.push(']');
    s
}

struct RawGuard(Termios);

impl RawGuard {
    fn enter() -> io::Result<Self> {
        let stdin = io::stdin();
        let old = tcgetattr(&stdin).map_err(io::Error::from)?;
        let mut raw = old.clone();
        raw.make_raw();
        // Set non-blocking read timeout (100ms) for smooth polling.
        raw.special_codes[rustix::termios::SpecialCodeIndex::VMIN] = 0;
        raw.special_codes[rustix::termios::SpecialCodeIndex::VTIME] = 1;
        tcsetattr(&stdin, OptionalActions::Now, &raw).map_err(io::Error::from)?;
        Ok(Self(old))
    }
}

impl Drop for RawGuard {
    fn drop(&mut self) {
        let stdin = io::stdin();
        let _ = tcsetattr(&stdin, OptionalActions::Now, &self.0);
        let _ = io::stdout().write_all(b"\x1b[?25h\x1b[0m\r\n");
        let _ = io::stdout().flush();
    }
}

/// Runs the interactive `smortbox top` dashboard against `url`.
///
/// # Errors
/// Fails if the server cannot be reached or stdout cannot be written.
#[allow(clippy::too_many_lines)]
pub fn run(url: &str, key: &str) -> Result<ExitCode, String> {
    let agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(10)))
        .max_redirects(0)
        .http_status_as_error(false)
        .build()
        .new_agent();
    let fetch = |path: &str| -> Result<Vec<u8>, String> {
        let full = format!("{}{path}", url.trim_end_matches('/'));
        let resp = agent
            .get(&full)
            .header("Authorization", &format!("Bearer {key}"))
            .call()
            .map_err(|e| e.to_string())?;
        if resp.status().as_u16() >= 400 {
            return Err(format!("HTTP {}", resp.status()));
        }
        resp.into_body().read_to_vec().map_err(|e| e.to_string())
    };
    let post = |path: &str, body: &str| -> Result<(), String> {
        let full = format!("{}{path}", url.trim_end_matches('/'));
        let resp = agent
            .post(&full)
            .header("Authorization", &format!("Bearer {key}"))
            .header("Content-Type", "application/json")
            .send(body.as_bytes())
            .map_err(|e| e.to_string())?;
        if resp.status().as_u16() >= 400 {
            return Err(format!("HTTP {}", resp.status()));
        }
        Ok(())
    };
    let delete = |path: &str| -> Result<(), String> {
        let full = format!("{}{path}", url.trim_end_matches('/'));
        let resp = agent
            .delete(&full)
            .header("Authorization", &format!("Bearer {key}"))
            .call()
            .map_err(|e| e.to_string())?;
        if resp.status().as_u16() >= 400 {
            return Err(format!("HTTP {}", resp.status()));
        }
        Ok(())
    };

    let _raw = RawGuard::enter().map_err(|e| format!("failed to enter raw terminal: {e}"))?;
    let mut stdout = io::stdout();
    let _ = stdout.write_all(b"\x1b[?25l");
    let mut selected: usize = 0;
    let mut status = String::from("Connected");
    let mut last_poll = Instant::now()
        .checked_sub(Duration::from_secs(5))
        .unwrap_or_else(Instant::now);
    let mut info = TopInfo {
        limits: TopLimits {
            max_sandboxes: 0,
            cpus: 0,
            memory_mb: 0,
            max_saved: 0,
        },
        used: TopUsage {
            sandboxes: 0,
            cpus: 0,
            memory_mb: 0,
            saved: 0,
        },
    };
    let mut sandboxes: Vec<Sandbox> = Vec::new();
    let mut stdin = io::stdin();
    let mut buf = [0u8; 8];

    loop {
        if last_poll.elapsed() >= Duration::from_secs(1) {
            if let Ok(bytes) = fetch("/v1/server")
                && let Ok(parsed) = serde_json::from_slice::<TopInfo>(&bytes)
            {
                info = parsed;
            }
            if let Ok(bytes) = fetch("/v1/sandboxes")
                && let Ok(parsed) = serde_json::from_slice::<Vec<Sandbox>>(&bytes)
            {
                sandboxes = parsed;
                if selected >= sandboxes.len() {
                    selected = sandboxes.len().saturating_sub(1);
                }
            }
            last_poll = Instant::now();
            let frame = render_frame(&info, &sandboxes, selected, &status);
            let _ = stdout.write_all(frame.as_bytes());
            let _ = stdout.flush();
        }

        if let Ok(n @ 1..) = stdin.read(&mut buf) {
            let force_refresh = match buf[0] {
                b'q' | 3 => return Ok(ExitCode::SUCCESS),
                b'j' => {
                    if !sandboxes.is_empty() {
                        selected = (selected + 1).min(sandboxes.len() - 1);
                    }
                    true
                }
                b'k' => {
                    selected = selected.saturating_sub(1);
                    true
                }
                b'r' => {
                    status = "Refreshed".into();
                    true
                }
                b'n' => {
                    status = match post("/v1/sandboxes", "{}") {
                        Ok(()) => "Created new sandbox".into(),
                        Err(e) => format!("Create failed: {e}"),
                    };
                    true
                }
                b'p' => {
                    if let Some(sb) = sandboxes.get(selected) {
                        let (path, label) = if sb.state == State::Paused {
                            (format!("/v1/sandboxes/{}/resume", sb.id), "Resumed")
                        } else {
                            (format!("/v1/sandboxes/{}/pause", sb.id), "Paused")
                        };
                        status = match post(&path, "{}") {
                            Ok(()) => format!("{label} {}", &sb.id[..sb.id.len().min(12)]),
                            Err(e) => format!("{label} failed: {e}"),
                        };
                    }
                    true
                }
                b'f' => {
                    if let Some(sb) = sandboxes.get(selected) {
                        status =
                            match post(&format!("/v1/sandboxes/{}/fork", sb.id), "{\"count\":1}") {
                                Ok(()) => format!("Forked {}", &sb.id[..sb.id.len().min(12)]),
                                Err(e) => format!("Fork failed: {e}"),
                            };
                    }
                    true
                }
                b'd' => {
                    if let Some(sb) = sandboxes.get(selected) {
                        status = match delete(&format!("/v1/sandboxes/{}", sb.id)) {
                            Ok(()) => format!("Deleted {}", &sb.id[..sb.id.len().min(12)]),
                            Err(e) => format!("Delete failed: {e}"),
                        };
                    }
                    true
                }
                27 if n >= 3 && buf[1] == b'[' => {
                    match buf[2] {
                        b'B' if !sandboxes.is_empty() => {
                            selected = (selected + 1).min(sandboxes.len() - 1);
                        }
                        b'A' => selected = selected.saturating_sub(1),
                        _ => {}
                    }
                    true
                }
                _ => false,
            };
            if force_refresh {
                last_poll = Instant::now()
                    .checked_sub(Duration::from_secs(5))
                    .unwrap_or_else(Instant::now);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_dashboard_frame() {
        let info = TopInfo {
            limits: TopLimits {
                max_sandboxes: 5,
                cpus: 16,
                memory_mb: 8192,
                max_saved: 10,
            },
            used: TopUsage {
                sandboxes: 1,
                cpus: 2,
                memory_mb: 1024,
                saved: 1,
            },
        };
        let sb = Sandbox {
            id: "abcdef1234567890".into(),
            name: "agent-1".into(),
            state: State::Running,
            reason: String::new(),
            created_at: "2026-12-28T00:00:00Z".into(),
            expires_at: "2026-12-28T01:00:00Z".into(),
            image: "agent-browser".into(),
            cpus: 2,
            memory_mb: 1024,
            internet: true,
            allow_hosts: Vec::new(),
            secrets: Vec::new(),
            pause_on_timeout: false,
        };
        let frame = render_frame(&info, &[sb], 0, "Ready");
        assert!(frame.contains("smortbox top"));
        assert!(frame.contains("agent-1"));
        assert!(frame.contains("agent-browser"));
        assert!(frame.contains("Ready"));
    }
}
