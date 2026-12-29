//! Headless Blood Browser lifecycle controller and loopback HTTP client inside sandboxes.

use std::fmt::Write as _;
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use tokio::fs;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::process::Command;
use tokio::time::{sleep, timeout};

use crate::protocol::{BrowserAction, MAX_FILE_BYTES, Reply, Response};

const HELPER: &str = "/usr/local/bin/smortbox-browser";
const TOKEN_FILE: &str = "/tmp/smortbox-browser/token";
const BROWSER_PORT: u16 = 9222;
const ACTION_TIMEOUT: Duration = Duration::from_secs(30);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_HEADER_BYTES: usize = 64 * 1024;
const MAX_PATH_BYTES: usize = 2048;

pub async fn run(action: BrowserAction, body: &[u8]) -> io::Result<Reply> {
    match action {
        BrowserAction::Start { modes } => {
            validate_modes(&modes)?;
            let mut args = vec!["start".to_owned()];
            if !modes.is_empty() {
                args.push("--modes".to_owned());
                args.push(modes.join(","));
            }
            run_helper(&args).await
        }
        BrowserAction::Stop => run_helper(&["stop".to_owned()]).await,
        BrowserAction::Status => run_helper(&["status".to_owned()]).await,
        BrowserAction::Request {
            method,
            path,
            content_type,
        } => {
            let method = validate_method(&method)?;
            validate_path(&path)?;
            let content_type = sanitize_content_type(content_type.as_deref())?;
            let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), BROWSER_PORT);
            let stream = connect_or_autostart(addr).await?;
            let token = read_token(Path::new(TOKEN_FILE)).await?;
            let resp = forward_over_stream(
                stream,
                addr,
                token.as_deref(),
                method,
                &path,
                content_type,
                body,
            )
            .await?;
            Ok(Reply {
                response: Response::Browser {
                    ok: (200..300).contains(&resp.status),
                    status: resp.status,
                    content_type: resp.content_type,
                    details: String::new(),
                },
                body: resp.body,
            })
        }
    }
}

fn validate_modes(modes: &[String]) -> io::Result<()> {
    for mode in modes {
        if !matches!(mode.as_str(), "http" | "mcp" | "cdp") {
            return Err(invalid(&format!(
                "unsupported browser mode '{mode}'; expected http, mcp, or cdp"
            )));
        }
    }
    Ok(())
}

pub(crate) fn validate_method(method: &str) -> io::Result<&'static str> {
    match method.to_ascii_uppercase().as_str() {
        "GET" => Ok("GET"),
        "POST" => Ok("POST"),
        "PUT" => Ok("PUT"),
        "DELETE" => Ok("DELETE"),
        "HEAD" => Ok("HEAD"),
        _ => Err(invalid("unsupported HTTP method for browser request")),
    }
}

pub(crate) fn validate_path(path: &str) -> io::Result<()> {
    if path.is_empty() || path.len() > MAX_PATH_BYTES {
        return Err(invalid("browser request path is empty or too long"));
    }
    if path
        .bytes()
        .any(|byte| byte <= 0x20 || byte == 0x7f || byte == b'\\')
    {
        return Err(invalid("browser request path contains invalid characters"));
    }
    if path.starts_with("//") || path.contains("://") || path.contains('#') {
        return Err(invalid("browser request path must be a relative API path"));
    }
    let path_only = path.split_once('?').map_or(path, |(head, _)| head);
    let lower = path_only.to_ascii_lowercase();
    if path_only.contains("//")
        || path_only
            .split('/')
            .any(|segment| segment == ".." || segment == ".")
        || lower.contains("%2e")
        || lower.contains("%2f")
        || lower.contains("%5c")
    {
        return Err(invalid(
            "browser request path contains disallowed traversal",
        ));
    }
    let allowed = path_only.starts_with("/v1/")
        || path_only == "/health"
        || path_only == "/ready"
        || path_only == "/openapi.json";
    if !allowed {
        return Err(invalid(
            "browser request path must start with /v1/, /health, /ready, or /openapi.json",
        ));
    }
    Ok(())
}

fn sanitize_content_type(content_type: Option<&str>) -> io::Result<Option<&str>> {
    let Some(ct) = content_type.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    if ct
        .bytes()
        .any(|byte| byte < 0x20 || byte == 0x7f || byte == b'\r' || byte == b'\n')
    {
        return Err(invalid("invalid Content-Type header value"));
    }
    Ok(Some(ct))
}

async fn run_helper(args: &[String]) -> io::Result<Reply> {
    let mut cmd = Command::new(HELPER);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let output = timeout(ACTION_TIMEOUT, cmd.output())
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "browser action timed out"))?
        .map_err(|err| {
            if err.kind() == io::ErrorKind::NotFound {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "blood-browser helper is not installed in this template; use the blood-browser or agent-browser template",
                )
            } else {
                err
            }
        })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        let details = if stderr.is_empty() {
            format!("smortbox-browser exited with {}", output.status)
        } else {
            stderr
        };
        return Ok(Reply {
            response: Response::Browser {
                ok: false,
                status: 502,
                content_type: "text/plain; charset=utf-8".into(),
                details,
            },
            body: Vec::new(),
        });
    }
    if output.stdout.len() > MAX_FILE_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::FileTooLarge,
            "browser helper output exceeds maximum frame size",
        ));
    }
    let trimmed = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    let body = trimmed.as_bytes().to_vec();
    Ok(Reply {
        response: Response::Browser {
            ok: true,
            status: 200,
            content_type: "application/json".into(),
            details: trimmed,
        },
        body,
    })
}

async fn connect_or_autostart(addr: SocketAddr) -> io::Result<TcpStream> {
    if let Ok(Ok(stream)) = timeout(CONNECT_TIMEOUT, TcpStream::connect(addr)).await {
        return Ok(stream);
    }
    let started = run_helper(&["start".to_owned()]).await?;
    if let Response::Browser {
        ok: false, details, ..
    } = started.response
    {
        return Err(io::Error::other(format!(
            "failed to auto-start blood-browser: {details}"
        )));
    }
    let mut last_err = None;
    for _ in 0..30 {
        match timeout(CONNECT_TIMEOUT, TcpStream::connect(addr)).await {
            Ok(Ok(stream)) => return Ok(stream),
            Ok(Err(err)) => last_err = Some(err),
            Err(_) => {
                last_err = Some(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "timed out connecting to blood-browser",
                ));
            }
        }
        sleep(Duration::from_millis(100)).await;
    }
    Err(last_err.unwrap_or_else(|| {
        io::Error::new(
            io::ErrorKind::ConnectionRefused,
            "blood-browser did not accept loopback connections on 127.0.0.1:9222",
        )
    }))
}

async fn read_token(path: &Path) -> io::Result<Option<String>> {
    match fs::read_to_string(path).await {
        Ok(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return Ok(None);
            }
            if trimmed
                .bytes()
                .any(|byte| byte < 0x20 || byte == 0x7f || byte == b'\r' || byte == b'\n')
            {
                return Err(invalid("browser bearer token file contains invalid bytes"));
            }
            Ok(Some(trimmed.to_owned()))
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err),
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct HttpResponse {
    pub status: u16,
    pub content_type: String,
    pub body: Vec<u8>,
}

#[cfg(test)]
pub(crate) async fn forward_http(
    addr: SocketAddr,
    token: Option<&str>,
    method: &str,
    path: &str,
    content_type: Option<&str>,
    body: &[u8],
) -> io::Result<HttpResponse> {
    let method = validate_method(method)?;
    validate_path(path)?;
    let content_type = sanitize_content_type(content_type)?;
    let stream = timeout(CONNECT_TIMEOUT, TcpStream::connect(addr))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "browser connect timed out"))??;
    forward_over_stream(stream, addr, token, method, path, content_type, body).await
}

async fn forward_over_stream(
    mut stream: TcpStream,
    addr: SocketAddr,
    token: Option<&str>,
    method: &str,
    path: &str,
    content_type: Option<&str>,
    body: &[u8],
) -> io::Result<HttpResponse> {
    timeout(REQUEST_TIMEOUT, async {
        let mut head = String::with_capacity(256);
        let _ = write!(
            head,
            "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nUser-Agent: smortbox-agent/0.1\r\n"
        );
        if let Some(tok) = token {
            let _ = write!(head, "Authorization: Bearer {tok}\r\n");
        }
        if let Some(ct) = content_type {
            let _ = write!(head, "Content-Type: {ct}\r\n");
        } else if !body.is_empty() {
            head.push_str("Content-Type: application/json\r\n");
        }
        let _ = write!(head, "Content-Length: {}\r\n\r\n", body.len());

        stream.write_all(head.as_bytes()).await?;
        if !body.is_empty() {
            stream.write_all(body).await?;
        }
        stream.flush().await?;

        read_http_response(&mut stream, method == "HEAD").await
    })
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "browser HTTP request timed out"))?
}

async fn read_http_response(
    stream: &mut (impl AsyncRead + Unpin),
    is_head: bool,
) -> io::Result<HttpResponse> {
    let mut raw = Vec::new();
    let mut chunk = [0u8; 4096];
    let header_end = loop {
        if let Some(pos) = find_header_end(&raw) {
            break pos;
        }
        if raw.len() >= MAX_HEADER_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "browser HTTP response headers too large",
            ));
        }
        let n = stream.read(&mut chunk).await?;
        if n == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "browser closed connection before sending HTTP headers",
            ));
        }
        raw.extend_from_slice(&chunk[..n]);
    };

    let head_bytes = &raw[..header_end];
    let initial_body = &raw[header_end + 4..];
    let head_text = std::str::from_utf8(head_bytes).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "browser HTTP headers are not valid UTF-8",
        )
    })?;

    let mut lines = head_text.split("\r\n");
    let status_line = lines
        .next()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing HTTP status line"))?;
    let status = parse_status_code(status_line)?;

    let mut content_type = String::new();
    let mut content_length: Option<usize> = None;
    let mut chunked = false;

    for line in lines {
        if line.is_empty() {
            continue;
        }
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        if name.eq_ignore_ascii_case("content-type") {
            content_type = value.to_owned();
        } else if name.eq_ignore_ascii_case("content-length") {
            let parsed = value.parse::<usize>().map_err(|_| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "invalid Content-Length header from browser",
                )
            })?;
            content_length = Some(parsed);
        } else if name.eq_ignore_ascii_case("transfer-encoding")
            && value
                .split(',')
                .any(|part| part.trim().eq_ignore_ascii_case("chunked"))
        {
            chunked = true;
        }
    }

    if content_type.is_empty() {
        content_type = "application/octet-stream".into();
    }

    let no_body = is_head || status == 204 || status == 304 || (100..200).contains(&status);
    let body = if no_body {
        Vec::new()
    } else if chunked {
        read_chunked_body(initial_body, stream).await?
    } else if let Some(len) = content_length {
        read_exact_body(initial_body, stream, len).await?
    } else {
        read_eof_body(initial_body, stream).await?
    };

    Ok(HttpResponse {
        status,
        content_type,
        body,
    })
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|window| window == b"\r\n\r\n")
}

fn parse_status_code(line: &str) -> io::Result<u16> {
    let mut parts = line.split_whitespace();
    let version = parts.next().unwrap_or_default();
    if !version.starts_with("HTTP/1.") {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "unexpected HTTP response version from browser",
        ));
    }
    let code_str = parts.next().unwrap_or_default();
    let status = code_str.parse::<u16>().map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid HTTP status code from browser",
        )
    })?;
    if !(100..=599).contains(&status) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "out-of-range HTTP status code from browser",
        ));
    }
    Ok(status)
}

async fn read_exact_body(
    initial: &[u8],
    stream: &mut (impl AsyncRead + Unpin),
    len: usize,
) -> io::Result<Vec<u8>> {
    if len > MAX_FILE_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::FileTooLarge,
            "browser response body exceeds maximum frame size",
        ));
    }
    let mut body = Vec::with_capacity(len.min(64 * 1024));
    let take = initial.len().min(len);
    body.extend_from_slice(&initial[..take]);
    let remaining = len - take;
    if remaining > 0 {
        let start = body.len();
        body.resize(len, 0);
        stream.read_exact(&mut body[start..]).await?;
    }
    Ok(body)
}

async fn read_eof_body(
    initial: &[u8],
    stream: &mut (impl AsyncRead + Unpin),
) -> io::Result<Vec<u8>> {
    if initial.len() > MAX_FILE_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::FileTooLarge,
            "browser response body exceeds maximum frame size",
        ));
    }
    let mut body = initial.to_vec();
    let cap = (MAX_FILE_BYTES - body.len() + 1) as u64;
    stream.take(cap).read_to_end(&mut body).await?;
    if body.len() > MAX_FILE_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::FileTooLarge,
            "browser response body exceeds maximum frame size",
        ));
    }
    Ok(body)
}

async fn read_chunked_body(
    initial: &[u8],
    stream: &mut (impl AsyncRead + Unpin),
) -> io::Result<Vec<u8>> {
    let mut buf = initial.to_vec();
    let mut out = Vec::new();
    let mut tmp = [0u8; 4096];

    loop {
        let line_end = loop {
            if let Some(pos) = buf.windows(2).position(|w| w == b"\r\n") {
                break pos;
            }
            if buf.len() > 1024 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "chunk header line too long",
                ));
            }
            let n = stream.read(&mut tmp).await?;
            if n == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "unexpected EOF reading chunk size",
                ));
            }
            buf.extend_from_slice(&tmp[..n]);
        };

        let size_line = std::str::from_utf8(&buf[..line_end]).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidData, "chunk size is not valid UTF-8")
        })?;
        let hex = size_line
            .split_once(';')
            .map_or(size_line, |(head, _)| head)
            .trim();
        let chunk_len = usize::from_str_radix(hex, 16)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid hex chunk size"))?;
        buf.drain(..line_end + 2);

        if chunk_len == 0 {
            break;
        }
        let next_total = out.len().checked_add(chunk_len).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::FileTooLarge,
                "browser response body exceeds maximum frame size",
            )
        })?;
        if next_total > MAX_FILE_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::FileTooLarge,
                "browser response body exceeds maximum frame size",
            ));
        }

        let needed = chunk_len + 2;
        while buf.len() < needed {
            let n = stream.read(&mut tmp).await?;
            if n == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "unexpected EOF inside HTTP chunk",
                ));
            }
            buf.extend_from_slice(&tmp[..n]);
        }
        if &buf[chunk_len..chunk_len + 2] != b"\r\n" {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "missing CRLF after HTTP chunk payload",
            ));
        }
        out.extend_from_slice(&buf[..chunk_len]);
        buf.drain(..needed);
    }

    Ok(out)
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;

    #[test]
    fn path_validation_allows_expected_api_paths() {
        for ok in [
            "/v1/markdown",
            "/v1/screenshot",
            "/v1/pdf?landscape=true",
            "/v1/render",
            "/health",
            "/ready",
            "/openapi.json",
        ] {
            assert!(validate_path(ok).is_ok(), "expected path to be valid: {ok}");
        }
    }

    #[test]
    fn path_validation_rejects_traversal_and_absolute_urls() {
        for bad in [
            "",
            "/",
            "/admin",
            "/v2/markdown",
            "/v1/../secret",
            "/v1/./markdown",
            "/v1/%2e%2e/secret",
            "/v1/%2Fsecret",
            "/v1/%5Csecret",
            "/v1//double",
            "http://127.0.0.1:9222/v1/markdown",
            "https://evil.example/v1/markdown",
            "//evil.example/v1/markdown",
            "/v1/markdown#fragment",
            "/v1/markdown\r\nHost: evil.example",
            "/v1/markdown HTTP/1.1",
            "/health/extra",
        ] {
            assert!(
                validate_path(bad).is_err(),
                "expected path to be rejected: {bad:?}"
            );
        }
    }

    #[test]
    fn method_validation_rejects_unknown_or_injected_methods() {
        assert_eq!(validate_method("post").unwrap(), "POST");
        assert_eq!(validate_method("GET").unwrap(), "GET");
        assert!(validate_method("CONNECT").is_err());
        assert!(validate_method("POST\r\nX-Inject: 1").is_err());
    }

    #[tokio::test]
    async fn forwards_http_request_with_bearer_token_and_reads_json() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = Vec::new();
            let mut tmp = [0u8; 4096];
            loop {
                let n = sock.read(&mut tmp).await.unwrap();
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&tmp[..n]);
                if buf.ends_with(br#"{"url":"https://example.com"}"#) {
                    break;
                }
            }
            let req = String::from_utf8_lossy(&buf).into_owned();
            assert!(req.starts_with("POST /v1/markdown HTTP/1.1\r\n"));
            assert!(req.contains("Authorization: Bearer secret-tok-123\r\n"));
            assert!(req.contains("Content-Type: application/json\r\n"));
            assert!(req.ends_with(r#"{"url":"https://example.com"}"#));

            let body = br##"{"markdown":"# Hello"}"##;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
                body.len()
            );
            sock.write_all(resp.as_bytes()).await.unwrap();
            sock.write_all(body).await.unwrap();
        });

        let resp = forward_http(
            addr,
            Some("secret-tok-123"),
            "POST",
            "/v1/markdown",
            Some("application/json"),
            br#"{"url":"https://example.com"}"#,
        )
        .await
        .unwrap();
        server.await.unwrap();

        assert_eq!(resp.status, 200);
        assert_eq!(resp.content_type, "application/json");
        assert_eq!(resp.body, br##"{"markdown":"# Hello"}"##);
    }

    async fn read_test_request_until(sock: &mut TcpStream, suffix: &[u8]) -> Vec<u8> {
        let mut buf = Vec::new();
        let mut tmp = [0u8; 4096];
        loop {
            let n = sock.read(&mut tmp).await.unwrap();
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&tmp[..n]);
            if buf.ends_with(suffix) {
                break;
            }
        }
        buf
    }

    #[tokio::test]
    async fn forwards_chunked_binary_response_and_non_200_status() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();

        let png_payload = b"\x89PNG\r\n\x1a\nchunked-png-bytes";
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let _ = read_test_request_until(&mut sock, b"{}").await;

            let part1 = &png_payload[..8];
            let part2 = &png_payload[8..];
            let mut wire = Vec::new();
            wire.extend_from_slice(
                b"HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nTransfer-Encoding: chunked\r\n\r\n",
            );
            wire.extend_from_slice(format!("{:x}\r\n", part1.len()).as_bytes());
            wire.extend_from_slice(part1);
            wire.extend_from_slice(b"\r\n");
            wire.extend_from_slice(format!("{:x}\r\n", part2.len()).as_bytes());
            wire.extend_from_slice(part2);
            wire.extend_from_slice(b"\r\n0\r\n\r\n");
            sock.write_all(&wire).await.unwrap();
            let _ = sock.shutdown().await;
        });

        let resp = forward_http(
            addr,
            None,
            "POST",
            "/v1/screenshot",
            Some("application/json"),
            b"{}",
        )
        .await
        .unwrap();
        server.await.unwrap();

        assert_eq!(resp.status, 200);
        assert_eq!(resp.content_type, "image/png");
        assert_eq!(resp.body, png_payload);

        // Also test non-2xx upstream status passthrough.
        let listener2 = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let addr2 = listener2.local_addr().unwrap();
        let server2 = tokio::spawn(async move {
            let (mut sock, _) = listener2.accept().await.unwrap();
            let _ = read_test_request_until(&mut sock, b"{}").await;
            let body = br#"{"error":"bad url"}"#;
            let resp = format!(
                "HTTP/1.1 422 Unprocessable Entity\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
                body.len()
            );
            sock.write_all(resp.as_bytes()).await.unwrap();
            sock.write_all(body).await.unwrap();
            let _ = sock.shutdown().await;
        });

        let resp2 = forward_http(addr2, None, "POST", "/v1/render", None, b"{}")
            .await
            .unwrap();
        server2.await.unwrap();
        assert_eq!(resp2.status, 422);
        assert_eq!(resp2.body, br#"{"error":"bad url"}"#);
    }

    #[tokio::test]
    async fn rejects_oversized_browser_response() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let _ = read_test_request_until(&mut sock, b"{}").await;
            let too_big = MAX_FILE_BYTES + 1;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/pdf\r\nContent-Length: {too_big}\r\n\r\n"
            );
            let _ = sock.write_all(resp.as_bytes()).await;
            let _ = sock.shutdown().await;
        });

        let err = forward_http(addr, None, "POST", "/v1/pdf", None, b"{}")
            .await
            .unwrap_err();
        server.await.unwrap();
        assert_eq!(err.kind(), io::ErrorKind::FileTooLarge);
    }
}
