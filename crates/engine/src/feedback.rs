//! Periodic error feedback through the Bot ticket system.
//!
//! When the "反馈错误日志" switch is on, the engine runs a low-frequency
//! background scanner over its own activity log (`logs/activity/activity-*.jsonl`).
//! It remembers a byte cursor per file plus the error signatures it has
//! already turned into tickets, so each new App-level error (for example an
//! engine panic, a failed RPC, or an upstream HTTP 520) becomes one scrubbed
//! diagnostic report in `logs/feedback-pending.jsonl` and then one log-analysis
//! ticket in the Bot ledger. The scanner never calls GitHub or opens an Issue
//! itself: a Bot worker analyses the report and uses the user's local `gh` CLI
//! (`gh issue list` / `gh issue view` / `gh issue create`) to dedupe and open
//! the GitHub Issue.
//!
//! Errors raised inside a user's conversation (tool calls, agent turns, image
//! generation) are conversation output, not App errors, and never become
//! reports. No message body, prompt, tool output, image, local path, secret
//! or session id leaves the device; reports only carry allowlisted diagnostic
//! metadata.
//!
//! Users can also send `/feedback [说明]` in a chat: the prompt is rewritten to
//! invoke the built-in `feedback` skill, which analyses the local activity log
//! together with the user's message and reports the problem through `gh`.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::ffi::OsStr;
use std::io::{BufRead, BufReader, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;

use nia_proto::bot::{Bot, ProjectBinding, Ticket, TicketCompletionPolicy};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::activity::{self, ActivityEvent};
use crate::bot::{self, BotDeps};

const DEFAULT_REPO: &str = "blankPen/Nia";
const SKILL_NAME: &str = "feedback";
const SKILL_SOURCE: &str = include_str!("feedback_skill/SKILL.md");
/// Default scan interval: low frequency, every 6 hours.
const DEFAULT_SCAN_INTERVAL_SECS: u64 = 6 * 60 * 60;
const MIN_SCAN_INTERVAL_SECS: u64 = 1;
const MAX_SCAN_INTERVAL_SECS: u64 = 7 * 24 * 60 * 60;
/// At most this many new reports are queued per scan; the remaining log lines
/// stay behind the cursor for the next scan.
const MAX_NEW_REPORTS_PER_SCAN: usize = 10;
/// At most this many analysis tickets are created per scan.
const MAX_TICKETS_PER_SCAN: usize = 10;
const MAX_PENDING: usize = 50;
/// Persistent signature table size: old signatures are evicted oldest-first.
const MAX_SEEN_SIGNATURES: usize = 2_000;
const SCAN_STATE_FORMAT: u8 = 1;
const FRAGMENT_MAX: usize = 60;
const REPORT_FORMAT: u8 = 2;
static PENDING_WRITE: Mutex<()> = Mutex::new(());

fn default_scan_interval_secs() -> u64 {
    DEFAULT_SCAN_INTERVAL_SECS
}

fn normalize_scan_interval(secs: u64) -> u64 {
    if secs == 0 {
        DEFAULT_SCAN_INTERVAL_SECS
    } else {
        secs.clamp(MIN_SCAN_INTERVAL_SECS, MAX_SCAN_INTERVAL_SECS)
    }
}

/// The persisted switch and scan cadence.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct FeedbackSettings {
    pub enabled: bool,
    #[serde(default = "default_scan_interval_secs")]
    pub scan_interval_secs: u64,
}

impl Default for FeedbackSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            scan_interval_secs: DEFAULT_SCAN_INTERVAL_SECS,
        }
    }
}

/// One scrubbed error report kept until a log-analysis ticket is created.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingReport {
    #[serde(default)]
    format: u8,
    pub id: String,
    pub ts: i64,
    pub title: String,
    pub body: String,
    #[serde(default)]
    pub repo: String,
    #[serde(default)]
    pub github_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issue_url: Option<String>,
    #[serde(default)]
    pub attempts: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_attempt_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Error signature (`nia-fp-...` hex) used for persistent deduplication.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    local_trace: Option<String>,
}

/// Persistent incremental scan state: per-file byte cursors and the history
/// of error signatures already turned into tickets.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct ScanState {
    format: u8,
    cursors: BTreeMap<String, u64>,
    seen: BTreeMap<String, SeenSignature>,
    last_scan_at: Option<i64>,
    next_scan_at: Option<i64>,
}

impl Default for ScanState {
    fn default() -> Self {
        Self {
            format: SCAN_STATE_FORMAT,
            cursors: BTreeMap::new(),
            seen: BTreeMap::new(),
            last_scan_at: None,
            next_scan_at: None,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SeenSignature {
    first_seen: i64,
    last_seen: i64,
    #[serde(default)]
    count: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ticket_id: Option<String>,
}

/// What the settings UI and viewer show about the feedback state.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedbackStatus {
    pub enabled: bool,
    /// A local `gh` CLI was found.
    pub configured: bool,
    /// `feedback-skill` when `gh` is available, else `none`.
    pub target: String,
    pub repo: String,
    pub pending: usize,
    pub pending_reports: Vec<PendingReport>,
    pub scan_interval_secs: u64,
    pub last_scan_at: Option<i64>,
    pub next_scan_at: Option<i64>,
}

fn settings_path(data_dir: &Path) -> PathBuf {
    data_dir.join("logs").join("feedback-settings.json")
}

fn pending_path(data_dir: &Path) -> PathBuf {
    data_dir.join("logs").join("feedback-pending.jsonl")
}

fn chats_path(data_dir: &Path) -> PathBuf {
    data_dir.join("logs").join("feedback-chats.json")
}

fn state_path(data_dir: &Path) -> PathBuf {
    data_dir.join("logs").join("feedback-scan-state.json")
}

/// Load the switch (default off, default low-frequency scan interval).
pub fn load_settings(data_dir: &Path) -> FeedbackSettings {
    let mut settings = std::fs::read(settings_path(data_dir))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<FeedbackSettings>(&bytes).ok())
        .unwrap_or_default();
    settings.scan_interval_secs = normalize_scan_interval(settings.scan_interval_secs);
    settings
}

/// Persist the switch.
pub fn save_settings(data_dir: &Path, settings: &FeedbackSettings) -> std::io::Result<()> {
    let mut settings = settings.clone();
    settings.scan_interval_secs = normalize_scan_interval(settings.scan_interval_secs);
    let path = settings_path(data_dir);
    let body = serde_json::to_vec_pretty(&settings).map_err(std::io::Error::other)?;
    crate::private_file::write_private_atomic(&path, &body).map_err(std::io::Error::other)
}

/// Update any subset of the settings, preserving the other fields (the old
/// settings UI only sends `enabled`, so the scan interval must survive it).
pub fn update_settings(
    data_dir: &Path,
    enabled: Option<bool>,
    scan_interval_secs: Option<u64>,
) -> std::io::Result<FeedbackSettings> {
    let mut settings = load_settings(data_dir);
    if let Some(enabled) = enabled {
        settings.enabled = enabled;
    }
    if let Some(interval) = scan_interval_secs {
        settings.scan_interval_secs = normalize_scan_interval(interval);
    }
    save_settings(data_dir, &settings)?;
    Ok(settings)
}

fn load_state(data_dir: &Path) -> ScanState {
    let mut state = std::fs::read(state_path(data_dir))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<ScanState>(&bytes).ok())
        .unwrap_or_default();
    state.format = SCAN_STATE_FORMAT;
    state
}

fn save_state(data_dir: &Path, state: &ScanState) -> std::io::Result<()> {
    let path = state_path(data_dir);
    let body = serde_json::to_vec_pretty(state).map_err(std::io::Error::other)?;
    crate::private_file::write_private_atomic(&path, &body).map_err(std::io::Error::other)
}

fn feedback_repo() -> String {
    let repo = nia_env::var("FEEDBACK_REPO").unwrap_or_else(|| DEFAULT_REPO.to_string());
    if valid_repo(&repo) {
        repo
    } else {
        DEFAULT_REPO.to_string()
    }
}

fn valid_repo(repo: &str) -> bool {
    let mut parts = repo.split('/');
    let owner = parts.next().unwrap_or_default();
    let name = parts.next().unwrap_or_default();
    parts.next().is_none()
        && !owner.is_empty()
        && !name.is_empty()
        && owner
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// Read kept reports; records from older formats are ignored.
pub fn pending_reports(data_dir: &Path) -> Vec<PendingReport> {
    let Ok(text) = std::fs::read_to_string(pending_path(data_dir)) else {
        return Vec::new();
    };
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .filter_map(|line| serde_json::from_str::<PendingReport>(line).ok())
        .filter(|report| report.format == REPORT_FORMAT)
        .collect()
}

fn write_pending(data_dir: &Path, reports: &[PendingReport]) {
    let path = pending_path(data_dir);
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let mut body = String::new();
    for report in reports {
        if let Ok(line) = serde_json::to_string(report) {
            body.push_str(&line);
            body.push('\n');
        }
    }
    let _ = crate::private_file::write_private_atomic(&path, body.as_bytes());
}

fn push_pending(data_dir: &Path, mut report: PendingReport, reason: Option<&str>) {
    let _guard = PENDING_WRITE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut reports = pending_reports(data_dir);
    reports.retain(|r| {
        !(r.title == report.title && r.body == report.body)
            && !(report.signature.is_some() && r.signature == report.signature)
    });
    report.reason = reason.map(scrub);
    reports.push(report);
    if reports.len() > MAX_PENDING {
        let excess = reports.len() - MAX_PENDING;
        reports.drain(..excess);
    }
    write_pending(data_dir, &reports);
}

fn mutate_pending(data_dir: &Path, id: &str, update: impl FnOnce(&mut PendingReport)) {
    let _guard = PENDING_WRITE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut reports = pending_reports(data_dir);
    let Some(report) = reports.iter_mut().find(|r| r.id == id) else {
        return;
    };
    update(report);
    write_pending(data_dir, &reports);
}

fn remove_pending(data_dir: &Path, id: &str) {
    let _guard = PENDING_WRITE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut reports = pending_reports(data_dir);
    let before = reports.len();
    reports.retain(|r| r.id != id);
    if reports.len() != before {
        write_pending(data_dir, &reports);
    }
}

/// Clear failure state so the controller (or a retry) starts the report over.
fn reset_pending(data_dir: &Path) {
    let _guard = PENDING_WRITE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut reports = pending_reports(data_dir);
    if reports.is_empty() {
        return;
    }
    for report in &mut reports {
        report.attempts = 0;
        report.reason = None;
        report.chat_id = None;
    }
    write_pending(data_dir, &reports);
}

/// Current state for the UI / viewer.
pub fn status(data_dir: &Path) -> FeedbackStatus {
    let settings = load_settings(data_dir);
    let configured = locate_gh().is_some();
    let reports = pending_reports(data_dir);
    let state = load_state(data_dir);
    FeedbackStatus {
        enabled: settings.enabled,
        configured,
        target: if configured {
            "feedback-skill".to_string()
        } else {
            "none".to_string()
        },
        repo: feedback_repo(),
        pending: reports.len(),
        pending_reports: reports,
        scan_interval_secs: settings.scan_interval_secs,
        last_scan_at: state.last_scan_at,
        next_scan_at: state.next_scan_at,
    }
}

/// Resume already-consented pending reports when the switch turns on.
pub fn on_enabled(data_dir: &Path) {
    reset_pending(data_dir);
    notify_runtime(data_dir);
}

/// Re-attempt every kept report and scan the log now (viewer's "立即重试").
pub fn retry_pending(data_dir: &Path) {
    if !load_settings(data_dir).enabled {
        return;
    }
    reset_pending(data_dir);
    notify_runtime(data_dir);
}

// ---------------------------------------------------------------------------
// Local `gh` discovery
// ---------------------------------------------------------------------------

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        true
    }
}

/// Locate the user's `gh` CLI without running it: GUI launches often have a
/// bare PATH, so known install locations and the login-shell PATH are probed.
pub fn locate_gh() -> Option<PathBuf> {
    let explicit = nia_env::var("FEEDBACK_GH").map(PathBuf::from);
    let own = std::env::var_os("PATH");
    let composed = nia_harness::composed_child_path(None);
    let home = crate::repos::home_dir();
    let mut extra = vec![home.join(".local").join("bin"), home.join(".bin")];
    #[cfg(target_os = "macos")]
    {
        extra.push(PathBuf::from("/opt/homebrew/bin"));
        extra.push(PathBuf::from("/usr/local/bin"));
    }
    extra.push(PathBuf::from("/usr/bin"));
    find_gh(
        explicit.as_deref(),
        own.as_deref(),
        composed.as_deref(),
        &extra,
    )
}

fn find_gh(
    explicit: Option<&Path>,
    own_path: Option<&OsStr>,
    composed_path: Option<&OsStr>,
    extra_dirs: &[PathBuf],
) -> Option<PathBuf> {
    let program = if cfg!(windows) { "gh.exe" } else { "gh" };
    if let Some(path) = explicit
        && is_executable_file(path)
    {
        return Some(path.to_path_buf());
    }
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(path) = own_path {
        dirs.extend(std::env::split_paths(path));
    }
    dirs.extend(extra_dirs.iter().cloned());
    if let Some(path) = composed_path {
        dirs.extend(std::env::split_paths(path));
    }
    dirs.into_iter()
        .map(|dir| dir.join(program))
        .find(|candidate| is_executable_file(candidate))
}

// ---------------------------------------------------------------------------
// Built-in feedback skill
// ---------------------------------------------------------------------------

/// Write the embedded `feedback` skill into the feedback run's scratch folder in
/// both places harnesses look; returns the canonical `.agents` SKILL.md path.
fn install_skill(cwd: &Path) -> Result<PathBuf, std::io::Error> {
    let canonical = cwd
        .join(".agents")
        .join("skills")
        .join(SKILL_NAME)
        .join("SKILL.md");
    let mirror = cwd
        .join(".claude")
        .join("skills")
        .join(SKILL_NAME)
        .join("SKILL.md");
    for path in [&canonical, &mirror] {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, SKILL_SOURCE)?;
    }
    Ok(canonical)
}

// ---------------------------------------------------------------------------
// Feedback controller
// ---------------------------------------------------------------------------

fn runtimes() -> &'static Mutex<HashMap<PathBuf, Weak<FeedbackRuntime>>> {
    static RUNTIMES: OnceLock<Mutex<HashMap<PathBuf, Weak<FeedbackRuntime>>>> = OnceLock::new();
    RUNTIMES.get_or_init(|| Mutex::new(HashMap::new()))
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn read_feedback_chats(data_dir: &Path) -> Vec<String> {
    std::fs::read_to_string(chats_path(data_dir))
        .map(|text| {
            text.lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// Sessions started by the feedback skill itself must never feed back into the
/// scanner, or one report could loop forever.
pub fn is_feedback_chat(chat: Option<&str>) -> bool {
    let Some(chat) = chat.map(str::trim).filter(|chat| !chat.is_empty()) else {
        return false;
    };
    let Some(data_dir) = activity::data_dir() else {
        return false;
    };
    read_feedback_chats(data_dir).iter().any(|item| item == chat)
}

pub(crate) fn notify_runtime(data_dir: &Path) {
    if let Some(runtime) = lock(runtimes()).get(data_dir).and_then(Weak::upgrade) {
        runtime.notify.notify_one();
    }
}

/// The engine-owned periodic feedback scanner.
///
/// One runtime per data directory: enabling the switch lets it scan, changing
/// the interval or calling `on_enabled` / `retry_pending` wakes it immediately.
pub(crate) struct FeedbackRuntime {
    data_dir: PathBuf,
    deps: BotDeps,
    notify: tokio::sync::Notify,
    cancel: CancellationToken,
    task: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl FeedbackRuntime {
    pub(crate) fn start(data_dir: PathBuf, deps: BotDeps) -> Arc<Self> {
        if let Some(zombie) = lock(runtimes()).remove(&data_dir) {
            if let Some(old) = zombie.upgrade() {
                old.cancel.cancel();
            }
        }
        if load_settings(&data_dir).enabled {
            reset_pending(&data_dir);
        }
        let runtime = Arc::new(Self {
            data_dir: data_dir.clone(),
            deps,
            notify: tokio::sync::Notify::new(),
            cancel: CancellationToken::new(),
            task: Mutex::new(None),
        });
        lock(runtimes()).insert(data_dir, Arc::downgrade(&runtime));
        let weak = Arc::downgrade(&runtime);
        let cancel = runtime.cancel.clone();
        let handle = tokio::spawn(async move { controller(weak, cancel).await });
        *lock(&runtime.task) = Some(handle);
        runtime
    }

    pub(crate) async fn shutdown(&self) {
        self.cancel.cancel();
        let handle = lock(&self.task).take();
        if let Some(handle) = handle {
            let _ = handle.await;
        }
        let mut map = lock(runtimes());
        if map
            .get(&self.data_dir)
            .and_then(Weak::upgrade)
            .is_some_and(|current| std::ptr::eq(Arc::as_ptr(&current), self as *const Self))
        {
            map.remove(&self.data_dir);
        }
    }

    pub(crate) fn cancel(&self) {
        self.cancel.cancel();
    }
}

async fn controller(weak: Weak<FeedbackRuntime>, cancel: CancellationToken) {
    loop {
        let Some(runtime) = weak.upgrade() else {
            break;
        };
        if cancel.is_cancelled() {
            break;
        }
        let settings = load_settings(&runtime.data_dir);
        if settings.enabled {
            let _ = scan_once(&runtime.data_dir, &runtime.deps);
            // Re-read settings after the scan: the user may have changed the
            // interval or switched feedback off while the scan was running.
            let next = load_settings(&runtime.data_dir);
            if !next.enabled {
                continue;
            }
            let interval = Duration::from_secs(next.scan_interval_secs);
            tokio::select! {
                _ = cancel.cancelled() => break,
                _ = runtime.notify.notified() => {}
                _ = tokio::time::sleep(interval) => {}
            }
        } else {
            // Disabled: do not scan. Wait until the user enables feedback,
            // changes settings, or the runtime is cancelled.
            tokio::select! {
                _ = cancel.cancelled() => break,
                _ = runtime.notify.notified() => {}
            }
        }
    }
}

/// One scan pass: tail new activity-log lines from the persisted cursors, turn
/// unseen App errors into scrubbed pending reports, and create one
/// log-analysis ticket per pending report through the Bot ledger.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct ScanOutcome {
    new_reports: usize,
    tickets_created: usize,
}

fn scan_once(data_dir: &Path, deps: &BotDeps) -> ScanOutcome {
    let now = activity::now_ms();
    let settings = load_settings(data_dir);
    let mut state = load_state(data_dir);
    let mut pending = pending_reports(data_dir);
    let mut pending_sigs: HashSet<String> = pending
        .iter()
        .filter_map(|report| report.signature.clone())
        .collect();
    let dir = activity::log_dir(data_dir);
    let mut files: Vec<(String, PathBuf)> = std::fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            if !name.starts_with("activity-") || !name.ends_with(".jsonl") {
                return None;
            }
            Some((name, entry.path()))
        })
        .collect();
    files.sort();

    let mut new_reports = 0usize;
    let mut stop = false;
    let mut history: VecDeque<ActivityEvent> = VecDeque::new();
    for (name, path) in &files {
        if stop {
            break;
        }
        let Ok(meta) = std::fs::metadata(path) else {
            continue;
        };
        let len = meta.len();
        let mut cursor = state.cursors.get(name).copied().unwrap_or(0);
        let shrunk = cursor > len;
        if shrunk {
            cursor = 0;
        }
        if cursor == len {
            continue;
        }
        let Ok(file) = std::fs::File::open(path) else {
            continue;
        };
        let mut reader = BufReader::new(file);
        if reader.seek(SeekFrom::Start(cursor)).is_err() {
            continue;
        }
        let mut consumed = cursor;
        let mut line = String::new();
        loop {
            line.clear();
            let n = match reader.read_line(&mut line) {
                Ok(0) => break,
                Ok(n) => n,
                Err(_) => break,
            };
            // Only consume complete lines; a half-written line is picked up on
            // the next scan once the writer has flushed its newline.
            if !line.ends_with('\n') {
                break;
            }
            let line_start = consumed;
            consumed += n as u64;
            let Ok(event) = serde_json::from_str::<ActivityEvent>(line.trim()) else {
                continue;
            };
            if reportable_event(&event) {
                let sig = signature(&event);
                let sig_hex = format!("{sig:016x}");
                if let Some(seen) = state.seen.get_mut(&sig_hex) {
                    seen.last_seen = event.ts;
                    seen.count = seen.count.saturating_add(1);
                } else if pending_sigs.contains(&sig_hex) {
                    // Already queued; its ticket may still be pending retry.
                } else if new_reports >= MAX_NEW_REPORTS_PER_SCAN || pending.len() >= MAX_PENDING {
                    // Leave the cursor at this line so the next scan resumes here.
                    consumed = line_start;
                    stop = true;
                    break;
                } else {
                    let fragment = fragment_from_history(&history, &event);
                    let mut report = build_report(&event, &fragment);
                    report.signature = Some(sig_hex.clone());
                    report_event(
                        &report,
                        "info",
                        "feedback.detected",
                        "扫描发现新的错误日志，已生成脱敏报告并等待创建日志分析工单",
                    )
                    .ok(true)
                    .data(json!({
                        "reportId": report.id,
                        "title": report.title,
                        "repo": report.repo,
                        "signature": sig_hex,
                    }))
                    .emit();
                    pending.push(report.clone());
                    push_pending(data_dir, report, None);
                    pending_sigs.insert(sig_hex);
                    new_reports += 1;
                }
            }
            if history.len() >= 400 {
                history.pop_front();
            }
            history.push_back(event);
        }
        if consumed != cursor || shrunk {
            state.cursors.insert(name.clone(), consumed);
        }
    }
    let existing: HashSet<&str> = files.iter().map(|(name, _)| name.as_str()).collect();
    state.cursors.retain(|name, _| existing.contains(name.as_str()));

    let mut tickets_created = 0usize;
    for report in pending_reports(data_dir) {
        if tickets_created >= MAX_TICKETS_PER_SCAN {
            break;
        }
        match create_analysis_ticket(data_dir, deps, &report) {
            Ok(ticket) => {
                let key = report
                    .signature
                    .clone()
                    .unwrap_or_else(|| format!("report:{}", report.id));
                let at = activity::now_ms();
                let entry = state.seen.entry(key.clone()).or_insert(SeenSignature {
                    first_seen: at,
                    last_seen: at,
                    count: 1,
                    ticket_id: None,
                });
                entry.last_seen = at;
                entry.ticket_id = Some(ticket.id.clone());
                remove_pending(data_dir, &report.id);
                report_event(
                    &report,
                    "info",
                    "feedback.ticket_created",
                    "已创建日志分析工单，等待分析原因并提交反馈",
                )
                .ok(true)
                .data(json!({
                    "reportId": report.id,
                    "title": report.title,
                    "repo": report.repo,
                    "signature": key,
                    "ticketId": ticket.id,
                    "botId": ticket.bot_id,
                    "project": ticket.project.alias,
                }))
                .emit();
                tickets_created += 1;
            }
            Err(reason) => {
                let reason = scrub(&reason);
                let changed = report.attempts == 0 || report.reason.as_deref() != Some(reason.as_str());
                let at = activity::now_ms();
                mutate_pending(data_dir, &report.id, |entry| {
                    entry.attempts = 1;
                    entry.last_attempt_at = Some(at);
                    entry.reason = Some(reason.clone());
                });
                if changed {
                    report_event(
                        &report,
                        "warn",
                        "feedback.pending",
                        "错误报告已保存在待上报列表，等待创建日志分析工单",
                    )
                    .ok(false)
                    .error(&reason)
                    .data(json!({
                        "reportId": report.id,
                        "title": report.title,
                        "reason": reason,
                    }))
                    .emit();
                }
            }
        }
    }
    while state.seen.len() > MAX_SEEN_SIGNATURES {
        let Some(oldest) = state
            .seen
            .iter()
            .min_by_key(|(_, seen)| seen.last_seen)
            .map(|(key, _)| key.clone())
        else {
            break;
        };
        state.seen.remove(&oldest);
    }
    state.last_scan_at = Some(now);
    state.next_scan_at =
        Some(now.saturating_add((settings.scan_interval_secs as i64).saturating_mul(1000)));
    if let Err(err) = save_state(data_dir, &state) {
        activity::event(
            "warn",
            "feedback",
            "feedback.scan_failed",
            "反馈扫描状态保存失败",
        )
        .ok(false)
        .error(err.to_string())
        .emit();
    }
    ScanOutcome {
        new_reports,
        tickets_created,
    }
}

/// App-level errors only: errors raised inside an agent conversation and the
/// feedback subsystem's own events are ignored. The persisted log has no
/// in-memory `report` hint, so 5xx upstream failures are also recognised from
/// `ok: false` plus a 500-range HTTP status.
fn reportable_event(event: &ActivityEvent) -> bool {
    if event.category == "feedback"
        || is_feedback_chat(event.chat.as_deref())
        || is_conversation_activity(&event.action)
    {
        return false;
    }
    event.level == "error" || upstream_failure(event)
}

fn upstream_failure(event: &ActivityEvent) -> bool {
    event.ok == Some(false)
        && event
            .code
            .as_deref()
            .and_then(|code| code.trim().parse::<u16>().ok())
            .is_some_and(|code| (500..600).contains(&code))
}

fn fragment_from_history(history: &VecDeque<ActivityEvent>, event: &ActivityEvent) -> Vec<ActivityEvent> {
    let mut picked: Vec<_> = history
        .iter()
        .rev()
        .filter(|step| event.trace.is_some() && step.trace == event.trace && step.seq < event.seq)
        .take(FRAGMENT_MAX.saturating_sub(1))
        .cloned()
        .collect();
    picked.reverse();
    picked.push(event.clone());
    picked
}

fn choose_bot_project(deps: &BotDeps) -> Result<(Bot, ProjectBinding), String> {
    let bots = deps
        .bot
        .store()
        .bots()
        .map_err(|err| format!("无法读取 Bot 列表：{err}"))?;
    if bots.is_empty() {
        return Err("还没有可用的 Bot，无法创建日志分析工单".into());
    }
    let mut best: Option<(i32, Bot, ProjectBinding)> = None;
    for bot in bots {
        let projects = bot::service::projects(deps, &bot);
        for project in projects {
            let mut score = 0;
            if !bot.paused {
                score += 2;
            }
            let hay = format!("{} {}", project.alias, project.space_id).to_lowercase();
            if hay.contains("nia") {
                score += 1;
            }
            if best.as_ref().is_none_or(|(top, ..)| score > *top) {
                best = Some((score, bot.clone(), project));
            }
        }
    }
    match best {
        Some((_, bot, project)) => Ok((bot, project)),
        None => Err("没有已绑定或可用的项目，无法创建日志分析工单".into()),
    }
}

fn create_analysis_ticket(
    data_dir: &Path,
    deps: &BotDeps,
    report: &PendingReport,
) -> Result<Ticket, String> {
    let (bot, project) = choose_bot_project(deps)?;
    let skill_dir = data_dir.join("feedback-skill");
    let skill_path = install_skill(&skill_dir).ok();
    let sig = report
        .signature
        .clone()
        .unwrap_or_else(|| format!("report-{}", report.id));
    let title_head = report
        .title
        .trim_start_matches("[自动上报]")
        .trim()
        .to_string();
    let title = activity::truncate_chars(&format!("日志分析：{title_head}"), 120);
    let repo = report.repo.as_str();
    let gh = locate_gh()
        .map(|path| path.display().to_string())
        .unwrap_or_else(|| "gh".into());
    let skill_link = skill_path
        .as_ref()
        .map(|path| {
            nia_proto::invocation::Invocation::Skill {
                name: SKILL_NAME.into(),
                path: path.display().to_string(),
                command: None,
            }
            .link()
        })
        .unwrap_or_else(|| "本机 `feedback` skill（见请求里的流程说明）".into());
    // Only the fields the skill needs: no prefilled submission URL (the skill
    // must go through the local `gh` CLI) and no local trace identifiers.
    let report_json = json!({
        "id": report.id,
        "title": report.title,
        "body": report.body,
        "repo": report.repo,
        "signature": report.signature.as_deref().map(|sig| format!("nia-fp-{sig}")),
    })
    .to_string();
    let request = format!(
        "后台日志扫描发现了一个新的 Nia 应用错误，请先分析原因，再通过本机 `gh` CLI 创建或复用一条 GitHub Issue。\n\n{skill_link}\n\n请使用上面的 `feedback` skill。要求：\n- 只允许调用本机 `gh` CLI 的 issue 命令（`gh issue list` / `gh issue view` / `gh issue create` / `gh issue label list`）；禁止 curl、wget、`gh api`、脚本、直接 GitHub REST/GraphQL 或任何上报地址。\n- 本机 gh CLI 路径：优先直接调用 `{gh}`（若 `gh` 不在 PATH 中）。\n- 不读取、不输出、不写入任何 GitHub token。\n- 目标仓库：`{repo}`。\n- 先分析下面报告里的错误信息和日志片段，判断最可能的原因，并把简短的原因分析写进 Issue 正文（不要编造未出现的证据）。\n- 用 `gh issue list --repo {repo} --state all --search \"nia-fp-...\"` 按错误指纹查重：已有对应 Issue 就复用它；没有就调用 `gh issue create --repo {repo} --title ... --body-file ... --label auto-reported`。\n- 只把下面报告中的 `title` 和 `body` 作为基础，不得追加原始日志、提示词、工具输出、图片、本机路径、密钥、会话 ID 或其他标识；不要粘贴用户隐私。\n- 不要修改仓库、不要 commit、不要切分支、不要开 PR。\n- 成功后只回复 GitHub Issue 的完整链接：`https://github.com/{repo}/issues/<number>`；复用已有 Issue 时也回复它的链接。失败时说明原因，不要伪造链接。\n\n错误报告 JSON：\n```json\n{report_json}\n```\n",
        skill_link = skill_link,
        gh = gh,
        repo = repo,
        report_json = report_json,
    );
    let brief = format!(
        "做日志分析：分析后台扫描发现的 Nia 错误报告 `{}`（指纹 `nia-fp-{}`），用本机 `gh` CLI 在 `{repo}` 查重后创建或复用一条 GitHub Issue；只允许 `gh issue` 命令，不改代码、不 commit、不开 PR。",
        report.id, sig
    );
    let done_means = format!(
        "完成对报告 `{}` 的原因分析，并在 `{repo}` 用 `gh issue list/create` 创建或复用对应 Issue；成功时回报完整 Issue 链接；不改动仓库、不提交、不开 PR。",
        report.id
    );
    let slug: String = sig.chars().take(12).collect();
    let params = bot::service::CreateTicketParams {
        title,
        request,
        quote: None,
        branch_slug: format!("log-feedback-{slug}"),
        brief,
        done_means,
        project_wanted: None,
        project: Some(project),
        completion_policy: TicketCompletionPolicy::WorkerReport,
        requester: "Nia 日志扫描".into(),
        event_id: Some(format!("feedback:{sig}")),
    };
    let receipt = bot::service::create_ticket(deps, &bot, &bot::service::ServiceActor::owner(), params)?;
    Ok(receipt.ticket)
}

/// Parse a user's `/feedback [message]` prompt. Returns the rewritten prompt
/// for the harness, or `None` when the message is not a `/feedback` request.
pub(crate) fn user_feedback_prompt(data_dir: &Path, prompt: &str) -> Option<String> {
    let trimmed = prompt.trim_start();
    let rest = trimmed.strip_prefix("/feedback")?;
    if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
        return None;
    }
    let user_message = rest.trim();
    let skill_dir = data_dir.join("feedback-skill");
    let skill_path = match install_skill(&skill_dir) {
        Ok(path) => path,
        Err(err) => {
            activity::event(
                "warn",
                "feedback",
                "feedback.scan_failed",
                "安装 feedback skill 失败",
            )
            .ok(false)
            .error(err.to_string())
            .emit();
            return None;
        }
    };
    let link = nia_proto::invocation::Invocation::Skill {
        name: SKILL_NAME.into(),
        path: skill_path.display().to_string(),
        command: None,
    }
    .link();
    let repo = feedback_repo();
    let gh = locate_gh()
        .map(|path| path.display().to_string())
        .unwrap_or_else(|| "gh".into());
    let log_dir = activity::log_dir(data_dir);
    let user_section = if user_message.is_empty() {
        "用户没有补充说明：请自行查看最近的错误日志，找出最可能的问题并上报。".to_string()
    } else {
        format!(
            "用户描述（可能包含需要脱敏的内容，不要原样贴进 Issue）：\n{}",
            activity::truncate_chars(user_message, 4_000)
        )
    };
    Some(format!(
        "{link}\n\n用户在本会话发送了 `/feedback`，请调用上面的 `feedback` skill：分析本机活动日志并结合用户描述，通过本机 `gh` CLI 查重后创建或复用一条 GitHub Issue。\n\n- 目标仓库：`{repo}`\n- 本机活动日志目录：`{}`\n- 本机 gh CLI 路径：优先直接调用 `{gh}`（若 `gh` 不在 PATH 中）\n- 只允许调用本机 `gh` CLI 的 issue 命令（`gh issue list` / `gh issue view` / `gh issue create` / `gh issue label list`）；禁止使用 curl、wget、`gh api`、脚本或直接调用 GitHub REST/GraphQL API 或任何上报地址。\n- 不读取、不输出、不写入任何 GitHub token。\n- 只读取与本机活动日志中与用户描述相关的部分；只把脱敏后的诊断字段写进 Issue：不要包含原始日志、用户输入原文、提示词、工具输出、图片、本机路径、密钥或会话 ID。\n- 用错误指纹（如 `nia-fp-...`）在 `{repo}` 用 `gh issue list` 查重；已有 Issue 就复用，没有就 `gh issue create`。\n- 不要修改仓库、不要 commit、不要切分支、不要开 PR。\n- 成功后只回复 GitHub Issue 的完整链接：`https://github.com/{repo}/issues/<number>`；复用已有 Issue 时也回复它的链接。失败时说明原因，不要伪造链接。\n\n{user_section}\n",
        log_dir.display()
    ))
}


fn diagnostic_action(action: &str) -> &'static str {
    match action {
        "channel.inbound" | "channel.routed" => "channel.intake",
        "channel.route_failed" => "channel.intake_failed",
        "channel.reply" | "channel.reply_failed" => "channel.reply",
        "ticket.created" | "ticket.materialized" => "ticket.created",
        "dispatch.claimed" | "dispatch.started" | "dispatch.resumed" | "dispatch.deferred" => {
            "worker.dispatch"
        }
        "dispatch.failed" | "worker.failed" | "scheduler.failed" => "worker.dispatch_failed",
        "worker.started" | "turn.agent_started" => "turn.started",
        "tool.call" => "tool.call",
        "tool.result" => "tool.result",
        "outbox.queued" | "outbox.sending" | "outbox.delivered" | "outbox.retry"
        | "outbox.parked" | "outbox.failed" => "channel.delivery",
        "heartbeat.started" | "heartbeat.reported" | "heartbeat.failed" => "worker.heartbeat",
        "image.requested" => "image.requested",
        "image.provider_completed"
        | "image.provider_failed"
        | "image.cancelled"
        | "image.incomplete" => "image.provider",
        "image.import_started" | "image.imported" | "image.import_failed" => "image.import",
        "image.published" => "image.published",
        "turn.user_message" | "queue.accepted" | "queue.processed" | "queue.failed" => "turn.input",
        "turn.done" | "turn.replied" | "turn.interrupted" => "turn.completed",
        "turn.error" | "turn.failed" | "turn.dispatch_failed" => "turn.failed",
        "engine.panic" | "panic" => "engine.panic",
        _ if action.starts_with("rpc.") => "rpc.operation",
        _ => "engine.other",
    }
}

fn diagnostic_code(event: &ActivityEvent) -> Option<u16> {
    let code = event.code.as_deref()?.parse::<u16>().ok()?;
    (400..=599).contains(&code).then_some(code)
}

fn diagnostic_step(event: &ActivityEvent, failure_at: i64) -> Value {
    json!({
        "phase": diagnostic_action(&event.action),
        "level": match event.level.as_str() {
            "debug" => "debug",
            "info" => "info",
            "warn" => "warn",
            "error" => "error",
            _ => "unknown",
        },
        "relativeMs": event.ts.saturating_sub(failure_at),
        "ok": event.ok,
        "durationMs": event.duration_ms,
        "httpStatus": diagnostic_code(event),
    })
}

fn data_str<'a>(event: &'a ActivityEvent, key: &str) -> Option<&'a str> {
    event
        .data
        .as_ref()
        .and_then(|data| data.get(key))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

/// Single-line, scrubbed and capped text for titles and bullets.
fn collapse_line(input: &str, max: usize) -> String {
    let joined = input.split_whitespace().collect::<Vec<_>>().join(" ");
    let scrubbed = scrub(&joined);
    activity::truncate_chars(scrubbed.trim(), max)
}

fn issue_title(event: &ActivityEvent) -> String {
    let summary = collapse_line(&event.summary, 90);
    let error_head = event
        .error
        .as_deref()
        .and_then(|error| error.lines().find(|line| !line.trim().is_empty()))
        .map(|line| collapse_line(line, 90))
        .unwrap_or_default();
    let mut headline = if summary.is_empty() {
        diagnostic_action(&event.action).to_string()
    } else if event.action == "engine.panic" {
        format!("引擎崩溃：{summary}")
    } else {
        summary
    };
    // Skip the error head when the summary already carries it.
    let error_head = if error_head.is_empty() || headline == error_head {
        String::new()
    } else {
        let probe: String = error_head.chars().take(24).collect();
        if headline.contains(&probe) {
            String::new()
        } else {
            error_head
        }
    };
    if event.action == "engine.panic"
        && let Some(location) = data_str(event, "location")
    {
        headline.push_str(&format!(" @ {}", collapse_line(location, 80)));
    } else if !error_head.is_empty() {
        headline.push('：');
        headline.push_str(&error_head);
    }
    let code = diagnostic_code(event)
        .filter(|code| !headline.contains(&code.to_string()))
        .map(|code| format!("[{code}] "))
        .unwrap_or_default();
    activity::truncate_chars(&format!("[自动上报] {code}{headline}"), 120)
}

fn build_report(event: &ActivityEvent, fragment: &[ActivityEvent]) -> PendingReport {
    let fingerprint = signature(event);
    let phase = diagnostic_action(&event.action);
    let title = issue_title(event);
    let mut body = String::new();
    body.push_str("### 错误摘要\n\n");
    body.push_str(&format!(
        "- **事件**：`{}.{}`（诊断阶段 `{phase}`）\n",
        event.category, event.action
    ));
    let summary = collapse_line(&event.summary, 400);
    if !summary.is_empty() {
        body.push_str(&format!("- **摘要**：{summary}\n"));
    }
    if let Some(code) = diagnostic_code(event) {
        body.push_str(&format!("- **HTTP 状态**：{code}\n"));
    }
    if let Some(duration) = event.duration_ms {
        body.push_str(&format!("- **耗时**：{duration} ms\n"));
    }
    if !event.time.trim().is_empty() {
        body.push_str(&format!("- **发生时间**：{}\n", event.time.trim()));
    }
    body.push_str(&format!(
        "- **错误指纹**：`nia-fp-{fingerprint:016x}`（同一指纹表示同一个错误，查重时以此为准）\n"
    ));

    body.push_str("\n### 错误信息\n\n");
    match event
        .error
        .as_deref()
        .map(str::trim)
        .filter(|error| !error.is_empty())
    {
        Some(error) => {
            let text = activity::truncate_chars(&scrub(error), 4_000);
            body.push_str("```text\n");
            body.push_str(text.trim_end());
            body.push_str("\n```\n");
        }
        None => body.push_str("事件没有附带错误文本。\n"),
    }
    if let Some(target) = data_str(event, "target") {
        body.push_str(&format!(
            "\n- **来源模块**：`{}`\n",
            collapse_line(target, 120)
        ));
    }
    if let Some(location) = data_str(event, "location") {
        body.push_str(&format!("- **位置**：`{}`\n", collapse_line(location, 200)));
    }
    if let Some(backtrace) = data_str(event, "backtrace") {
        body.push_str("\n### 堆栈\n\n```text\n");
        body.push_str(activity::truncate_chars(&scrub(backtrace), 4_000).trim_end());
        body.push_str("\n```\n");
    }

    body.push_str("\n### 日志片段\n\n按发生顺序的脱敏诊断步骤：\n\n```jsonl\n");
    for item in fragment {
        body.push_str(&diagnostic_step(item, event.ts).to_string());
        body.push('\n');
    }
    body.push_str("```\n\n### 运行环境\n\n");
    body.push_str(&format!("- Nia：{}\n", env!("CARGO_PKG_VERSION")));
    body.push_str(&format!(
        "- 系统：{} {}\n",
        std::env::consts::OS,
        std::env::consts::ARCH
    ));
    body.push_str("\n---\n\n<sub>由 Nia「反馈错误日志」自动提交；报告仅含脱敏后的诊断字段，完整日志保存在用户本机。</sub>\n");
    let repo = feedback_repo();
    let github_url = format!(
        "https://github.com/{repo}/issues/new?title={}&body={}&labels=auto-reported",
        url_encode(&title),
        url_encode(&body)
    );
    PendingReport {
        format: REPORT_FORMAT,
        id: uuid::Uuid::new_v4().simple().to_string()[..12].to_string(),
        ts: activity::now_ms(),
        title,
        body,
        repo,
        github_url,
        chat_id: None,
        issue_url: None,
        attempts: 0,
        last_attempt_at: None,
        reason: None,
        local_trace: event.trace.clone(),
        signature: Some(format!("{fingerprint:016x}")),
    }
}

fn report_event(
    report: &PendingReport,
    level: &str,
    action: &str,
    summary: &str,
) -> activity::Event {
    let event = activity::event(level, "feedback", action, summary);
    match &report.local_trace {
        Some(trace) => event.trace(trace),
        None => event,
    }
}


/// Extract the first `https://github.com/<repo>/issues/<number>` link from a
/// feedback session's answer. Trailing punctuation and Markdown wrappers stop
/// the number; GitHub URLs are matched case-insensitively.
#[allow(dead_code)]
pub(crate) fn extract_issue_url(text: &str, repo: &str) -> Option<String> {
    let needle = format!("https://github.com/{repo}/issues/").to_ascii_lowercase();
    let lower = text.to_ascii_lowercase();
    let mut search = 0;
    while let Some(offset) = lower[search..].find(&needle) {
        let start = search + offset;
        let before_ok = start == 0
            || text[..start]
                .chars()
                .next_back()
                .is_none_or(|c| !c.is_ascii_alphanumeric() && c != '/' && c != '-');
        let rest = &text[start + needle.len()..];
        let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
        if before_ok && !digits.is_empty() {
            return Some(format!(
                "{}/issues/{digits}",
                &text[start..start + needle.len() - "/issues/".len()]
            ));
        }
        search = start + needle.len();
    }
    None
}

/// Stable FNV-1a signature over category, action, HTTP code and the first
/// error line; identical errors share one signature and therefore one ticket.
fn signature(event: &ActivityEvent) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    let head = event
        .error
        .as_deref()
        .or(Some(event.summary.as_str()))
        .unwrap_or("")
        .lines()
        .next()
        .unwrap_or("");
    for part in [
        event.category.as_str(),
        event.action.as_str(),
        event.code.as_deref().unwrap_or(""),
        head,
    ] {
        for &byte in part.as_bytes() {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x100000001b3);
        }
        hash ^= 0xff;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

/// Activity emitted by an agent conversation itself: tool calls, agent turn
/// failures and generated-image pipeline errors. These describe what the
/// user's agent did (already recorded in the local activity log), not an App
/// error, so the feedback scanner never turns them into reports.
pub(crate) fn is_conversation_activity(action: &str) -> bool {
    matches!(
        action,
        "tool.call"
            | "tool.result"
            | "turn.error"
            | "turn.failed"
            | "image.provider_failed"
            | "image.cancelled"
            | "image.incomplete"
    )
}

// ---------------------------------------------------------------------------
// Scrubbing
// ---------------------------------------------------------------------------

/// Do not show common credentials or home paths in local diagnostics.
pub fn scrub(input: &str) -> String {
    let mut out = scrub_paths(input);
    for prefix in [
        "Bearer ",
        "bearer ",
        "sk-",
        "sk_",
        "ghp_",
        "gho_",
        "github_pat_",
        "workos_",
        "xoxb-",
    ] {
        out = scrub_prefixed(&out, prefix);
    }
    out
}

fn scrub_paths(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    for marker in ["/Users/", "/home/", "\\Users\\"] {
        while let Some(idx) = rest.find(marker) {
            out.push_str(&rest[..idx + marker.len()]);
            rest = &rest[idx + marker.len()..];
            let end = rest
                .find(|c: char| {
                    c == '/'
                        || c == '\\'
                        || c.is_whitespace()
                        || matches!(c, '"' | '\'' | ')' | ']' | ':' | ',')
                })
                .unwrap_or(rest.len());
            if end > 0 {
                out.push_str("<redacted>");
                rest = &rest[end..];
            }
        }
    }
    out.push_str(rest);
    out
}

fn scrub_prefixed(input: &str, prefix: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(idx) = rest.find(prefix) {
        out.push_str(&rest[..idx + prefix.len()]);
        rest = &rest[idx + prefix.len()..];
        let end = rest
            .find(|c: char| {
                !(c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '+' | '/' | '='))
            })
            .unwrap_or(rest.len());
        if end >= 8 {
            out.push_str("<redacted>");
        } else {
            out.push_str(&rest[..end]);
        }
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}

fn url_encode(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            b' ' => out.push_str("%20"),
            b'\n' => out.push_str("%0A"),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::HarnessRegistry;
    use nia_proto::HarnessId;

    #[test]
    fn scrub_removes_tokens_and_home_dirs() {
        let text =
            "Authorization: Bearer abcdefghijklmnop /Users/alice/project ghp_1234567890abcdef";
        let out = scrub(text);
        assert!(!out.contains("abcdefghijklmnop"));
        assert!(!out.contains("alice"));
        assert!(!out.contains("ghp_1234567890abcdef"));
        assert!(out.contains("<redacted>"));
    }

    #[test]
    fn settings_round_trip_default_off_and_interval_configurable() {
        let dir = tempfile::tempdir().unwrap();
        let defaults = load_settings(dir.path());
        assert!(!defaults.enabled);
        assert_eq!(defaults.scan_interval_secs, DEFAULT_SCAN_INTERVAL_SECS);
        save_settings(
            dir.path(),
            &FeedbackSettings {
                enabled: true,
                scan_interval_secs: 0,
            },
        )
        .unwrap();
        let loaded = load_settings(dir.path());
        assert!(loaded.enabled);
        assert_eq!(loaded.scan_interval_secs, DEFAULT_SCAN_INTERVAL_SECS);
        // Legacy settings file only had `enabled`; missing interval falls back
        // to the low-frequency default instead of scanning every second.
        std::fs::write(settings_path(dir.path()), r#"{"enabled":true}"#).unwrap();
        let legacy = load_settings(dir.path());
        assert!(legacy.enabled);
        assert_eq!(legacy.scan_interval_secs, DEFAULT_SCAN_INTERVAL_SECS);
        // Partial updates preserve the other field and clamp the cadence.
        let updated = update_settings(dir.path(), None, Some(3_600)).unwrap();
        assert!(updated.enabled);
        assert_eq!(updated.scan_interval_secs, 3_600);
        let updated = update_settings(dir.path(), Some(false), None).unwrap();
        assert!(!updated.enabled);
        assert_eq!(updated.scan_interval_secs, 3_600);
        let clamped = update_settings(dir.path(), Some(true), Some(u64::MAX)).unwrap();
        assert_eq!(clamped.scan_interval_secs, MAX_SCAN_INTERVAL_SECS);
        let clamped = update_settings(dir.path(), None, Some(1)).unwrap();
        assert_eq!(clamped.scan_interval_secs, MIN_SCAN_INTERVAL_SECS);
    }

    fn sample_event() -> ActivityEvent {
        ActivityEvent {
            schema: 1,
            ts: 1,
            time: "2026-01-01T00:00:00.000+08:00".into(),
            seq: 7,
            pid: 1,
            level: "error".into(),
            category: "bot".into(),
            action: "queue.failed".into(),
            summary: "会话队列处理失败".into(),
            trace: Some("private trace".into()),
            chat: Some("private chat".into()),
            ticket: Some("private ticket".into()),
            code: Some("520".into()),
            error: Some(
                "HTTP 520 upstream timeout for /Users/alice/project Bearer abcdefghijklmnop".into(),
            ),
            data: Some(json!({
                "prompt": "private prompt",
                "output": "private tool output",
                "location": "crates/engine/src/doc_host.rs:42",
            })),
            ..Default::default()
        }
    }

    #[test]
    fn report_contains_event_and_fragment() {
        let event = sample_event();
        let report = build_report(&event, std::slice::from_ref(&event));
        // Readable title: summary plus the error head, with the HTTP code.
        assert!(report.title.starts_with("[自动上报] 会话队列处理失败：HTTP 520"));
        assert!(report.title.contains("upstream timeout"));
        // Body carries the scrubbed error text and the panic/location fields,
        // but never private data, identifiers or credentials.
        assert!(report.body.contains("### 错误摘要"));
        assert!(report.body.contains("### 错误信息"));
        assert!(report.body.contains("### 日志片段"));
        assert!(report.body.contains("### 运行环境"));
        assert!(report.body.contains("HTTP 520 upstream timeout"));
        assert!(report.body.contains("<redacted>"));
        assert!(report.body.contains("crates/engine/src/doc_host.rs:42"));
        assert!(report.body.contains("nia-fp-"));
        assert!(report.body.contains("\"httpStatus\":520"));
        assert!(report.body.contains(&format!("Nia：{}", env!("CARGO_PKG_VERSION"))));
        for secret in ["private", "alice", "abcdefghijklmnop"] {
            assert!(!report.body.contains(secret), "body leaked {secret}");
            assert!(!report.title.contains(secret), "title leaked {secret}");
            assert!(!report.github_url.contains(secret), "url leaked {secret}");
        }
        assert!(report.github_url.starts_with("https://github.com/"));
        assert_eq!(report.repo, DEFAULT_REPO);
        assert_eq!(
            report_event(&report, "info", "feedback.submitted", "submitted").trace,
            event.trace,
        );
    }

    #[test]
    fn panic_title_and_body_carry_location_and_backtrace() {
        let mut event = sample_event();
        event.action = "engine.panic".into();
        event.category = "error".into();
        event.code = None;
        event.summary = "called `Option::unwrap()` on a `None` value".into();
        event.error = Some(
            "called `Option::unwrap()` on a `None` value\nthread panicked".into(),
        );
        event.data = Some(json!({
            "location": "crates/engine/src/lib.rs:12",
            "backtrace": "0: nia::main /Users/alice/src\n1: core",
        }));
        let report = build_report(&event, std::slice::from_ref(&event));
        assert!(report.title.starts_with("[自动上报] 引擎崩溃：called `Option::unwrap()`"));
        assert!(report.title.contains("crates/engine/src/lib.rs:12"));
        assert!(report.body.contains("### 堆栈"));
        assert!(report.body.contains("0: nia::main /Users/<redacted>"));
        assert!(!report.body.contains("alice"));
    }

    #[test]
    fn conversation_activity_is_never_reported() {
        for action in [
            "tool.call",
            "tool.result",
            "turn.error",
            "turn.failed",
            "image.provider_failed",
        ] {
            assert!(is_conversation_activity(action), "{action} is conversation activity");
        }
        for action in [
            "engine.panic",
            "engine.error",
            "bot.error",
            "queue.failed",
            "turn.dispatch_failed",
            "dispatch.failed",
            "scheduler.failed",
            "lease.recover_failed",
            "heartbeat.failed",
            "channel.route_failed",
            "channel.reply_failed",
            "image.import_failed",
            "task.queue_failed",
        ] {
            assert!(!is_conversation_activity(action), "{action} is an App error");
        }
    }

    #[test]
    fn feedback_does_not_restore_pre_allowlist_reports() {
        let dir = tempfile::tempdir().unwrap();
        let path = pending_path(dir.path());
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            path,
            json!({
                "id": "old", "ts": 1, "title": "old", "body": "private raw log",
                "githubUrl": "https://github.com/", "reason": null,
            })
            .to_string(),
        )
        .unwrap();
        assert!(pending_reports(dir.path()).is_empty());
    }

    #[test]
    fn pending_round_trips_with_session_fields() {
        let dir = tempfile::tempdir().unwrap();
        let event = sample_event();
        let mut report = build_report(&event, std::slice::from_ref(&event));
        report.chat_id = Some("chat-1".into());
        report.attempts = 1;
        report.last_attempt_at = Some(1_000);
        report.reason = Some("waiting".into());
        push_pending(dir.path(), report.clone(), None);
        let kept = pending_reports(dir.path());
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].chat_id.as_deref(), Some("chat-1"));
        assert_eq!(kept[0].attempts, 1);
        assert_eq!(kept[0].repo, DEFAULT_REPO);
        reset_pending(dir.path());
        let reset = pending_reports(dir.path());
        assert_eq!(reset[0].attempts, 0);
        assert!(reset[0].chat_id.is_none());
        assert!(reset[0].reason.is_none());
        remove_pending(dir.path(), &report.id);
        assert!(pending_reports(dir.path()).is_empty());
    }

    #[test]
    fn skill_has_frontmatter_and_cli_only_rules() {
        assert!(SKILL_SOURCE.starts_with("---\nname: feedback\n"));
        assert!(SKILL_SOURCE.contains("gh issue create"));
        assert!(SKILL_SOURCE.contains("gh issue list"));
        assert!(SKILL_SOURCE.contains("禁止使用 `curl`"));
        assert!(SKILL_SOURCE.contains("gh api"));
        assert!(!SKILL_SOURCE.contains("api.github.com"));
    }

    #[test]
    fn skill_is_installed_in_shared_and_claude_dirs() {
        let dir = tempfile::tempdir().unwrap();
        let canonical = install_skill(dir.path()).unwrap();
        let mirror = dir.path().join(".claude/skills/feedback/SKILL.md");
        assert_eq!(
            canonical,
            dir.path().join(".agents/skills/feedback/SKILL.md")
        );
        assert_eq!(std::fs::read_to_string(&canonical).unwrap(), SKILL_SOURCE);
        assert_eq!(std::fs::read_to_string(&mirror).unwrap(), SKILL_SOURCE);
    }

    #[cfg(unix)]
    fn executable(path: &Path) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn gh_lookup_uses_override_path_and_known_locations() {
        let dir = tempfile::tempdir().unwrap();
        let override_gh = dir.path().join("custom/gh");
        executable(&override_gh);
        let extra = vec![dir.path().join("home/.local/bin")];
        assert_eq!(
            find_gh(Some(&override_gh), None, None, &extra),
            Some(override_gh.clone())
        );
        let empty = dir.path().join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        assert_eq!(find_gh(None, Some(empty.as_os_str()), None, &extra), None);
        let in_path = dir.path().join("bin/gh");
        executable(&in_path);
        assert_eq!(
            find_gh(None, Some(dir.path().join("bin").as_os_str()), None, &extra),
            Some(in_path)
        );
        let local = extra[0].join("gh");
        executable(&local);
        assert_eq!(
            find_gh(None, Some(empty.as_os_str()), None, &extra),
            Some(local)
        );
    }

    #[test]
    fn user_feedback_prompt_rewrites_slash_command_with_skill_link() {
        let dir = tempfile::tempdir().unwrap();
        assert!(user_feedback_prompt(dir.path(), "hello").is_none());
        assert!(user_feedback_prompt(dir.path(), "/feedbackx hi").is_none());
        let prompt = user_feedback_prompt(dir.path(), "/feedback 页面打开后一直白屏").unwrap();
        let skill_path = dir
            .path()
            .join("feedback-skill/.agents/skills/feedback/SKILL.md");
        assert!(skill_path.is_file());
        let link = nia_proto::invocation::Invocation::Skill {
            name: SKILL_NAME.into(),
            path: skill_path.to_string_lossy().into_owned(),
            command: None,
        }
        .link();
        assert!(prompt.contains(&link));
        assert!(prompt.contains("页面打开后一直白屏"));
        assert!(prompt.contains(DEFAULT_REPO));
        assert!(prompt.contains("gh issue create"));
        assert!(prompt.contains(&activity::log_dir(dir.path()).display().to_string()));
        assert!(prompt.contains("不要修改仓库"));
        let empty = user_feedback_prompt(dir.path(), "  /feedback  ").unwrap();
        assert!(empty.contains("用户没有补充说明"));
        // The canonical link survives harness prompt preparation as a skill.
        let codex = nia_proto::invocation::harness_prompt(&prompt, HarnessId::Codex);
        assert!(
            nia_proto::invocation::invocation_links(&codex)
                .iter()
                .any(|(_, i)| matches!(i, nia_proto::invocation::Invocation::Skill { name, .. } if name == SKILL_NAME)),
            "Codex keeps the canonical skill link"
        );
        let claude = nia_proto::invocation::harness_prompt(&prompt, HarnessId::ClaudeCode);
        assert!(claude.contains("Use the skill"));
        assert!(claude.contains("$feedback"));
        assert!(claude.contains("SKILL.md"));
        assert!(!claude.contains("nia-invoke:"));
    }

    #[test]
    fn extracts_issue_urls_around_markdown_and_punctuation() {
        assert_eq!(
            extract_issue_url(
                "已提交：https://github.com/blankPen/Nia/issues/321。",
                "blankPen/Nia"
            ),
            Some("https://github.com/blankPen/Nia/issues/321".into())
        );
        assert_eq!(
            extract_issue_url(
                "[链接](https://github.com/blankPen/Nia/issues/42)",
                "blankPen/Nia"
            ),
            Some("https://github.com/blankPen/Nia/issues/42".into())
        );
        assert_eq!(
            extract_issue_url("https://github.com/blankPen/Nia/issues/9\n", "blankPen/Nia"),
            Some("https://github.com/blankPen/Nia/issues/9".into())
        );
        assert_eq!(
            extract_issue_url("https://github.com/other/Nia/issues/9", "blankPen/Nia"),
            None
        );
        assert_eq!(extract_issue_url("没有链接", "blankPen/Nia"), None);
        assert_eq!(
            extract_issue_url("xhttps://github.com/blankPen/Nia/issues/9", "blankPen/Nia"),
            None
        );
    }

    fn error_event(ts: i64, message: &str) -> ActivityEvent {
        ActivityEvent {
            schema: 1,
            ts,
            time: "2026-01-01T00:00:00.000+08:00".into(),
            seq: ts.max(0) as u64,
            pid: 1,
            level: "error".into(),
            category: "rpc".into(),
            action: "rpc.failed".into(),
            summary: "RPC 调用失败".into(),
            error: Some(message.into()),
            ..Default::default()
        }
    }

    fn write_log(data_dir: &Path, name: &str, events: &[ActivityEvent]) -> PathBuf {
        let dir = activity::log_dir(data_dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        let mut body = String::new();
        for event in events {
            body.push_str(&serde_json::to_string(event).unwrap());
            body.push('\n');
        }
        std::fs::write(&path, body).unwrap();
        path
    }

    fn append_log(path: &Path, event: &ActivityEvent) {
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new().append(true).open(path).unwrap();
        writeln!(file, "{}", serde_json::to_string(event).unwrap()).unwrap();
    }

    async fn setup_core(
        runtime: &Path,
        with_bot: bool,
    ) -> (crate::EngineCore, bot::BotDeps) {
        let core = crate::EngineCore::assemble(
            runtime,
            Arc::new(HarnessRegistry::new()),
            HarnessId::Mock,
            None,
        )
        .unwrap();
        let repo_dir = runtime.join("repo");
        std::fs::create_dir_all(&repo_dir).unwrap();
        if with_bot {
            core.workspace
                .create_space(
                    "nia-space",
                    &core.device_id,
                    repo_dir.to_str().unwrap(),
                    Some("nia".into()),
                    true,
                )
                .unwrap();
            let now = chrono::Utc::now();
            core.bot
                .store()
                .upsert_bot(&Bot {
                    id: "bot_log".into(),
                    name: "Nia".into(),
                    folder: "nia".into(),
                    harness: HarnessId::Mock,
                    model: None,
                    home_chat_id: None,
                    policy: Default::default(),
                    projects: vec![ProjectBinding {
                        space_id: "nia-space".into(),
                        alias: "nia".into(),
                        base_branch: "main".into(),
                        checkout: Default::default(),
                        instructions: String::new(),
                    }],
                    // Paused so creating a ticket never dispatches a worker.
                    paused: true,
                    avatar: None,
                    device_id: None,
                    created_at: now,
                    updated_at: now,
                })
                .unwrap();
        }
        let deps = core.bot_deps();
        (core, deps)
    }

    async fn scan_tickets(core: &crate::EngineCore) -> Vec<Ticket> {
        core.bot.store().tickets("bot_log", None).unwrap()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn scan_creates_log_analysis_ticket_and_dedupes_repeats() {
        let dir = tempfile::tempdir().unwrap();
        let runtime = dir.path().join("engine");
        let (core, deps) = setup_core(&runtime, true).await;
        let data_dir = core.repos.data_dir().to_path_buf();
        let repeated = error_event(1_000, "HTTP 500 upstream failure");
        let other = {
            let mut event = error_event(1_001, "database locked");
            event.action = "store.save_failed".into();
            event
        };
        let mut chat_error = error_event(1_002, "tool call failed");
        chat_error.action = "tool.call".into();
        chat_error.chat = Some("chat-1".into());
        let path = write_log(
            &data_dir,
            "activity-2026-01-01.jsonl",
            &[repeated.clone(), repeated.clone(), chat_error, other.clone()],
        );
        let outcome = scan_once(&data_dir, &deps);
        assert_eq!(outcome.new_reports, 2, "duplicate and conversation errors skip");
        assert_eq!(outcome.tickets_created, 2);
        let tickets = scan_tickets(&core).await;
        assert_eq!(tickets.len(), 2);
        for ticket in &tickets {
            assert!(ticket.title.starts_with("日志分析："), "{}", ticket.title);
            assert!(ticket.branch_slug.starts_with("log-feedback-"));
            assert!(ticket.done_means.contains("Issue 链接"));
            assert!(ticket.brief.contains("日志分析"));
            assert!(ticket.request.contains("gh issue create"));
            assert!(ticket.request.contains("gh issue list"));
            assert!(ticket.request.contains("禁止 curl"));
            assert!(ticket.request.contains("不要修改仓库"));
            assert!(ticket.request.contains("nia-fp-"));
            assert!(!ticket.request.contains("github_url"));
        }
        assert!(pending_reports(&data_dir).is_empty());
        let state = load_state(&data_dir);
        assert_eq!(
            state.cursors.get("activity-2026-01-01.jsonl").copied(),
            Some(std::fs::metadata(&path).unwrap().len())
        );
        assert!(state.last_scan_at.is_some());
        assert!(state.next_scan_at.is_some());
        assert!(state.seen.values().all(|seen| seen.ticket_id.is_some()));

        // A second scan with no new lines does nothing.
        let outcome = scan_once(&data_dir, &deps);
        assert_eq!(outcome, ScanOutcome::default());
        // Appending the same error again is deduped by the persistent signature.
        append_log(&path, &repeated);
        let outcome = scan_once(&data_dir, &deps);
        assert_eq!(outcome.new_reports, 0);
        assert_eq!(outcome.tickets_created, 0);
        assert_eq!(scan_tickets(&core).await.len(), 2);
        // A genuinely new error after the cursor creates exactly one more ticket.
        let fresh = {
            let mut event = error_event(1_003, "panic in renderer");
            event.action = "engine.panic".into();
            event
        };
        append_log(&path, &fresh);
        let outcome = scan_once(&data_dir, &deps);
        assert_eq!(outcome.new_reports, 1);
        assert_eq!(outcome.tickets_created, 1);
        assert_eq!(scan_tickets(&core).await.len(), 3);
        core.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn scan_state_survives_restart_and_resets_shrunk_cursor() {
        let dir = tempfile::tempdir().unwrap();
        let runtime = dir.path().join("engine");
        let (core, deps) = setup_core(&runtime, true).await;
        let data_dir = core.repos.data_dir().to_path_buf();
        let long = error_event(2_000, &format!("boom {}", "x".repeat(600)));
        let path = write_log(&data_dir, "activity-2026-01-02.jsonl", &[long.clone()]);
        let outcome = scan_once(&data_dir, &deps);
        assert_eq!(outcome.tickets_created, 1);
        core.shutdown().await;
        drop(core);
        drop(deps);

        let (restarted, deps) = setup_core(&runtime, true).await;
        assert_eq!(scan_tickets(&restarted).await.len(), 1);
        // Same log, new process: cursor + seen signatures are persisted.
        let outcome = scan_once(&data_dir, &deps);
        assert_eq!(outcome, ScanOutcome::default());
        append_log(&path, &long);
        assert_eq!(scan_once(&data_dir, &deps), ScanOutcome::default());
        assert_eq!(scan_tickets(&restarted).await.len(), 1);

        // Rotating/replacing the file with a shorter one resets the byte cursor
        // instead of skipping the new content; seen signatures still dedupe.
        let replacement = {
            let mut event = error_event(2_001, "short new failure");
            event.action = "receiver.closed".into();
            event
        };
        std::fs::write(
            &path,
            format!("{}\n", serde_json::to_string(&replacement).unwrap()),
        )
        .unwrap();
        let outcome = scan_once(&data_dir, &deps);
        assert_eq!(outcome.tickets_created, 1);
        assert_eq!(scan_tickets(&restarted).await.len(), 2);
        restarted.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn scan_keeps_report_pending_until_bot_project_exists() {
        let dir = tempfile::tempdir().unwrap();
        let runtime = dir.path().join("engine");
        let (core, deps) = setup_core(&runtime, false).await;
        let data_dir = core.repos.data_dir().to_path_buf();
        write_log(
            &data_dir,
            "activity-2026-01-03.jsonl",
            &[error_event(3_000, "no bot yet")],
        );
        let outcome = scan_once(&data_dir, &deps);
        assert_eq!(outcome.new_reports, 1);
        assert_eq!(outcome.tickets_created, 0);
        let pending = pending_reports(&data_dir);
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].attempts, 1);
        assert!(pending[0].reason.as_deref().is_some_and(|r| r.contains("Bot")));
        // Still no bot: report stays pending, is not duplicated.
        let outcome = scan_once(&data_dir, &deps);
        assert_eq!(outcome, ScanOutcome { new_reports: 0, tickets_created: 0 });
        assert_eq!(pending_reports(&data_dir).len(), 1);

        // Once a Bot + project exists the next scan creates its ticket and
        // clears the pending report.
        core.workspace
            .create_space(
                "nia-space",
                &core.device_id,
                runtime.join("repo").to_str().unwrap(),
                Some("nia".into()),
                true,
            )
            .unwrap();
        let now = chrono::Utc::now();
        core.bot
            .store()
            .upsert_bot(&Bot {
                id: "bot_log".into(),
                name: "Nia".into(),
                folder: "nia".into(),
                harness: HarnessId::Mock,
                model: None,
                home_chat_id: None,
                policy: Default::default(),
                projects: vec![ProjectBinding {
                    space_id: "nia-space".into(),
                    alias: "nia".into(),
                    base_branch: "main".into(),
                    checkout: Default::default(),
                    instructions: String::new(),
                }],
                paused: true,
                avatar: None,
                device_id: None,
                created_at: now,
                updated_at: now,
            })
            .unwrap();
        let outcome = scan_once(&data_dir, &deps);
        assert_eq!(outcome.tickets_created, 1);
        assert!(pending_reports(&data_dir).is_empty());
        assert_eq!(scan_tickets(&core).await.len(), 1);
        core.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn runtime_scans_periodically_when_enabled() {
        let dir = tempfile::tempdir().unwrap();
        let runtime = dir.path().join("engine");
        let (core, _deps) = setup_core(&runtime, true).await;
        let data_dir = core.repos.data_dir().to_path_buf();
        save_settings(
            &data_dir,
            &FeedbackSettings {
                enabled: true,
                scan_interval_secs: 1,
            },
        )
        .unwrap();
        core.start_feedback_runtime(core.bot_deps());
        // Let the initial scan settle on the empty log.
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert!(scan_tickets(&core).await.is_empty());
        write_log(
            &data_dir,
            "activity-2026-01-04.jsonl",
            &[error_event(4_000, "periodic scan error")],
        );
        let deadline = std::time::Instant::now() + Duration::from_secs(6);
        loop {
            let tickets = scan_tickets(&core).await;
            if !tickets.is_empty() {
                assert_eq!(tickets.len(), 1);
                assert!(tickets[0].title.starts_with("日志分析："));
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "periodic scanner did not create a ticket within the interval"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let state = load_state(&data_dir);
        assert!(state.last_scan_at.is_some());
        assert!(state.next_scan_at.is_some());
        core.shutdown().await;
    }
}
