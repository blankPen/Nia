//! Inbound HTTP webhooks that trigger scheduled tasks.
//!
//! A webhook task gets its own token and an endpoint on the engine's local
//! listener (`/api/hooks/scheduled-task/<token>`). The listener is a small
//! hand-rolled HTTP/1.1 server on `127.0.0.1` (one port above the IPC port
//! by default, overridable with `NIA_WEBHOOK_PORT` / `NIA_WEBHOOK_BIND` /
//! `NIA_WEBHOOK_PUBLIC_URL`). Each delivery is authenticated (optional
//! HMAC-SHA256 of the raw body), checked against filters, deduplicated and
//! coalesced, then rendered into the task's prompt and run like any other
//! scheduled run (its own chat, same history).

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use base64::Engine as _;
use chrono::Utc;
use hmac::{Hmac, Mac};
use nia_proto::bot::{
    DEFAULT_COALESCE_WINDOW_SECONDS, ScheduleSpec, ScheduledTask, WebhookFilter,
    WebhookFilterOp, WebhookFilterValue, WebhookSignatureEncoding, WEBHOOK_REPLAY_WINDOW_SECONDS,
    WEBHOOK_TIMESTAMP_HEADER,
};
use sha2::Sha256;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

use crate::bot::BotDeps;

const MAX_HEADER_BYTES: usize = 64 * 1024;
const MAX_BODY_BYTES: usize = 1024 * 1024;
const HOOK_PREFIX: &str = "/api/hooks/scheduled-task/";

static BASE_URL: OnceLock<Mutex<String>> = OnceLock::new();

fn base_url_cell() -> &'static Mutex<String> {
    BASE_URL.get_or_init(|| Mutex::new(String::new()))
}

/// Publish the listener's public base URL (no trailing slash).
pub fn set_base_url(url: impl Into<String>) {
    let mut guard = base_url_cell()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    *guard = url.into().trim_end_matches('/').to_owned();
}

/// The listener's public base URL; empty until the listener has bound.
pub fn base_url() -> String {
    base_url_cell()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

/// Fill in the full webhook URL the way the UI shows it.
pub fn decorate_task(task: &mut ScheduledTask) {
    if let Some(webhook) = task.webhook.as_mut() {
        let base = base_url();
        if !base.is_empty() {
            webhook.url = format!("{base}{}", webhook.path);
        }
    }
}

/// Coalesced deliveries waiting for their window to close: task id → key → latest.
struct Pending {
    deadline: tokio::time::Instant,
    prompt: String,
}

static PENDING: OnceLock<Mutex<HashMap<String, HashMap<String, Pending>>>> = OnceLock::new();

fn pending_cell() -> &'static Mutex<HashMap<String, HashMap<String, Pending>>> {
    PENDING.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Start the webhook listener. `preferred_port` is the default port; a busy
/// port walks upward until one binds. The task ends when `cancel` fires.
pub fn spawn(
    deps: BotDeps,
    preferred_port: u16,
    cancel: CancellationToken,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let bind_host =
            std::env::var("NIA_WEBHOOK_BIND").unwrap_or_else(|_| "127.0.0.1".to_owned());
        let mut port = std::env::var("NIA_WEBHOOK_PORT")
            .ok()
            .and_then(|value| value.trim().parse::<u16>().ok())
            .unwrap_or(preferred_port);
        let listener = loop {
            match TcpListener::bind((bind_host.as_str(), port)).await {
                Ok(listener) => break listener,
                Err(error) => {
                    tracing::debug!(target: "nia::scheduled", %port, %error, "webhook port busy");
                    if port >= preferred_port.saturating_add(20) {
                        tracing::warn!(target: "nia::scheduled", "scheduled webhook listener could not bind a port");
                        return;
                    }
                    port = port.saturating_add(1);
                }
            }
        };
        let public = std::env::var("NIA_WEBHOOK_PUBLIC_URL")
            .ok()
            .map(|value| value.trim().trim_end_matches('/').to_owned())
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| format!("http://{bind_host}:{port}"));
        set_base_url(public);
        tracing::info!(target: "nia::scheduled", %port, "scheduled webhook listener ready");
        // The watch stream should show the real URL right away.
        deps.bot.notify();

        // Coalesce flusher: every half second, start runs whose window closed.
        {
            let deps = deps.clone();
            let cancel = cancel.clone();
            tokio::spawn(async move {
                let mut ticker = tokio::time::interval(Duration::from_millis(500));
                loop {
                    tokio::select! {
                        _ = cancel.cancelled() => break,
                        _ = ticker.tick() => {
                            let due = take_due_coalesced();
                            for (task_id, prompt) in due {
                                let task = deps.bot.store().scheduled_task(&task_id).ok().flatten();
                                let Some(task) = task.filter(|task| task.enabled) else {
                                    continue;
                                };
                                if let Err(error) = super::scheduled::start_run_with_prompt(
                                    &deps,
                                    &task,
                                    "webhook",
                                    None,
                                    Some(&prompt),
                                )
                                .await
                                {
                                    tracing::warn!(target: "nia::scheduled", task = %task_id, %error, "coalesced webhook run failed to start");
                                }
                            }
                        }
                    }
                }
            });
        }

        loop {
            tokio::select! {
                _ = cancel.cancelled() => break,
                accepted = listener.accept() => {
                    let Ok((stream, _)) = accepted else { continue };
                    let deps = deps.clone();
                    tokio::spawn(async move {
                        if let Err(error) = handle_connection(deps, stream).await {
                            tracing::debug!(target: "nia::scheduled", %error, "webhook request failed");
                        }
                    });
                }
            }
        }
    })
}

fn take_due_coalesced() -> Vec<(String, String)> {
    let now = tokio::time::Instant::now();
    let mut guard = pending_cell()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut out = Vec::new();
    for (task_id, keys) in guard.iter_mut() {
        let due: Vec<String> = keys
            .iter()
            .filter(|(_, pending)| pending.deadline <= now)
            .map(|(key, _)| key.clone())
            .collect();
        for key in due {
            if let Some(pending) = keys.remove(&key) {
                out.push((task_id.clone(), pending.prompt));
            }
        }
    }
    guard.retain(|_, keys| !keys.is_empty());
    out
}

fn park_coalesced(task_id: &str, key: &str, prompt: String, window_seconds: u32) {
    let mut guard = pending_cell()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let entry = guard
        .entry(task_id.to_owned())
        .or_default()
        .entry(key.to_owned())
        .or_insert_with(|| Pending {
            deadline: tokio::time::Instant::now() + Duration::from_secs(u64::from(window_seconds)),
            prompt: String::new(),
        });
    entry.prompt = prompt;
}

struct Request {
    method: String,
    path: String,
    query: HashMap<String, String>,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

struct Response {
    status: u16,
    reason: &'static str,
    body: String,
}

impl Response {
    fn json(status: u16, reason: &'static str, body: serde_json::Value) -> Self {
        Self { status, reason, body: body.to_string() }
    }
    fn accepted(outcome: &str) -> Self {
        Self::json(202, "Accepted", serde_json::json!({ "ok": true, "outcome": outcome }))
    }
    fn error(status: u16, reason: &'static str, message: &str) -> Self {
        Self::json(status, reason, serde_json::json!({ "ok": false, "error": message }))
    }
}

async fn handle_connection(deps: BotDeps, mut stream: tokio::net::TcpStream) -> std::io::Result<()> {
    let response = match read_request(&mut stream).await {
        Ok(Some(request)) => handle_request(&deps, request).await,
        Ok(None) => Response::error(400, "Bad Request", "incomplete request"),
        Err(message) => Response::error(400, "Bad Request", &message),
    };
    let payload = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        response.status,
        response.reason,
        response.body.len(),
        response.body
    );
    stream.write_all(payload.as_bytes()).await?;
    stream.shutdown().await
}

async fn read_request(stream: &mut tokio::net::TcpStream) -> Result<Option<Request>, String> {
    let mut buf: Vec<u8> = Vec::with_capacity(4096);
    let header_end;
    loop {
        if let Some(pos) = find_subslice(&buf, b"\r\n\r\n") {
            header_end = pos;
            break;
        }
        if buf.len() >= MAX_HEADER_BYTES {
            return Err("headers too large".into());
        }
        let mut chunk = [0u8; 4096];
        match stream.read(&mut chunk).await {
            Ok(0) => return Ok(None),
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(error) => return Err(error.to_string()),
        }
    }
    let head = String::from_utf8_lossy(&buf[..header_end]).into_owned();
    let mut lines = head.split("\r\n");
    let Some(request_line) = lines.next() else {
        return Err("missing request line".into());
    };
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or_default().to_owned();
    let target = parts.next().unwrap_or_default().to_owned();
    let mut headers: HashMap<String, String> = HashMap::new();
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_owned());
        }
    }
    if headers
        .get("transfer-encoding")
        .is_some_and(|value| value.to_ascii_lowercase().contains("chunked"))
    {
        return Err("chunked transfer encoding is not supported".into());
    }
    let content_length: usize = headers
        .get("content-length")
        .and_then(|value| value.trim().parse().ok())
        .unwrap_or(0);
    if content_length > MAX_BODY_BYTES {
        return Err("request body too large".into());
    }
    let mut body: Vec<u8> = buf[header_end + 4..].to_vec();
    while body.len() < content_length {
        let mut chunk = [0u8; 8192];
        match stream.read(&mut chunk).await {
            Ok(0) => return Err("body truncated".into()),
            Ok(n) => body.extend_from_slice(&chunk[..n]),
            Err(error) => return Err(error.to_string()),
        }
        if body.len() > MAX_BODY_BYTES {
            return Err("request body too large".into());
        }
    }
    body.truncate(content_length);
    let (raw_path, raw_query) = target
        .split_once('?')
        .map(|(path, query)| (path.to_owned(), query.to_owned()))
        .unwrap_or_else(|| (target.clone(), String::new()));
    Ok(Some(Request {
        method,
        path: raw_path,
        query: parse_query(&raw_query),
        headers,
        body,
    }))
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|window| window == needle)
}

fn parse_query(raw: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for pair in raw.split('&').filter(|pair| !pair.is_empty()) {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        out.entry(percent_decode(key)).or_insert_with(|| percent_decode(value));
    }
    out
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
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
                match hex.and_then(|hex| u8::from_str_radix(hex, 16).ok()) {
                    Some(byte) => {
                        out.push(byte);
                        i += 3;
                    }
                    None => {
                        out.push(bytes[i]);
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
    String::from_utf8_lossy(&out).into_owned()
}

async fn handle_request(deps: &BotDeps, request: Request) -> Response {
    if request.method != "POST" {
        return Response::error(405, "Method Not Allowed", "POST required");
    }
    let Some(token) = request.path.strip_prefix(HOOK_PREFIX) else {
        return Response::error(404, "Not Found", "unknown endpoint");
    };
    if token.is_empty() || token.contains('/') {
        return Response::error(404, "Not Found", "unknown endpoint");
    }
    let store = deps.bot.store();
    let task = match store.scheduled_task_by_webhook_token(token) {
        Ok(Some(task)) => task,
        Ok(None) => return Response::error(404, "Not Found", "unknown endpoint"),
        Err(error) => return Response::error(500, "Internal Server Error", &error.to_string()),
    };
    if !task.enabled {
        return Response::accepted("disabled");
    }
    let ScheduleSpec::Webhook {
        signature,
        max_delivery_age_minutes,
        dedupe,
        filters,
        ..
    } = &task.schedule
    else {
        return Response::error(500, "Internal Server Error", "task is not a webhook task");
    };

    if let Some(minutes) = max_delivery_age_minutes
        && delivery_too_old(&request, *minutes)
    {
        return Response::accepted("stale");
    }

    if let Some(signature) = signature {
        let secret = match store.scheduled_task_webhook_secret(&task.id) {
            Ok(Some(secret)) => secret,
            _ => return Response::error(500, "Internal Server Error", "webhook secret missing"),
        };
        if !signature_valid(&request, signature, &secret) {
            return Response::error(401, "Unauthorized", "invalid signature");
        }
    }

    if !filters.iter().all(|filter| filter_matches(filter, &request)) {
        return Response::accepted("filtered");
    }

    let rendered = render_prompt(&task.prompt, &request);

    if let Some(dedupe) = dedupe {
        if let Some(path) = dedupe.replay_key.as_deref().filter(|path| !path.trim().is_empty())
            && let Some(key) = resolve_path(&request, path.trim())
            && !key.is_empty()
        {
            match store.claim_webhook_replay(&task.id, &key, WEBHOOK_REPLAY_WINDOW_SECONDS) {
                Ok(true) => return Response::accepted("duplicate"),
                Ok(false) => {}
                Err(error) => {
                    return Response::error(500, "Internal Server Error", &error.to_string());
                }
            }
        }
        if let Some(path) = dedupe.coalesce_key.as_deref().filter(|path| !path.trim().is_empty())
            && let Some(key) = resolve_path(&request, path.trim())
            && !key.is_empty()
        {
            let window = dedupe
                .coalesce_window_seconds
                .unwrap_or(DEFAULT_COALESCE_WINDOW_SECONDS);
            park_coalesced(&task.id, &key, rendered, window);
            return Response::accepted("queued");
        }
    }

    match super::scheduled::start_run_with_prompt(deps, &task, "webhook", None, Some(&rendered))
        .await
    {
        Ok(_) => Response::accepted("started"),
        Err(error) => {
            let message = error.to_string();
            if message.contains("已有一次运行在进行中") {
                Response::json(
                    409,
                    "Conflict",
                    serde_json::json!({ "ok": false, "outcome": "busy", "error": message }),
                )
            } else {
                Response::error(500, "Internal Server Error", &message)
            }
        }
    }
}

fn delivery_too_old(request: &Request, minutes: u32) -> bool {
    let now = Utc::now().timestamp();
    let max_age = i64::from(minutes) * 60;
    if let Some(raw) = request.headers.get(WEBHOOK_TIMESTAMP_HEADER) {
        let raw = raw.trim();
        let parsed = raw
            .parse::<i64>()
            .ok()
            .map(|value| if value > 1_000_000_000_000 { value / 1000 } else { value })
            .or_else(|| {
                chrono::DateTime::parse_from_rfc3339(raw)
                    .ok()
                    .map(|at| at.timestamp())
            });
        if let Some(at) = parsed {
            return (now - at).abs() > max_age;
        }
    }
    if let Some(raw) = request.headers.get("date")
        && let Ok(at) = chrono::DateTime::parse_from_rfc2822(raw.trim())
    {
        return (now - at.timestamp()).abs() > max_age;
    }
    false
}

fn signature_valid(
    request: &Request,
    signature: &nia_proto::bot::WebhookSignature,
    secret: &str,
) -> bool {
    type HmacSha256 = Hmac<Sha256>;
    let Ok(mut mac) = HmacSha256::new_from_slice(secret.as_bytes()) else {
        return false;
    };
    mac.update(&request.body);
    let digest = mac.finalize().into_bytes();
    let encoded = match signature.encoding {
        WebhookSignatureEncoding::Hex => digest.iter().map(|b| format!("{b:02x}")).collect::<String>(),
        WebhookSignatureEncoding::Base64 => base64::engine::general_purpose::STANDARD.encode(digest),
    };
    let expected = format!("{}{}", signature.prefix, encoded);
    let Some(provided) = request.headers.get(&signature.header.trim().to_ascii_lowercase()) else {
        return false;
    };
    constant_time_eq(provided.trim().as_bytes(), expected.as_bytes())
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn filter_matches(filter: &WebhookFilter, request: &Request) -> bool {
    let actual = resolve_path(request, filter.path.trim());
    match filter.op {
        WebhookFilterOp::Exists => actual.is_some(),
        WebhookFilterOp::Equals => match (actual, filter.value.as_ref()) {
            (Some(actual), Some(WebhookFilterValue::One(expected))) => actual == *expected,
            _ => false,
        },
        WebhookFilterOp::NotEquals => match (actual, filter.value.as_ref()) {
            (Some(actual), Some(WebhookFilterValue::One(expected))) => actual != *expected,
            (None, _) => true,
            _ => false,
        },
        WebhookFilterOp::StartsWith => match (actual, filter.value.as_ref()) {
            (Some(actual), Some(WebhookFilterValue::One(expected))) => {
                actual.starts_with(expected)
            }
            _ => false,
        },
        WebhookFilterOp::In => match (actual, filter.value.as_ref()) {
            (Some(actual), Some(WebhookFilterValue::Many(expected))) => {
                expected.iter().any(|value| *value == actual)
            }
            _ => false,
        },
    }
}

/// Resolve a `body.a.b` / `headers.x` / `query.x` / `request` path against a
/// request. Returns `None` when the path names nothing.
fn resolve_path(request: &Request, path: &str) -> Option<String> {
    if path == "request" {
        return Some(String::from_utf8_lossy(&request.body).into_owned());
    }
    let (root, rest) = path.split_once('.').unwrap_or((path, ""));
    match root {
        "headers" => request
            .headers
            .get(&rest.trim().to_ascii_lowercase())
            .cloned()
            .filter(|value| !value.is_empty()),
        "query" => request
            .query
            .get(rest.trim())
            .cloned()
            .filter(|value| !value.is_empty()),
        "body" => {
            let raw = String::from_utf8_lossy(&request.body);
            if rest.trim().is_empty() {
                return (!raw.is_empty()).then(|| raw.into_owned());
            }
            let Ok(json) = serde_json::from_str::<serde_json::Value>(&raw) else {
                return None;
            };
            let mut current = &json;
            for segment in rest.split('.') {
                let segment = segment.trim();
                if segment.is_empty() {
                    return None;
                }
                current = match current {
                    serde_json::Value::Object(map) => map.get(segment)?,
                    serde_json::Value::Array(items) => items.get(segment.parse::<usize>().ok()?)?,
                    _ => return None,
                };
            }
            match current {
                serde_json::Value::Null => None,
                serde_json::Value::String(text) => Some(text.clone()),
                serde_json::Value::Bool(value) => Some(value.to_string()),
                serde_json::Value::Number(value) => Some(value.to_string()),
                other => Some(other.to_string()),
            }
        }
        _ => None,
    }
}

/// Substitute `{{body.x}}`, `{{headers.x}}`, `{{query.x}}`, `{{body}}`,
/// `{{request}}` and `{{payload}}`-style placeholders in a task's prompt.
fn render_prompt(template: &str, request: &Request) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let Some(end) = after.find("}}") else {
            out.push_str(&rest[start..]);
            rest = "";
            break;
        };
        let key = after[..end].trim();
        let value = if key == "body" {
            String::from_utf8_lossy(&request.body).into_owned()
        } else if key == "request" || key == "payload" {
            format!("{} {}\n\n{}", request.method, request.path, String::from_utf8_lossy(&request.body))
        } else {
            resolve_path(request, key).unwrap_or_default()
        };
        out.push_str(&value);
        rest = &after[end + 2..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Request {
        Request {
            method: "POST".into(),
            path: "/api/hooks/scheduled-task/wh_x".into(),
            query: parse_query("repo=blankPen%2FNia&flag=a+b"),
            headers: HashMap::from([
                ("x-github-event".to_string(), "push".to_string()),
                ("content-length".to_string(), "56".to_string()),
            ]),
            body: br#"{"action":"opened","issue":{"number":42,"title":"Bug"},"tags":["a","b"]}"#.to_vec(),
        }
    }

    #[test]
    fn paths_and_filters_resolve() {
        let request = sample();
        assert_eq!(resolve_path(&request, "body.action").as_deref(), Some("opened"));
        assert_eq!(resolve_path(&request, "body.issue.number").as_deref(), Some("42"));
        assert_eq!(resolve_path(&request, "body.tags.1").as_deref(), Some("b"));
        assert_eq!(resolve_path(&request, "headers.x-github-event").as_deref(), Some("push"));
        assert_eq!(resolve_path(&request, "query.repo").as_deref(), Some("blankPen/Nia"));
        assert_eq!(resolve_path(&request, "query.flag").as_deref(), Some("a b"));
        assert!(resolve_path(&request, "body.missing").is_none());
        let filter = |path: &str, op: WebhookFilterOp, value: Option<WebhookFilterValue>| {
            filter_matches(&WebhookFilter { path: path.into(), op, value }, &request)
        };
        assert!(filter("body.action", WebhookFilterOp::Equals, Some(WebhookFilterValue::One("opened".into()))));
        assert!(!filter("body.action", WebhookFilterOp::NotEquals, Some(WebhookFilterValue::One("opened".into()))));
        assert!(filter("body.issue.title", WebhookFilterOp::StartsWith, Some(WebhookFilterValue::One("Bu".into()))));
        assert!(filter("body.tags", WebhookFilterOp::Exists, None));
        assert!(filter("body.action", WebhookFilterOp::In, Some(WebhookFilterValue::Many(vec!["opened".into(), "closed".into()]))));
        assert!(!filter("body.action", WebhookFilterOp::In, Some(WebhookFilterValue::Many(vec!["closed".into()]))));
    }

    #[test]
    fn prompt_placeholders_render() {
        let request = sample();
        let rendered = render_prompt(
            "Issue #{{body.issue.number}} {{headers.x-github-event}} {{query.repo}} {{body.missing}}! {{body}}",
            &request,
        );
        assert_eq!(
            rendered,
            format!("Issue #42 push blankPen/Nia ! {}", String::from_utf8_lossy(&request.body))
        );
    }

    #[test]
    fn signatures_check_hmac_hex_and_base64() {
        let request = sample();
        let secret = "topsecret";
        let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).unwrap();
        mac.update(&request.body);
        let digest = mac.finalize().into_bytes();
        let hex = digest.iter().map(|b| format!("{b:02x}")).collect::<String>();
        let b64 = base64::engine::general_purpose::STANDARD.encode(digest);
        let mut signed_hex = Request {
            method: request.method.clone(),
            path: request.path.clone(),
            query: request.query.clone(),
            headers: request.headers.clone(),
            body: request.body.clone(),
        };
        signed_hex.headers.insert("x-sig".into(), format!("sha256={hex}"));
        let signature = |encoding| nia_proto::bot::WebhookSignature {
            header: "X-Sig".into(),
            prefix: "sha256=".into(),
            encoding,
        };
        assert!(signature_valid(&signed_hex, &signature(WebhookSignatureEncoding::Hex), secret));
        assert!(!signature_valid(&signed_hex, &signature(WebhookSignatureEncoding::Hex), "wrong"));
        let mut signed_b64 = Request {
            method: request.method.clone(),
            path: request.path.clone(),
            query: request.query.clone(),
            headers: request.headers.clone(),
            body: request.body.clone(),
        };
        signed_b64.headers.insert("x-sig".into(), format!("sha256={b64}"));
        assert!(signature_valid(&signed_b64, &signature(WebhookSignatureEncoding::Base64), secret));
    }
}
