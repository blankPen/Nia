//! Structured activity log: every user action, chat turn, Bot inbound /
//! outbound message, background pass and failure, written as one JSON object
//! per line under `{data_dir}/logs/activity/activity-YYYY-MM-DD.jsonl`.
//!
//! The plain tracing log (`nia-engine.log`) stays what it was: developer
//! diagnostics. This log is the user-facing record: readable in the engine's
//! local HTML viewer (`log_viewer.rs`), queryable by AI through the
//! `query_logs` MCP tool / RPC, and the source of the scrubbed diagnostic
//! reports that `feedback.rs` hands to a background agent run (no Nia chat).
//! Conversation-level events (tool calls, agent turns, image generation) stay
//! in this local log only and are never turned into feedback reports.
//!
//! Lines carry a `trace` id (one user action / one Bot turn), domain keys
//! (`chat`, `bot`, `ticket`) for filtering, an outcome (`ok`, `code`,
//! `error`) and a small `data` object. Every field is bounded in size so one
//! large tool output can never bloat the file.

use std::collections::VecDeque;
use std::fs::{File, OpenOptions};
use std::future::Future;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use chrono::{Local, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Bump when the on-disk line shape changes incompatibly.
const SCHEMA: u32 = 1;
const MAX_SUMMARY_CHARS: usize = 2_000;
const MAX_ERROR_CHARS: usize = 4_000;
const MAX_DATA_BYTES: usize = 8_000;
/// Events kept in memory for feedback fragments.
const RECENT_CAP: usize = 400;
/// Activity files older than this are pruned on rollover.
const KEEP_DAYS: i64 = 14;
/// How many lines one query may scan before giving up (protects the viewer).
const MAX_SCAN_LINES: usize = 250_000;

/// One line of the activity log.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivityEvent {
    #[serde(default)]
    pub schema: u32,
    /// Unix epoch milliseconds.
    pub ts: i64,
    /// Local time, RFC 3339 with milliseconds.
    #[serde(default)]
    pub time: String,
    /// Process-wide monotonic sequence (per engine process start).
    #[serde(default)]
    pub seq: u64,
    #[serde(default)]
    pub pid: u32,
    /// `debug` | `info` | `warn` | `error`.
    pub level: String,
    /// `user` | `chat` | `bot` | `agent` | `rpc` | `error` | `feedback` | `system`.
    pub category: String,
    /// Stable machine action name, e.g. `turn.conversation.received`.
    pub action: String,
    /// One-line human summary (Chinese).
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trace: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ticket: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ok: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
    /// Not persisted: force this event into the error-feedback pipeline.
    #[serde(skip)]
    pub report: bool,
}

struct Logger {
    data_dir: PathBuf,
    log_dir: PathBuf,
    state: Mutex<LogState>,
    recent: Mutex<VecDeque<ActivityEvent>>,
}

struct LogState {
    seq: u64,
    day: String,
    file: Option<File>,
}

static LOGGER: OnceLock<Logger> = OnceLock::new();
static FALLBACK_SEQ: AtomicU64 = AtomicU64::new(1);

tokio::task_local! {
    static TRACE: std::cell::RefCell<String>;
}

/// Where the activity log lives for `data_dir`.
pub fn log_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("logs").join("activity")
}

/// Initialise the process-wide activity log for `data_dir`. Idempotent: the
/// first call wins (one engine process serves one data dir).
pub fn init(data_dir: &Path) {
    let _ = LOGGER.get_or_init(|| {
        let log_dir = log_dir(data_dir);
        let _ = std::fs::create_dir_all(&log_dir);
        Logger {
            data_dir: data_dir.to_path_buf(),
            log_dir,
            state: Mutex::new(LogState {
                seq: 0,
                day: String::new(),
                file: None,
            }),
            recent: Mutex::new(VecDeque::with_capacity(RECENT_CAP)),
        }
    });
}

/// Whether the activity log has been initialised in this process.
pub fn is_initialized() -> bool {
    LOGGER.get().is_some()
}

/// The data dir the logger was initialised with.
pub fn data_dir() -> Option<&'static Path> {
    LOGGER.get().map(|logger| logger.data_dir.as_path())
}

/// Run `fut` with `trace` as the current trace id (events emitted inside it
/// inherit it unless they set their own).
pub async fn in_trace<F: Future>(trace: impl Into<String>, fut: F) -> F::Output {
    TRACE
        .scope(std::cell::RefCell::new(trace.into()), fut)
        .await
}

/// The current task's trace id, if [`in_trace`] set one.
pub fn current_trace() -> Option<String> {
    TRACE.try_with(|trace| trace.borrow().clone()).ok()
}

pub(crate) fn set_current_trace(trace: String) {
    let _ = TRACE.try_with(|current| current.replace(trace));
}

pub(crate) fn message_trace(chat: &str, message: &str) -> String {
    format!("message-{}:{chat}:{message}", chat.len())
}

pub(crate) fn channel_trace(binding: &str, message: &str) -> String {
    format!("channel-{}:{binding}:{message}", binding.len())
}

pub(crate) fn dispatch_trace(attempt: &str) -> String {
    format!("dispatch-{attempt}")
}

/// A new unique trace id with a readable prefix (`chat`, `bot`, `rpc`, …).
pub fn new_trace(prefix: &str) -> String {
    make_trace(prefix)
}

fn make_trace(prefix: &str) -> String {
    let n = FALLBACK_SEQ.fetch_add(1, Ordering::Relaxed);
    let rand = uuid::Uuid::new_v4().simple().to_string();
    format!("{prefix}-{:x}{:x}-{}", now_ms(), n & 0xff, &rand[..6])
}

/// Start an event: `level` in debug/info/warn/error.
pub fn event(level: &str, category: &str, action: &str, summary: impl Into<String>) -> Event {
    Event {
        ts: now_ms(),
        time: String::new(),
        seq: 0,
        pid: 0,
        level: level.to_string(),
        category: category.to_string(),
        action: action.to_string(),
        summary: summary.into(),
        trace: current_trace(),
        chat: None,
        bot: None,
        ticket: None,
        actor: None,
        ok: None,
        duration_ms: None,
        code: None,
        error: None,
        data: None,
        report: false,
    }
}

pub fn debug(category: &str, action: &str, summary: impl Into<String>) -> Event {
    event("debug", category, action, summary)
}
pub fn info(category: &str, action: &str, summary: impl Into<String>) -> Event {
    event("info", category, action, summary)
}
pub fn warn(category: &str, action: &str, summary: impl Into<String>) -> Event {
    event("warn", category, action, summary)
}
pub fn error(category: &str, action: &str, summary: impl Into<String>) -> Event {
    event("error", category, action, summary)
}

/// Builder for one activity event. `.emit()` writes it.
#[derive(Clone, Debug)]
pub struct Event {
    pub ts: i64,
    pub time: String,
    pub seq: u64,
    pub pid: u32,
    pub level: String,
    pub category: String,
    pub action: String,
    pub summary: String,
    pub trace: Option<String>,
    pub chat: Option<String>,
    pub bot: Option<String>,
    pub ticket: Option<String>,
    pub actor: Option<String>,
    pub ok: Option<bool>,
    pub duration_ms: Option<u64>,
    pub code: Option<String>,
    pub error: Option<String>,
    pub data: Option<Value>,
    pub report: bool,
}

impl Event {
    pub fn trace(mut self, trace: impl Into<String>) -> Self {
        let trace = trace.into();
        if !trace.trim().is_empty() {
            self.trace = Some(trace);
        }
        self
    }
    pub fn ensure_trace(mut self, prefix: &str) -> Self {
        if self.trace.is_none() {
            self.trace = Some(make_trace(prefix));
        }
        self
    }
    pub fn chat(mut self, chat: impl Into<String>) -> Self {
        let chat = chat.into();
        if !chat.trim().is_empty() {
            self.chat = Some(chat);
        }
        self
    }
    pub fn bot(mut self, bot: impl Into<String>) -> Self {
        let bot = bot.into();
        if !bot.trim().is_empty() {
            self.bot = Some(bot);
        }
        self
    }
    pub fn ticket(mut self, ticket: impl Into<String>) -> Self {
        let ticket = ticket.into();
        if !ticket.trim().is_empty() {
            self.ticket = Some(ticket);
        }
        self
    }
    pub fn actor(mut self, actor: impl Into<String>) -> Self {
        let actor = actor.into();
        if !actor.trim().is_empty() {
            self.actor = Some(actor);
        }
        self
    }
    pub fn ok(mut self, ok: bool) -> Self {
        self.ok = Some(ok);
        self
    }
    pub fn duration(mut self, elapsed: Duration) -> Self {
        self.duration_ms = Some(elapsed.as_millis().min(u64::MAX as u128) as u64);
        self
    }
    pub fn code(mut self, code: impl Into<String>) -> Self {
        let code = code.into();
        if !code.trim().is_empty() {
            self.code = Some(code);
        }
        self
    }
    pub fn error(mut self, error: impl Into<String>) -> Self {
        let error = error.into();
        if !error.trim().is_empty() {
            if self.code.is_none() {
                self.code = extract_code(&error);
            }
            self.error = Some(truncate_chars(&error, MAX_ERROR_CHARS));
        }
        self
    }
    pub fn data(mut self, data: Value) -> Self {
        if !data.is_null() {
            self.data = Some(bound_json(redact_data(data)));
        }
        self
    }
    /// Force this event through the error-feedback pipeline even at a
    /// non-error level.
    pub fn report(mut self) -> Self {
        self.report = true;
        self
    }

    /// Write the event. Returns the stored line (or `None` when the log was
    /// not initialised).
    pub fn emit(mut self) -> Option<ActivityEvent> {
        let logger = LOGGER.get()?;
        if self.time.is_empty() {
            self.time = Local::now().to_rfc3339_opts(SecondsFormat::Millis, false);
        }
        self.pid = std::process::id();
        self.summary = truncate_chars(
            &nia_proto::redact::redact_output(self.summary.trim()),
            MAX_SUMMARY_CHARS,
        );
        if let Some(error) = self.error.take() {
            self.error = Some(truncate_chars(
                &nia_proto::redact::redact_command_output(error.trim()),
                MAX_ERROR_CHARS,
            ));
        }
        if self.code.is_none() {
            let hay = self.error.as_deref().unwrap_or(&self.summary);
            self.code = extract_code(hay);
        }
        let mut stored = ActivityEvent {
            schema: SCHEMA,
            ts: self.ts,
            time: self.time.clone(),
            seq: 0,
            pid: self.pid,
            level: self.level.clone(),
            category: self.category.clone(),
            action: self.action.clone(),
            summary: self.summary.clone(),
            trace: self.trace.clone(),
            chat: self.chat.clone(),
            bot: self.bot.clone(),
            ticket: self.ticket.clone(),
            actor: self.actor.clone(),
            ok: self.ok,
            duration_ms: self.duration_ms,
            code: self.code.clone(),
            error: self.error.clone(),
            data: self.data.clone(),
            report: false,
        };
        let upstream_failure = self.ok == Some(false)
            && self
                .code
                .as_deref()
                .and_then(|code| code.parse::<u16>().ok())
                .is_some_and(|code| (500..600).contains(&code));
        let reportable = self.report || self.level == "error" || upstream_failure;
        {
            let mut state = lock(&logger.state);
            state.seq += 1;
            stored.seq = state.seq;
            let day = Local::now().format("%Y-%m-%d").to_string();
            if state.day != day || state.file.is_none() {
                state.file = open_day_file(logger, &day);
                state.day = day;
                prune_old(&logger.log_dir);
            }
            if let Some(file) = state.file.as_mut() {
                if let Ok(mut line) = serde_json::to_string(&stored) {
                    line.push('\n');
                    let _ = file.write_all(line.as_bytes());
                    let _ = file.flush();
                }
            }
        }
        {
            let mut recent = lock(&logger.recent);
            if recent.len() >= RECENT_CAP {
                recent.pop_front();
            }
            recent.push_back(stored.clone());
        }
        if reportable
            && stored.category != "feedback"
            && !crate::feedback::is_feedback_chat(stored.chat.as_deref())
        {
            crate::feedback::enqueue_error(&stored);
        }
        Some(stored)
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn open_day_file(logger: &Logger, day: &str) -> Option<File> {
    let _ = std::fs::create_dir_all(&logger.log_dir);
    let path = logger.log_dir.join(format!("activity-{day}.jsonl"));
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        options.mode(0o600);
        let file = options.open(path).ok()?;
        file.set_permissions(std::fs::Permissions::from_mode(0o600))
            .ok()?;
        Some(file)
    }
    #[cfg(not(unix))]
    options.open(path).ok()
}

fn prune_old(dir: &Path) {
    let cutoff = (Utc::now() - chrono::Duration::days(KEEP_DAYS))
        .format("%Y-%m-%d")
        .to_string();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let Some(day) = name
            .strip_prefix("activity-")
            .and_then(|rest| rest.strip_suffix(".jsonl"))
        else {
            continue;
        };
        if day < cutoff.as_str() {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Unix epoch milliseconds.
pub fn now_ms() -> i64 {
    Utc::now().timestamp_millis()
}

pub fn truncate_chars(input: &str, max_chars: usize) -> String {
    if input.chars().count() <= max_chars {
        return input.to_string();
    }
    let mut out: String = input.chars().take(max_chars).collect();
    out.push_str("…（已截断）");
    out
}

/// Keep a JSON value's serialised size bounded.
fn bound_json(value: Value) -> Value {
    match serde_json::to_string(&value) {
        Ok(text) if text.len() <= MAX_DATA_BYTES => value,
        Ok(text) => {
            let head: String = text.chars().take(MAX_DATA_BYTES).collect();
            serde_json::json!({ "_truncated": true, "_bytes": text.len(), "_preview": head })
        }
        Err(_) => Value::Null,
    }
}

fn redact_data(data: Value) -> Value {
    match data {
        Value::Object(values) => Value::Object(
            values
                .into_iter()
                .map(|(key, value)| {
                    let normalized: String = key
                        .chars()
                        .filter(char::is_ascii_alphanumeric)
                        .map(|ch| ch.to_ascii_lowercase())
                        .collect();
                    let private = [
                        "token",
                        "password",
                        "secret",
                        "credential",
                        "privatekey",
                        "authorization",
                    ]
                    .iter()
                    .any(|part| normalized.contains(part))
                        || matches!(
                            normalized.as_str(),
                            "key"
                                | "apikey"
                                | "accesskey"
                                | "cookie"
                                | "env"
                                | "headers"
                                | "database64"
                                | "imagepayloads"
                        );
                    (
                        key,
                        if private {
                            Value::String("<omitted>".into())
                        } else {
                            redact_data(value)
                        },
                    )
                })
                .collect(),
        ),
        Value::Array(values) => Value::Array(values.into_iter().map(redact_data).collect()),
        Value::String(text) => Value::String(nia_proto::redact::redact_output(&truncate_chars(
            &text,
            MAX_DATA_BYTES,
        ))),
        other => other,
    }
}

/// Pull a meaningful HTTP / business error code (e.g. 520, 502, 429) out of
/// a message. Only 3-digit 4xx/5xx numbers near a status/HTTP/code word count.
pub fn extract_code(message: &str) -> Option<String> {
    let lower = message.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    for needle in ["status", "http", "code"] {
        let mut from = 0;
        while let Some(pos) = lower[from..].find(needle) {
            let at = from + pos + needle.len();
            from = at;
            // Look at the next 24 bytes for a 3-digit 4xx/5xx number.
            let window_end = (at + 24).min(bytes.len());
            let mut i = at;
            while i < window_end {
                if bytes[i].is_ascii_digit() {
                    let start = i;
                    while i < bytes.len() && bytes[i].is_ascii_digit() {
                        i += 1;
                    }
                    // Preceded by a digit-run boundary: exactly three digits.
                    if i - start == 3 {
                        let code = &lower[start..i];
                        if let Ok(n) = code.parse::<u16>() {
                            if (400..=599).contains(&n) {
                                return Some(code.to_string());
                            }
                        }
                    }
                } else {
                    i += 1;
                }
            }
        }
    }
    // Bare cloudflare-style `520 Bad Gateway` / `Error 520` tokens.
    for token in lower.split(|c: char| !c.is_ascii_alphanumeric()) {
        if token.len() == 3 {
            if let Ok(n) = token.parse::<u16>() {
                if (500..=599).contains(&n) && lower.contains("error") {
                    return Some(token.to_string());
                }
            }
        }
    }
    None
}

/// Copy of the recent in-memory events (oldest first), for feedback fragments.
pub fn recent_events() -> Vec<ActivityEvent> {
    LOGGER
        .get()
        .map(|logger| lock(&logger.recent).iter().cloned().collect())
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------
// RPC boundary observer
// ---------------------------------------------------------------------------

/// Wrap the engine's RPC service so every user action that changes something
/// (and every failed call) lands in the activity log with its trace, caller,
/// outcome and duration. High-frequency reads / polls are passed through
/// untouched so the log stays readable.
pub fn observe(
    service: std::sync::Arc<dyn nia_rpc::RpcService>,
) -> std::sync::Arc<dyn nia_rpc::RpcService> {
    std::sync::Arc::new(Observed {
        inner: service,
        agent_trace: None,
    })
}

pub(crate) fn observe_agent(
    service: std::sync::Arc<dyn nia_rpc::RpcService>,
    trace: impl Fn(&str) -> Option<String> + Send + Sync + 'static,
) -> std::sync::Arc<dyn nia_rpc::RpcService> {
    std::sync::Arc::new(Observed {
        inner: service,
        agent_trace: Some(Box::new(trace)),
    })
}

type AgentTrace = dyn Fn(&str) -> Option<String> + Send + Sync;

struct Observed {
    inner: std::sync::Arc<dyn nia_rpc::RpcService>,
    agent_trace: Option<Box<AgentTrace>>,
}

/// Reads and polls the UI sends continuously; not user actions worth a line.
fn is_poll(method: &str) -> bool {
    if matches!(
        method,
        nia_rpc::methods::FOCUS_CHAT | nia_rpc::methods::GET_LOG_VIEWER_URL
    ) {
        return false;
    }
    matches!(
        method,
        "SetViewportFocus"
            | "ProbeSync"
            | "SyncStatus"
            | "ChatTail"
            | "ComposerCatalog"
            | "EngineInfo"
            | "EngineReady"
            | "DeviceStats"
            | "WarmStart"
            | "WarmStop"
            | "RetainTerminal"
            | "RetainChat"
            | nia_rpc::methods::WRITE_TERMINAL
            | nia_rpc::methods::RESIZE_TERMINAL
            | nia_rpc::methods::UPLOAD_CHUNK
    ) || method.starts_with("Watch")
        || method.starts_with("Get")
        || method.starts_with("List")
        || method.starts_with("Search")
        || method.starts_with("Read")
        || method.starts_with("Poll")
        || method.starts_with("Refresh")
}

fn str_param(params: &Value, keys: &[&str]) -> Option<String> {
    for key in keys {
        if let Some(text) = params.get(*key).and_then(Value::as_str) {
            let text = text.trim();
            if !text.is_empty() {
                return Some(text.chars().take(160).collect());
            }
        }
    }
    None
}

fn sensitive_rpc(method: &str) -> bool {
    matches!(
        method,
        nia_rpc::methods::PAIRING_JOIN
            | nia_rpc::methods::RELAY_AGENT_LOGIN_CALLBACK
            | nia_rpc::methods::COMPLETE_AGENT_LOGIN
    ) || {
        let lower = method.to_ascii_lowercase();
        ["key", "token", "secret", "password", "credential"]
            .iter()
            .any(|word| lower.contains(word))
    }
}

/// A bounded preview of a call, with credential and binary payloads omitted.
fn params_preview(method: &str, params: &Value) -> Option<Value> {
    match method {
        nia_rpc::methods::PUBLISH_IMAGE => {
            return Some(serde_json::json!({
                "encodedBytes": params.get("data").and_then(Value::as_str).map(str::len),
            }));
        }
        nia_rpc::methods::PUBLISH_VISUAL => return None,
        _ if sensitive_rpc(method) => return None,
        _ => {}
    }
    let bounded = match params {
        Value::Object(map) => {
            let mut out = serde_json::Map::new();
            for (key, value) in map {
                let value = match value {
                    Value::String(text) if text.chars().count() > 900 => Value::String(format!(
                        "{}…（{} 字符）",
                        text.chars().take(900).collect::<String>(),
                        text.chars().count()
                    )),
                    other => other.clone(),
                };
                out.insert(key.clone(), value);
            }
            Value::Object(out)
        }
        other => other.clone(),
    };
    (!bounded.is_null()).then_some(bounded)
}

#[async_trait::async_trait]
impl nia_rpc::RpcService for Observed {
    async fn handle(
        &self,
        method: &str,
        params: Value,
    ) -> Result<nia_rpc::RpcReply, nia_rpc::RpcError> {
        if !is_initialized() || is_poll(method) {
            return self.inner.handle(method, params).await;
        }
        let started = std::time::Instant::now();
        let caller = nia_rpc::caller();
        let agent_chat = match &caller {
            nia_rpc::Caller::Agent { chat } => chat.as_deref(),
            _ => None,
        };
        let trace = agent_chat
            .and_then(|chat| self.agent_trace.as_ref().and_then(|lookup| lookup(chat)))
            .or_else(current_trace)
            .unwrap_or_else(|| make_trace("rpc"));
        let actor = match &caller {
            nia_rpc::Caller::Local => "app",
            nia_rpc::Caller::Agent { .. } => "agent",
            nia_rpc::Caller::Peer { .. } => "remote",
        };
        let chat = agent_chat
            .map(str::to_owned)
            .or_else(|| str_param(&params, &["chatId", "chat"]));
        let bot = str_param(&params, &["botId", "bot"]);
        let ticket = str_param(&params, &["ticketId", "ticket"]);
        let preview = params_preview(method, &params);
        let (result, trace) = in_trace(trace.clone(), async {
            let result = self.inner.handle(method, params).await;
            (result, current_trace().unwrap_or(trace))
        })
        .await;
        let elapsed = started.elapsed();
        let category = if bot.is_some()
            || ticket.is_some()
            || method.contains("Bot")
            || method.contains("Ticket")
            || method.starts_with("Heartbeat")
        {
            "bot"
        } else {
            "user"
        };
        let mut event = match &result {
            Ok(_) => info(category, &format!("rpc.{method}"), format!("操作 {method}")).ok(true),
            Err(err) => {
                let level = match err {
                    nia_rpc::RpcError::BadParams(_) | nia_rpc::RpcError::UnknownMethod(_) => "warn",
                    _ => "error",
                };
                let mut failure = event(
                    level,
                    category,
                    &format!("rpc.{method}"),
                    format!("操作 {method} 失败"),
                )
                .ok(false);
                if !sensitive_rpc(method) {
                    failure = failure.error(err.to_string());
                }
                failure
            }
        }
        .trace(trace)
        .actor(actor)
        .duration(elapsed);
        if let Some(chat) = chat {
            event = event.chat(chat);
        }
        if let Some(bot) = bot {
            event = event.bot(bot);
        }
        if let Some(ticket) = ticket {
            event = event.ticket(ticket);
        }
        let mut data = serde_json::json!({ "method": method });
        if let Some(preview) = preview {
            data["params"] = preview;
        }
        if let Some(record) = caller.record() {
            data["caller"] = record;
        }
        event.data(data).emit();
        result
    }
}

// ---------------------------------------------------------------------------
// Querying
// ---------------------------------------------------------------------------

/// Filters for [`query`]. Every field is optional; an empty query returns the
/// newest events first.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LogQuery {
    /// Case-insensitive substring of summary / error / action / data.
    pub q: Option<String>,
    /// Minimum severity: `debug` | `info` | `warn` | `error`.
    pub level: Option<String>,
    /// Category, or comma-separated categories.
    pub category: Option<String>,
    /// Action prefix or exact action (comma-separated allowed).
    pub action: Option<String>,
    pub trace: Option<String>,
    pub chat: Option<String>,
    pub bot: Option<String>,
    pub ticket: Option<String>,
    /// Only successful / only failed events.
    pub ok: Option<bool>,
    /// Only error-level events.
    pub errors_only: Option<bool>,
    /// Epoch ms lower bound.
    pub since: Option<i64>,
    /// Epoch ms upper bound.
    pub until: Option<i64>,
    /// Max events returned (default 300, max 5000).
    pub limit: Option<usize>,
    /// Skip this many matching events (paging).
    pub offset: Option<usize>,
    /// `desc` (newest first, default) or `asc` (chronological: a trace chain).
    pub order: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LogQueryResult {
    pub events: Vec<ActivityEvent>,
    pub count: usize,
    pub limit: usize,
    pub offset: usize,
    pub order: String,
    pub files: Vec<String>,
    pub truncated: bool,
}

fn level_rank(level: &str) -> u8 {
    match level {
        "debug" => 0,
        "info" => 1,
        "warn" => 2,
        "error" => 3,
        _ => 1,
    }
}

fn matches(event: &ActivityEvent, query: &LogQuery, needle: &str) -> bool {
    if let Some(level) = query
        .level
        .as_deref()
        .map(str::trim)
        .filter(|l| !l.is_empty())
    {
        if level_rank(&event.level) < level_rank(&level.to_ascii_lowercase()) {
            return false;
        }
    }
    if query.errors_only == Some(true) && event.level != "error" {
        return false;
    }
    if let Some(category) = query
        .category
        .as_deref()
        .map(str::trim)
        .filter(|c| !c.is_empty())
    {
        if !category
            .split(',')
            .map(str::trim)
            .any(|c| c.eq_ignore_ascii_case(&event.category))
        {
            return false;
        }
    }
    if let Some(action) = query
        .action
        .as_deref()
        .map(str::trim)
        .filter(|a| !a.is_empty())
    {
        if !action
            .split(',')
            .map(str::trim)
            .any(|a| event.action == a || event.action.starts_with(&format!("{a}.")))
        {
            return false;
        }
    }
    if let Some(trace) = query.trace.as_deref().filter(|v| !v.is_empty()) {
        if event.trace.as_deref() != Some(trace) {
            return false;
        }
    }
    if let Some(chat) = query.chat.as_deref().filter(|v| !v.is_empty()) {
        if event.chat.as_deref() != Some(chat) {
            return false;
        }
    }
    if let Some(bot) = query.bot.as_deref().filter(|v| !v.is_empty()) {
        if event.bot.as_deref() != Some(bot) {
            return false;
        }
    }
    if let Some(ticket) = query.ticket.as_deref().filter(|v| !v.is_empty()) {
        if event.ticket.as_deref() != Some(ticket) {
            return false;
        }
    }
    if let Some(ok) = query.ok {
        if event.ok != Some(ok) {
            return false;
        }
    }
    if let Some(since) = query.since {
        if event.ts < since {
            return false;
        }
    }
    if let Some(until) = query.until {
        if event.ts > until {
            return false;
        }
    }
    if !needle.is_empty() {
        let advanced = SearchText::of(event);
        let hit = advanced.summary.contains(needle)
            || advanced.action.contains(needle)
            || advanced.category.contains(needle)
            || advanced.trace.contains(needle)
            || advanced.chat.contains(needle)
            || advanced.bot.contains(needle)
            || event
                .ticket
                .as_deref()
                .is_some_and(|ticket| ticket.to_lowercase().contains(needle))
            || event
                .code
                .as_deref()
                .is_some_and(|code| code.to_lowercase().contains(needle))
            || advanced.error.contains(needle)
            || advanced.data.contains(needle);
        if !hit {
            return false;
        }
    }
    true
}

struct SearchText {
    summary: String,
    action: String,
    category: String,
    trace: String,
    chat: String,
    bot: String,
    error: String,
    data: String,
}

impl SearchText {
    fn of(event: &ActivityEvent) -> Self {
        Self {
            summary: event.summary.to_lowercase(),
            action: event.action.to_lowercase(),
            category: event.category.to_lowercase(),
            trace: event.trace.as_deref().unwrap_or("").to_lowercase(),
            chat: event.chat.as_deref().unwrap_or("").to_lowercase(),
            bot: event.bot.as_deref().unwrap_or("").to_lowercase(),
            error: event.error.as_deref().unwrap_or("").to_lowercase(),
            data: event
                .data
                .as_ref()
                .map(|d| d.to_string().to_lowercase())
                .unwrap_or_default(),
        }
    }
}

/// Query the activity log for `data_dir` (or the logger's own dir when the
/// process logger wasn't initialised).
pub fn query(data_dir: &Path, query: &LogQuery) -> LogQueryResult {
    let dir = log_dir(data_dir);
    let limit = query.limit.unwrap_or(300).clamp(1, 5000);
    let offset = query.offset.unwrap_or(0);
    let order = match query.order.as_deref() {
        Some(o) if o.eq_ignore_ascii_case("asc") => "asc",
        _ => "desc",
    };
    let needle = query
        .q
        .as_deref()
        .map(|q| q.trim().to_lowercase())
        .unwrap_or_default();
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .map(|entries| {
            entries
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| {
                    path.file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.starts_with("activity-") && n.ends_with(".jsonl"))
                })
                .collect()
        })
        .unwrap_or_default();
    files.sort();
    let file_names: Vec<String> = files
        .iter()
        .filter_map(|p| p.file_name().and_then(|n| n.to_str()).map(str::to_owned))
        .collect();
    if order == "desc" {
        files.reverse();
    }
    let mut events = Vec::new();
    let mut count = 0;
    let mut scanned = 0usize;
    let mut truncated = false;
    'files: for file in files {
        let lines: Box<dyn Iterator<Item = std::io::Result<Vec<u8>>>> = if order == "desc" {
            let Ok(Some(mut lines)) = crate::run_journal::RevLines::open(&file) else {
                continue;
            };
            Box::new(std::iter::from_fn(move || lines.next_line().transpose()))
        } else {
            let Ok(handle) = File::open(&file) else {
                continue;
            };
            Box::new(BufReader::new(handle).split(b'\n'))
        };
        for line in lines.map_while(Result::ok) {
            scanned += 1;
            if scanned > MAX_SCAN_LINES {
                truncated = true;
                break 'files;
            }
            if line.is_empty() {
                continue;
            }
            let Ok(event) = serde_json::from_slice::<ActivityEvent>(&line) else {
                continue;
            };
            if matches(&event, query, &needle) {
                if count >= offset {
                    events.push(event);
                }
                count += 1;
                if events.len() >= limit {
                    break 'files;
                }
            }
        }
    }
    LogQueryResult {
        count,
        events,
        limit,
        offset,
        order: order.to_string(),
        files: file_names,
        truncated,
    }
}

/// One trace's events, chronological.
pub fn trace_events(data_dir: &Path, trace: &str, limit: usize) -> LogQueryResult {
    query(
        data_dir,
        &LogQuery {
            trace: Some(trace.to_string()),
            order: Some("asc".into()),
            limit: Some(limit),
            ..LogQuery::default()
        },
    )
}

// ---------------------------------------------------------------------------
// Tracing bridge
// ---------------------------------------------------------------------------

/// Record a `tracing::error!` event (forwarded from the process error sink in
/// `apps/nia/src/crash.rs`). These become `error` activity events and feed the
/// feedback uploader.
pub fn record_tracing_error(target: &str, message: &str, file: Option<&str>, line: Option<u32>) {
    if !is_initialized() {
        return;
    }
    // Same (target, location, first line) within 30s is one event: a retry
    // loop must not flood the log file.
    {
        static SEEN: std::sync::OnceLock<
            std::sync::Mutex<std::collections::HashMap<String, std::time::Instant>>,
        > = std::sync::OnceLock::new();
        let sig = format!("{target}|{}|{file:?}:{line:?}", first_line(message));
        let mut guard = SEEN
            .get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let now = std::time::Instant::now();
        if let Some(seen) = guard.get(&sig)
            && now.duration_since(*seen) < std::time::Duration::from_secs(30)
        {
            return;
        }
        if guard.len() > 512 {
            guard.clear();
        }
        guard.insert(sig, now);
    }
    let category = if target.starts_with("nia::bot") || target.contains("::bot") {
        "bot"
    } else {
        "error"
    };
    let location = match (file, line) {
        (Some(f), Some(l)) => format!("{f}:{l}"),
        (Some(f), None) => f.to_string(),
        _ => target.to_string(),
    };
    let mut event = error(
        category,
        if category == "bot" {
            "bot.error"
        } else {
            "engine.error"
        },
        first_line(message),
    )
    .error(message)
    .ensure_trace("err");
    event = event.data(serde_json::json!({ "target": target, "location": location }));
    event.emit();
}

/// Record a panic into the activity log as an error.
pub fn record_panic(message: &str, location: Option<&str>, backtrace: Option<&str>) {
    if !is_initialized() {
        return;
    }
    let mut event = error("error", "engine.panic", first_line(message))
        .error(message)
        .ensure_trace("panic");
    event = event.data(serde_json::json!({
        "location": location,
        "backtrace": backtrace.map(|b| truncate_chars(b, 8_000)),
    }));
    event.emit();
}

fn first_line(text: &str) -> String {
    let line = text.lines().next().unwrap_or(text).trim();
    truncate_chars(line, 200)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_meaningful_http_codes() {
        assert_eq!(
            extract_code("HTTP 520: cloudflare origin error").as_deref(),
            Some("520")
        );
        assert_eq!(
            extract_code("upstream returned status=502").as_deref(),
            Some("502")
        );
        assert_eq!(
            extract_code("model call failed: status code 429 too many requests").as_deref(),
            Some("429")
        );
        assert_eq!(
            extract_code("error 503 from provider").as_deref(),
            Some("503")
        );
        assert_eq!(extract_code("chat 12345 not found"), None);
        assert_eq!(extract_code("all good"), None);
    }

    #[test]
    fn truncation_is_bounded_in_chars() {
        let text = "汉".repeat(50);
        let cut = truncate_chars(&text, 10);
        assert!(cut.starts_with("汉汉汉汉汉汉汉汉汉汉"));
        assert!(cut.ends_with("已截断）"));
        assert!(cut.chars().count() < 20);
    }

    #[tokio::test]
    async fn activity_trace_follows_task_and_switches_to_new_message() {
        let first = message_trace("chat", "first");
        let second = message_trace("chat", "second");
        let child = tokio::spawn(in_trace(first.clone(), async move {
            assert_eq!(current_trace().as_deref(), Some(first.as_str()));
            set_current_trace(second.clone());
            tokio::task::yield_now().await;
            assert_eq!(info("chat", "turn.steered", "steer").trace, Some(second));
        }));
        child.await.unwrap();
        assert!(current_trace().is_none());
        assert_ne!(channel_trace("a:b", "c"), channel_trace("a", "b:c"));
    }

    #[test]
    fn activity_parameters_redact_nested_secrets_and_skip_inline_image() {
        let params = serde_json::json!({
            "prompt": "keep this explanation",
            "options": [{"api_key": "private", "headers": {"Cookie": "private"}}],
        });
        let value = redact_data(params);
        assert_eq!(value["prompt"], "keep this explanation");
        assert_eq!(value["options"][0]["api_key"], "<omitted>");
        assert_eq!(value["options"][0]["headers"], "<omitted>");
        assert_eq!(
            params_preview(
                nia_rpc::methods::PUBLISH_IMAGE,
                &serde_json::json!({"data": "private"})
            ),
            Some(serde_json::json!({"encodedBytes": 7})),
        );
        assert_eq!(
            params_preview(
                nia_rpc::methods::PAIRING_JOIN,
                &serde_json::json!({"code": "000000"})
            ),
            None,
        );
        assert!(is_poll(nia_rpc::methods::WRITE_TERMINAL));
        assert!(is_poll(nia_rpc::methods::UPLOAD_CHUNK));
    }

    #[test]
    fn query_filters_and_orders() {
        let dir = std::env::temp_dir().join(format!("nia-activity-test-{}", uuid::Uuid::new_v4()));
        let log = log_dir(&dir);
        std::fs::create_dir_all(&log).unwrap();
        let day = Local::now().format("%Y-%m-%d").to_string();
        let mut lines = String::new();
        for (i, (level, cat, action, summary, trace)) in [
            ("info", "chat", "turn.user_message", "用户发送消息", "t1"),
            ("error", "bot", "turn.failed", "Bot 回复失败", "t1"),
            ("info", "bot", "outbox.sent", "消息已发送", "t2"),
        ]
        .into_iter()
        .enumerate()
        {
            let event = ActivityEvent {
                schema: SCHEMA,
                ts: 1000 + i as i64,
                time: "2026-01-01T00:00:00.000+00:00".into(),
                seq: i as u64 + 1,
                pid: 1,
                level: level.into(),
                category: cat.into(),
                action: action.into(),
                summary: summary.into(),
                trace: Some(trace.into()),
                code: (level == "error").then(|| "520".to_string()),
                ..Default::default()
            };
            lines.push_str(&serde_json::to_string(&event).unwrap());
            lines.push('\n');
        }
        std::fs::write(log.join(format!("activity-{day}.jsonl")), lines).unwrap();
        let all = query(&dir, &LogQuery::default());
        assert_eq!(all.count, 3);
        assert_eq!(all.events[0].action, "outbox.sent");
        let errors = query(
            &dir,
            &LogQuery {
                errors_only: Some(true),
                ..Default::default()
            },
        );
        assert_eq!(errors.count, 1);
        assert_eq!(errors.events[0].code.as_deref(), Some("520"));
        let chain = trace_events(&dir, "t1", 10);
        assert_eq!(
            chain
                .events
                .iter()
                .map(|e| e.action.as_str())
                .collect::<Vec<_>>(),
            vec!["turn.user_message", "turn.failed"]
        );
        let q = query(
            &dir,
            &LogQuery {
                q: Some("520".into()),
                ..Default::default()
            },
        );
        assert_eq!(q.count, 1);
        let bot = query(
            &dir,
            &LogQuery {
                bot: None,
                category: Some("bot".into()),
                ..Default::default()
            },
        );
        assert_eq!(bot.count, 2);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
