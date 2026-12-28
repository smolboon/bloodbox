//! Graphical desktop & computer-use controller inside `agent-browser` / `android` sandboxes.

use std::io;
use std::process::Stdio;
use std::time::Duration;

use tokio::process::Command;
use tokio::time::timeout;

use crate::protocol::{DesktopAction, MAX_FILE_BYTES, Reply, Response};

const HELPER: &str = "/usr/local/bin/smortbox-desktop";
const ACTION_TIMEOUT: Duration = Duration::from_secs(30);

pub async fn run(action: DesktopAction) -> io::Result<Reply> {
    let args: Vec<String> = match action {
        DesktopAction::Start { width, height } => {
            vec!["start".into(), width.to_string(), height.to_string()]
        }
        DesktopAction::Stop => vec!["stop".into()],
        DesktopAction::Screenshot => vec!["screenshot".into()],
        DesktopAction::Click { x, y, button } => {
            vec![
                "click".into(),
                x.to_string(),
                y.to_string(),
                button.to_string(),
            ]
        }
        DesktopAction::Type { text } => vec!["type".into(), text],
        DesktopAction::Key { key } => vec!["key".into(), key],
        DesktopAction::Scroll { dx, dy } => {
            vec!["scroll".into(), dx.to_string(), dy.to_string()]
        }
    };
    let is_screenshot = args.first().is_some_and(|a| a == "screenshot");
    let mut cmd = Command::new(HELPER);
    cmd.args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let output = timeout(ACTION_TIMEOUT, cmd.output())
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "desktop action timed out"))?
        .map_err(|err| {
            if err.kind() == io::ErrorKind::NotFound {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "desktop helper is not installed in this template; use the agent-browser or android template",
                )
            } else {
                err
            }
        })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        return Ok(Reply {
            response: Response::Desktop {
                ok: false,
                details: if stderr.is_empty() {
                    format!("desktop helper exited with {}", output.status)
                } else {
                    stderr
                },
            },
            body: Vec::new(),
        });
    }
    if is_screenshot {
        if output.stdout.len() > MAX_FILE_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::FileTooLarge,
                "screenshot exceeds maximum frame size",
            ));
        }
        Ok(Reply {
            response: Response::Desktop {
                ok: true,
                details: "image/png".into(),
            },
            body: output.stdout,
        })
    } else {
        let details = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        Ok(Reply {
            response: Response::Desktop { ok: true, details },
            body: Vec::new(),
        })
    }
}
