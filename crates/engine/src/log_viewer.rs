//! The activity log's local HTML viewer and JSON API.
//!
//! The engine serves it on an ephemeral loopback port (`127.0.0.1:<port>`)
//! when started, publishing the URL at `{data_dir}/logs/viewer-url` and
//! returning it from the `GetLogViewerUrl` RPC — the desktop app's
//! Settings → General → "查看日志" opens that URL in the system browser.
//! The viewer and its relative API share a private URL prefix. Requests
//! must use the actual loopback origin; writes also require a same-origin POST.
//!
//! Routes:
//! - `GET /`                     the single-page viewer
//! - `GET /api/logs?…`           [`activity::query`] filters (`q`, `level`,
//!                               `category`, `action`, `trace`, `chat`, `bot`,
//!                               `ticket`, `ok`, `errorsOnly`, `since`, `until`,
//!                               `limit`, `offset`, `order`)
//! - `GET /api/feedback`         [`feedback::status`]
//! - `POST /api/feedback`        `{enabled}` — the same switch as the app
//! - `POST /api/feedback/retry`  retry kept reports via the background agent
//! - `GET /api/meta`             version, paths, viewer URL

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use serde_json::{Value, json};

use crate::activity::{self, LogQuery};

const HTML: &str = include_str!("log_viewer.html");
const MAX_REQUEST: usize = 64 * 1024;

fn viewers() -> &'static Mutex<HashMap<PathBuf, String>> {
    static VIEWERS: OnceLock<Mutex<HashMap<PathBuf, String>>> = OnceLock::new();
    VIEWERS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Start the viewer for `data_dir` if it isn't running yet; returns its URL.
pub fn ensure_started(data_dir: &Path) -> Option<String> {
    let key = data_dir.to_path_buf();
    let mut viewers = viewers()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(url) = viewers.get(&key).cloned() {
        return Some(url);
    }
    let listener = match std::net::TcpListener::bind(("127.0.0.1", 0)) {
        Ok(listener) => listener,
        Err(error) => {
            tracing::warn!(%error, "log viewer: cannot bind loopback port");
            return None;
        }
    };
    let _ = listener.set_nonblocking(true);
    let port = listener.local_addr().ok()?.port();
    let host = format!("127.0.0.1:{port}");
    let token = uuid::Uuid::new_v4().simple().to_string();
    let prefix = format!("/open/{token}");
    let url = format!("http://{host}{prefix}/");
    let dir = data_dir.to_path_buf();
    let spawned = std::thread::Builder::new()
        .name("nia-log-viewer".into())
        .spawn(move || {
            let runtime = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                Err(error) => {
                    tracing::warn!(%error, "log viewer: no runtime");
                    return;
                }
            };
            runtime.block_on(async move {
                let listener = match tokio::net::TcpListener::from_std(listener) {
                    Ok(listener) => listener,
                    Err(error) => {
                        tracing::warn!(%error, "log viewer: listener unavailable");
                        return;
                    }
                };
                tracing::info!(port, "activity log viewer listening");
                loop {
                    match listener.accept().await {
                        Ok((stream, _peer)) => {
                            let dir = dir.clone();
                            let host = host.clone();
                            let prefix = prefix.clone();
                            tokio::spawn(async move {
                                let _ = serve(stream, &dir, &host, &prefix).await;
                            });
                        }
                        Err(error) => {
                            tracing::debug!(%error, "log viewer: accept failed");
                            tokio::time::sleep(Duration::from_millis(50)).await;
                        }
                    }
                }
            });
        });
    if spawned.is_err() {
        return None;
    }
    let marker = data_dir.join("logs").join("viewer-url");
    let _ = crate::private_file::write_private_atomic(&marker, format!("{url}\n").as_bytes());
    viewers.insert(key, url.clone());
    Some(url)
}

struct Request {
    method: String,
    path: String,
    query: HashMap<String, String>,
    body: Vec<u8>,
}

async fn serve(
    mut stream: tokio::net::TcpStream,
    data_dir: &Path,
    host: &str,
    prefix: &str,
) -> std::io::Result<()> {
    use tokio::io::AsyncReadExt;
    let mut buf = Vec::with_capacity(4096);
    let mut chunk = [0u8; 4096];
    let header_end = loop {
        if let Some(pos) = find_bytes(&buf, b"\r\n\r\n") {
            break pos + 4;
        }
        if buf.len() >= MAX_REQUEST {
            return write_response(
                &mut stream,
                431,
                "text/plain; charset=utf-8",
                b"request too large",
            )
            .await;
        }
        let read = tokio::time::timeout(Duration::from_secs(5), stream.read(&mut chunk)).await;
        match read {
            Ok(Ok(0)) | Err(_) => return Ok(()),
            Ok(Ok(n)) => buf.extend_from_slice(&chunk[..n]),
            Ok(Err(_)) => return Ok(()),
        }
    };
    let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
    let mut lines = head.split("\r\n");
    let Some(request_line) = lines.next() else {
        return Ok(());
    };
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_ascii_uppercase();
    let target = parts.next().unwrap_or("/");
    let mut headers: HashMap<String, String> = HashMap::new();
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_string());
        }
    }
    // DNS-rebinding guard: a browser sends the Host of the page it thinks it
    // talks to. Only our own loopback names are ours.
    if headers.get("host").map(String::as_str) != Some(host) {
        return write_response(
            &mut stream,
            403,
            "text/plain; charset=utf-8",
            b"forbidden host",
        )
        .await;
    }
    let (path, raw_query) = target.split_once('?').unwrap_or((target, ""));
    let Some(path) = path
        .strip_prefix(prefix)
        .filter(|path| path.starts_with('/'))
    else {
        return write_response(
            &mut stream,
            403,
            "text/plain; charset=utf-8",
            b"open the log viewer from Nia settings",
        )
        .await;
    };
    if method == "POST"
        && !headers
            .get("origin")
            .is_some_and(|origin| origin.strip_prefix("http://") == Some(host))
    {
        return write_response(
            &mut stream,
            403,
            "text/plain; charset=utf-8",
            b"forbidden origin",
        )
        .await;
    }
    let query = parse_query(raw_query);
    let content_length: usize = headers
        .get("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0)
        .min(256 * 1024);
    let mut body = buf[header_end..].to_vec();
    while body.len() < content_length {
        match tokio::time::timeout(Duration::from_secs(5), stream.read(&mut chunk)).await {
            Ok(Ok(0)) | Err(_) => break,
            Ok(Ok(n)) => body.extend_from_slice(&chunk[..n]),
            Ok(Err(_)) => break,
        }
    }
    body.truncate(content_length);
    let request = Request {
        method,
        path: path.to_string(),
        query,
        body,
    };

    match (request.method.as_str(), request.path.as_str()) {
        ("GET" | "HEAD", "/") | ("GET" | "HEAD", "/index.html") => {
            write_response(
                &mut stream,
                200,
                "text/html; charset=utf-8",
                HTML.as_bytes(),
            )
            .await
        }
        ("GET", "/api/logs") => {
            let log_query = log_query_from(&request.query);
            let dir = data_dir.to_owned();
            let result = tokio::task::spawn_blocking(move || activity::query(&dir, &log_query))
                .await
                .map_err(std::io::Error::other)?;
            let body = serde_json::to_vec(&result).map_err(std::io::Error::other)?;
            write_response(&mut stream, 200, "application/json; charset=utf-8", &body).await
        }
        ("GET", "/api/feedback") => {
            let body = serde_json::to_vec(&crate::feedback::status(data_dir)).unwrap_or_default();
            write_response(&mut stream, 200, "application/json; charset=utf-8", &body).await
        }
        ("POST", "/api/feedback") => match serde_json::from_slice::<Value>(&request.body) {
            Ok(value) => {
                let Some(enabled) = value.get("enabled").and_then(Value::as_bool) else {
                    return write_response(
                        &mut stream,
                        400,
                        "application/json",
                        br#"{"error":"enabled must be a boolean"}"#,
                    )
                    .await;
                };
                let scan_interval_secs = value
                    .get("scanIntervalSecs")
                    .and_then(Value::as_u64);
                match crate::feedback::update_settings(
                    data_dir,
                    Some(enabled),
                    scan_interval_secs,
                ) {
                    Ok(settings) => {
                        activity::info(
                            "user",
                            "feedback.toggled",
                            if enabled {
                                "开启反馈错误日志"
                            } else {
                                "关闭反馈错误日志"
                            },
                        )
                        .actor("viewer")
                        .data(json!({
                            "enabled": enabled,
                            "scanIntervalSecs": settings.scan_interval_secs,
                        }))
                        .emit();
                        if enabled {
                            crate::feedback::on_enabled(data_dir);
                        } else {
                            crate::feedback::notify_runtime(data_dir);
                        }
                        let body = serde_json::to_vec(&crate::feedback::status(data_dir))
                            .unwrap_or_default();
                        write_response(&mut stream, 200, "application/json; charset=utf-8", &body)
                            .await
                    }
                    Err(error) => {
                        let body = serde_json::to_vec(&json!({ "error": error.to_string() }))
                            .unwrap_or_default();
                        write_response(&mut stream, 500, "application/json; charset=utf-8", &body)
                            .await
                    }
                }
            }
            Err(error) => {
                let body =
                    serde_json::to_vec(&json!({ "error": error.to_string() })).unwrap_or_default();
                write_response(&mut stream, 400, "application/json; charset=utf-8", &body).await
            }
        },
        ("POST", "/api/feedback/retry") => {
            crate::feedback::retry_pending(data_dir);
            write_response(
                &mut stream,
                200,
                "application/json; charset=utf-8",
                br#"{"ok":true}"#,
            )
            .await
        }
        ("GET", "/api/meta") => {
            let body = serde_json::to_vec(&json!({
                "version": env!("CARGO_PKG_VERSION"),
                "build": crate::build_id(),
                "pid": std::process::id(),
                "dataDir": data_dir.display().to_string(),
                "logDir": activity::log_dir(data_dir).display().to_string(),
            }))
            .unwrap_or_default();
            write_response(&mut stream, 200, "application/json; charset=utf-8", &body).await
        }
        _ => write_response(&mut stream, 404, "text/plain; charset=utf-8", b"not found").await,
    }
}

async fn write_response(
    stream: &mut tokio::net::TcpStream,
    status: u16,
    content_type: &str,
    body: &[u8],
) -> std::io::Result<()> {
    use tokio::io::AsyncWriteExt;
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        431 => "Request Header Fields Too Large",
        500 => "Internal Server Error",
        _ => "OK",
    };
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nX-Frame-Options: DENY\r\nReferrer-Policy: no-referrer\r\nContent-Security-Policy: default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes()).await?;
    stream.write_all(body).await?;
    let _ = stream.flush();
    let _ = stream.shutdown().await;
    Ok(())
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok();
                match hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
                    Some(byte) => {
                        out.push(byte);
                        i += 3;
                    }
                    None => {
                        out.push(b'%');
                        i += 1;
                    }
                }
            }
            byte => {
                out.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).to_string()
}

fn parse_query(raw: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for pair in raw.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        map.insert(percent_decode(key), percent_decode(value));
    }
    map
}

fn log_query_from(query: &HashMap<String, String>) -> LogQuery {
    let get = |key: &str| {
        query
            .get(key)
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
    };
    let parse_bool = |key: &str| match get(key).as_deref() {
        Some("1" | "true" | "yes") => Some(true),
        Some("0" | "false" | "no") => Some(false),
        _ => None,
    };
    LogQuery {
        q: get("q"),
        level: get("level"),
        category: get("category"),
        action: get("action"),
        trace: get("trace"),
        chat: get("chat"),
        bot: get("bot"),
        ticket: get("ticket"),
        ok: parse_bool("ok"),
        errors_only: parse_bool("errorsOnly").or_else(|| parse_bool("errors")),
        since: get("since").and_then(|v| v.parse().ok()),
        until: get("until").and_then(|v| v.parse().ok()),
        limit: get("limit").and_then(|v| v.parse().ok()),
        offset: get("offset").and_then(|v| v.parse().ok()),
        order: get("order"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_query_parameters() {
        let q = parse_query("q=HTTP+520&category=bot%2Cchat&errorsOnly=1&limit=50");
        assert_eq!(q.get("q").map(String::as_str), Some("HTTP 520"));
        assert_eq!(q.get("category").map(String::as_str), Some("bot,chat"));
        let parsed = log_query_from(&q);
        assert_eq!(parsed.errors_only, Some(true));
        assert_eq!(parsed.limit, Some(50));
        assert_eq!(parsed.category.as_deref(), Some("bot,chat"));
    }

    #[test]
    fn percent_decoding_handles_utf8_and_bad_escapes() {
        assert_eq!(percent_decode("%E4%BD%A0%E5%A5%BD"), "你好");
        assert_eq!(percent_decode("100%"), "100%");
    }

    #[tokio::test]
    async fn log_viewer_requires_launch_secret_and_same_origin_for_writes() {
        let dir = tempfile::tempdir().unwrap();
        let launch = ensure_started(dir.path()).unwrap();
        let base = launch.split_once("/open/").unwrap().0;
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        let logs = format!("{launch}api/logs");
        let feedback = format!("{launch}api/feedback");
        assert_eq!(
            client
                .get(format!("{base}/api/logs"))
                .send()
                .await
                .unwrap()
                .status(),
            403
        );
        assert_eq!(client.get(&launch).send().await.unwrap().status(), 200);
        assert_eq!(client.get(&logs).send().await.unwrap().status(), 200);
        assert_eq!(
            client
                .post(&feedback)
                .header("origin", "https://example.invalid")
                .json(&json!({"enabled": false}))
                .send()
                .await
                .unwrap()
                .status(),
            403
        );
        assert_eq!(
            client
                .post(&feedback)
                .header("origin", base)
                .json(&json!({"enabled": false}))
                .send()
                .await
                .unwrap()
                .status(),
            200
        );
    }
}
