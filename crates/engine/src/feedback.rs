//! Error feedback: a background log scanner plus the user's `/feedback`.
//!
//! When the "反馈错误日志" switch is on, the engine's feedback controller scans
//! the activity log on a timer (default every 30 minutes, `NIA_FEEDBACK_SCAN_INTERVAL_SECS`
//! overrides). New App-level errors (an engine panic, a failed RPC, an upstream
//! HTTP 520; never errors raised inside a user's conversation) are not reported
//! the moment they happen: each scan turns a new error fingerprint into a
//! scrubbed analysis ticket in `{data}/logs/feedback-pending.jsonl` and the
//! scan cursor/seen fingerprints live in `{data}/logs/feedback-scan.json`.
//!
//! A user can also send `/feedback <描述>` in chat: `submit_manual` matches the
//! message against the last 24 hours of the activity log, combines the user's
//! scrubbed words with the matching log fragment, and queues the same kind of
//! ticket even when the automatic switch is off.
//!
//! For each queued ticket the controller runs the selected harness directly in
//! a scratch folder with the built-in `feedback` skill installed. No chat row
//! is created, so the run never shows up in the user's session list. The skill
//! analyses the scrubbed report, then uses the user's local `gh` CLI (`gh
//! issue list` / `gh issue view` / `gh issue create`) to dedupe and open a
//! GitHub Issue; Nia makes no HTTP request to GitHub and never reads or writes
//! a GitHub token. A report stays pending until the background run returns an
//! Issue URL; a missing `gh`, a run failure or timeout, or engine shutdown
//! leave it pending for a later retry.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;

use nia_harness::{RunControls, SteerMessage};
use nia_proto::{
    AccessMode, AgentEvent, DoneStatus, HarnessId, RunRequest, SandboxLevel, UserInputAnswer,
    UserInputQuestion,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::activity::{self, ActivityEvent};
use crate::registry::HarnessRegistry;

const DEFAULT_REPO: &str = "blankPen/Nia";
const SKILL_NAME: &str = "feedback";
const SKILL_SOURCE: &str = include_str!("feedback_skill/SKILL.md");
/// How far back the first log scan looks when there is no scan state yet.
const INITIAL_LOOKBACK: Duration = Duration::from_secs(24 * 60 * 60);
/// Default interval between background log scans.
const DEFAULT_SCAN_INTERVAL_SECS: u64 = 30 * 60;
/// The persisted scan interval can be tuned, within sane bounds.
const MIN_SCAN_INTERVAL_SECS: u64 = 1;
const MAX_SCAN_INTERVAL_SECS: u64 = 7 * 24 * 60 * 60;
/// Re-read a small tail of the log so events written right at the cursor are
/// not missed; the fingerprint `seen` map removes the repeat.
const SCAN_OVERLAP_MS: i64 = 2_000;
/// Fingerprints stay remembered this long so a recurring error is not filed
/// again by every scan.
const SEEN_RETENTION_MS: i64 = 7 * 24 * 60 * 60 * 1000;
/// One scan opens at most this many analysis tickets; the rest wait for the
/// next scan.
const MAX_SCAN_REPORTS: usize = 10;
/// `/feedback` looks for matching log lines in the last 24 hours.
const MANUAL_LOOKBACK_MS: i64 = 24 * 60 * 60 * 1000;
const MANUAL_FRAGMENT_MAX: usize = 40;
const MAX_PENDING: usize = 50;
const FRAGMENT_MAX: usize = 60;
const SESSION_TIMEOUT: Duration = Duration::from_secs(10 * 60);
const REPORT_FORMAT: u8 = 3;
/// Created by the background log scanner.
pub const SOURCE_AUTO: &str = "auto";
/// Created by a user's `/feedback` message.
pub const SOURCE_MANUAL: &str = "manual";
static PENDING_WRITE: Mutex<()> = Mutex::new(());

/// The persisted switch and scan cadence.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct FeedbackSettings {
    pub enabled: bool,
    /// How often the background scanner reads the activity log, in seconds.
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

fn normalize_scan_interval_secs(secs: u64) -> u64 {
    if secs == 0 {
        DEFAULT_SCAN_INTERVAL_SECS
    } else {
        secs.clamp(MIN_SCAN_INTERVAL_SECS, MAX_SCAN_INTERVAL_SECS)
    }
}

/// One scrubbed error report kept until the background agent submits it.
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
    /// `auto` (background log scan) or `manual` (a user's `/feedback`).
    #[serde(default)]
    pub source: String,
    /// Stable error fingerprint (`nia-fp-…` hex) for automatically scanned
    /// errors; the scanner skips fingerprints it has already filed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<String>,
    /// Scrubbed text the user typed after `/feedback` (manual reports only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    local_trace: Option<String>,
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
    /// How often the background scanner reads the activity log.
    pub scan_interval_secs: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_scan_at: Option<i64>,
    pub last_scan_found: usize,
}

/// Progress of the background log scanner, persisted across restarts.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct ScanState {
    last_scan_at: Option<i64>,
    /// Epoch ms the next scan resumes from (inclusive, minus overlap).
    last_ts: Option<i64>,
    last_found: usize,
    /// Fingerprint hex → epoch ms it was last seen and filed.
    seen: HashMap<String, i64>,
}

fn scan_state_path(data_dir: &Path) -> PathBuf {
    data_dir.join("logs").join("feedback-scan.json")
}

fn load_scan_state(data_dir: &Path) -> ScanState {
    std::fs::read(scan_state_path(data_dir))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

fn save_scan_state(data_dir: &Path, state: &ScanState) {
    let path = scan_state_path(data_dir);
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(body) = serde_json::to_vec_pretty(state) {
        let _ = crate::private_file::write_private_atomic(&path, &body);
    }
}

/// The effective scan interval: `FEEDBACK_SCAN_INTERVAL_SECS` overrides the
/// persisted setting when set.
fn scan_interval(data_dir: &Path) -> Duration {
    nia_env::var("FEEDBACK_SCAN_INTERVAL_SECS")
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|secs| *secs > 0)
        .map(Duration::from_secs)
        .unwrap_or_else(|| {
            let secs = normalize_scan_interval_secs(load_settings(data_dir).scan_interval_secs);
            Duration::from_secs(secs)
        })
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

/// Load the switch (default off).
pub fn load_settings(data_dir: &Path) -> FeedbackSettings {
    let mut settings: FeedbackSettings = std::fs::read(settings_path(data_dir))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    settings.scan_interval_secs = normalize_scan_interval_secs(settings.scan_interval_secs);
    settings
}

/// Persist the switch.
pub fn save_settings(data_dir: &Path, settings: &FeedbackSettings) -> std::io::Result<()> {
    let path = settings_path(data_dir);
    let body = serde_json::to_vec_pretty(settings).map_err(std::io::Error::other)?;
    crate::private_file::write_private_atomic(&path, &body).map_err(std::io::Error::other)
}

/// Update the persisted settings, keeping whichever field is `None` and
/// clamping the scan interval to a sane range.
pub fn update_settings(
    data_dir: &Path,
    enabled: Option<bool>,
    scan_interval_secs: Option<u64>,
) -> std::io::Result<FeedbackSettings> {
    let mut settings = load_settings(data_dir);
    if let Some(enabled) = enabled {
        settings.enabled = enabled;
    }
    if let Some(secs) = scan_interval_secs {
        settings.scan_interval_secs = normalize_scan_interval_secs(secs);
    }
    save_settings(data_dir, &settings)?;
    Ok(settings)
}

/// The configured feedback repo, or `None` when an explicit override is
/// malformed (a guest/unconfigured install should get a clear message).
fn configured_repo() -> Option<String> {
    let repo = nia_env::var("FEEDBACK_REPO").unwrap_or_else(|| DEFAULT_REPO.to_string());
    valid_repo(&repo).then_some(repo)
}

fn feedback_repo() -> String {
    configured_repo().unwrap_or_else(|| DEFAULT_REPO.to_string())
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
    reports.retain(|r| !(r.title == report.title && r.body == report.body));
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

fn next_pending(data_dir: &Path) -> Option<PendingReport> {
    let enabled = load_settings(data_dir).enabled;
    pending_reports(data_dir)
        .into_iter()
        .find(|report| report.attempts == 0 && (enabled || report.source == SOURCE_MANUAL))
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
    let scan = load_scan_state(data_dir);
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
        scan_interval_secs: scan_interval(data_dir).as_secs(),
        last_scan_at: scan.last_scan_at,
        last_scan_found: scan.last_found,
    }
}

/// Resume already-consented pending reports and scan the log now when the
/// switch turns on.
pub fn on_enabled(data_dir: &Path) {
    reset_pending(data_dir);
    notify_runtime(data_dir);
}

/// Re-attempt every kept report (viewer's "立即重试" button). Manual reports
/// may still be sent while the automatic switch is off.
pub fn retry_pending(data_dir: &Path) {
    let enabled = load_settings(data_dir).enabled;
    if !enabled && !pending_reports(data_dir).iter().any(|r| r.source == SOURCE_MANUAL) {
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

type GhLocator = Arc<dyn Fn() -> Option<PathBuf> + Send + Sync>;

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
    std::fs::read(chats_path(data_dir))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Vec<String>>(&bytes).ok())
        .unwrap_or_default()
}

/// Whether `chat` was one of the engine's old feedback sessions. New reports
/// run the harness without a chat; this only keeps legacy feedback chats out
/// of the feedback pipeline.
pub fn is_feedback_chat(chat: Option<&str>) -> bool {
    let Some(chat) = chat.filter(|id| !id.trim().is_empty()) else {
        return false;
    };
    let Some(data_dir) = activity::data_dir() else {
        return false;
    };
    read_feedback_chats(data_dir).iter().any(|id| id == chat)
}

pub(crate) fn notify_runtime(data_dir: &Path) {
    let runtime = runtimes()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(data_dir)
        .and_then(Weak::upgrade);
    if let Some(runtime) = runtime {
        runtime.notify.notify_one();
    }
}

/// The engine-owned error-feedback controller. It turns pending reports into
/// background harness runs that execute the `feedback` skill, serially, one
/// report at a time. Runs are not chats and never appear in the session list.
pub(crate) struct FeedbackRuntime {
    data_dir: PathBuf,
    default_harness: HarnessId,
    registry: Arc<HarnessRegistry>,
    notify: tokio::sync::Notify,
    cancel: CancellationToken,
    task: Mutex<Option<tokio::task::JoinHandle<()>>>,
    gh_locator: GhLocator,
}

impl FeedbackRuntime {
    pub(crate) fn start(
        data_dir: PathBuf,
        default_harness: HarnessId,
        registry: Arc<HarnessRegistry>,
        gh_locator: GhLocator,
    ) -> Arc<Self> {
        if load_settings(&data_dir).enabled && !pending_reports(&data_dir).is_empty() {
            reset_pending(&data_dir);
        }
        let cancel = CancellationToken::new();
        let runtime = Arc::new(Self {
            data_dir,
            default_harness,
            registry,
            notify: tokio::sync::Notify::new(),
            cancel: cancel.clone(),
            task: Mutex::new(None),
            gh_locator,
        });
        runtimes()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(runtime.data_dir.clone(), Arc::downgrade(&runtime));
        let weak = Arc::downgrade(&runtime);
        let task = tokio::spawn(controller(weak, cancel));
        *lock(&runtime.task) = Some(task);
        runtime
    }

    /// Stop the controller and wait for it to release its handles. Pending
    /// reports stay on disk with `attempts = 0` so the next engine resumes
    /// them once the switch is still on.
    pub(crate) async fn shutdown(&self) {
        self.cancel.cancel();
        let task = lock(&self.task).take();
        if let Some(task) = task {
            let _ = task.await;
        }
    }

    /// Non-async teardown for `Drop` paths.
    pub(crate) fn cancel(&self) {
        self.cancel.cancel();
    }

    fn select_harness(&self) -> Option<HarnessId> {
        let enabled = self.registry.enabled_set();
        if enabled.contains(&self.default_harness) {
            return Some(self.default_harness);
        }
        enabled.into_iter().next()
    }

    async fn process(&self, mut report: PendingReport) {
        // Automatic reports only run while the switch is on; a manual
        // `/feedback` report is the user asking for it right now.
        if report.source != SOURCE_MANUAL && !load_settings(&self.data_dir).enabled {
            return;
        }
        if report.repo.is_empty() || !valid_repo(&report.repo) {
            report.repo = feedback_repo();
        }
        let now = activity::now_ms();
        let report_id = report.id.clone();
        mutate_pending(&self.data_dir, &report_id, |entry| {
            entry.attempts = 1;
            entry.last_attempt_at = Some(now);
            entry.reason = None;
        });
        report.attempts = 1;
        report.last_attempt_at = Some(now);
        report.reason = None;

        let gh = (self.gh_locator)();
        let Some(gh_path) = gh else {
            self.wait(
                &report,
                "本机未找到 gh CLI：请安装 gh 并运行 gh auth login 后重试提交反馈",
            );
            return;
        };
        let Some(harness_id) = self.select_harness() else {
            self.wait(
                &report,
                "当前没有可用的智能体：错误报告已保留，启用一个智能体后可重试提交反馈",
            );
            return;
        };
        let harness = match self.registry.resolve(harness_id) {
            Ok(harness) => harness,
            Err(error) => {
                self.wait(&report, &format!("无法启动反馈智能体：{error}"));
                return;
            }
        };

        let scratch_name = format!("feedback-{}", report.id);
        let scratch_dir = self.data_dir.join("scratch").join(&scratch_name);
        let skill_path = match install_skill(&scratch_dir) {
            Ok(path) => path,
            Err(error) => {
                self.wait(&report, &format!("无法准备反馈技能目录：{error}"));
                return;
            }
        };

        let prompt = feedback_prompt(&report, &gh_path, &skill_path);
        let mut request = RunRequest {
            prompt,
            harness: Some(harness_id),
            model: None,
            reasoning: None,
            model_options: Default::default(),
            cwd: scratch_dir.to_string_lossy().into_owned(),
            sandbox: SandboxLevel::DangerFullAccess,
            auto_approve: true,
            access: AccessMode::FullAccess,
            plan: false,
            code_mode: false,
            nia_mcp_only: false,
            resume: None,
            attachments: Vec::new(),
            worktree: None,
            mcp: None,
            extra_mcp: Vec::new(),
            env: Default::default(),
            system_instructions: None,
            disable_native_subagents: false,
        };
        // Same wire preparation as a chat run: harnesses that read the
        // canonical skill link as Markdown get it rendered.
        if !harness.is_native_frontdesk()
            && !matches!(harness_id, HarnessId::Cursor | HarnessId::Opencode)
        {
            request.prompt = nia_proto::invocation::harness_prompt(&request.prompt, harness_id);
        }
        if let Err(error) = self
            .registry
            .prepare_run(harness_id, None, &mut request)
            .await
        {
            self.wait(&report, &format!("无法准备反馈运行：{error}"));
            return;
        }

        let execution_lease = tokio::select! {
            biased;
            _ = self.cancel.cancelled() => {
                self.finish(&report, SessionOutcome::Cancelled);
                return;
            }
            lease = self.registry.execution_lease(harness_id) => Arc::new(lease),
        };
        report_event(
            &report,
            "info",
            "feedback.report_started",
            "已启动后台智能体提交错误报告",
        )
        .ok(true)
        .data(json!({
            "reportId": report.id,
            "title": report.title,
            "repo": report.repo,
            "harness": format!("{harness_id:?}"),
        }))
        .emit();
        let outcome = drive_harness(harness, request, Some(execution_lease), &self.cancel).await;
        self.finish(&report, outcome);
    }

    fn wait(&self, report: &PendingReport, reason: &str) {
        mutate_pending(&self.data_dir, &report.id, |entry| {
            entry.attempts = 1;
            entry.reason = Some(scrub(reason));
        });
        report_event(
            report,
            "warn",
            "feedback.pending",
            "错误报告已保存在待上报列表，等待提交",
        )
        .ok(false)
        .error(reason)
        .data(json!({
            "reportId": report.id,
            "title": report.title,
            "reason": scrub(reason),
        }))
        .emit();
    }

    fn finish(&self, report: &PendingReport, outcome: SessionOutcome) {
        match outcome {
            SessionOutcome::Completed { text, result } => {
                let candidate = result.as_deref().unwrap_or("");
                let issue_url = extract_issue_url(candidate, &report.repo)
                    .or_else(|| extract_issue_url(&text, &report.repo));
                match issue_url {
                    Some(url) => {
                        remove_pending(&self.data_dir, &report.id);
                        report_event(
                            report,
                            "info",
                            "feedback.submitted",
                            "反馈智能体已提交 GitHub Issue",
                        )
                        .ok(true)
                        .data(json!({
                            "reportId": report.id,
                            "title": report.title,
                            "repo": report.repo,
                            "issueUrl": url,
                        }))
                        .emit();
                    }
                    None => self.keep_pending(
                        report,
                        "feedback.pending",
                        "反馈智能体完成但没有返回 GitHub Issue 链接，报告仍待上报",
                    ),
                }
            }
            SessionOutcome::Errored(message) => {
                let reason = format!(
                    "反馈智能体失败：{}",
                    activity::truncate_chars(message.trim(), 300)
                );
                self.keep_pending(report, "feedback.pending", &reason);
            }
            SessionOutcome::Interrupted => {
                self.keep_pending(
                    report,
                    "feedback.pending",
                    "反馈智能体被中断，报告仍待上报",
                );
            }
            SessionOutcome::TimedOut => {
                let reason = "反馈智能体超时（10 分钟），报告仍待上报";
                mutate_pending(&self.data_dir, &report.id, |entry| {
                    entry.attempts = 1;
                    entry.reason = Some(reason.to_string());
                });
                report_event(
                    report,
                    "warn",
                    "feedback.pending",
                    "反馈智能体超时，错误报告仍待上报",
                )
                .ok(false)
                .error(reason)
                .data(json!({
                    "reportId": report.id,
                    "title": report.title,
                    "reason": reason,
                }))
                .emit();
            }
            SessionOutcome::Cancelled => {
                let reason = "引擎关闭，反馈智能体未完成，报告将在重启后重试";
                mutate_pending(&self.data_dir, &report.id, |entry| {
                    entry.attempts = 0;
                    entry.reason = Some(reason.to_string());
                });
                report_event(
                    report,
                    "info",
                    "feedback.pending",
                    "引擎关闭，反馈智能体未完成，报告将在重启后重试",
                )
                .ok(false)
                .data(json!({
                    "reportId": report.id,
                    "title": report.title,
                    "reason": reason,
                }))
                .emit();
            }
        }
    }

    fn keep_pending(&self, report: &PendingReport, action: &str, reason: &str) {
        mutate_pending(&self.data_dir, &report.id, |entry| {
            entry.attempts = 1;
            entry.reason = Some(scrub(reason));
        });
        report_event(report, "warn", action, "错误报告仍保存在待上报列表")
            .ok(false)
            .error(reason)
            .data(json!({
                "reportId": report.id,
                "title": report.title,
                "reason": scrub(reason),
            }))
            .emit();
    }
}

enum SessionOutcome {
    Completed {
        text: String,
        result: Option<String>,
    },
    Errored(String),
    Interrupted,
    TimedOut,
    Cancelled,
}

async fn controller(weak: Weak<FeedbackRuntime>, cancel: CancellationToken) {
    let mut next_scan = tokio::time::Instant::now();
    let mut was_enabled = false;
    loop {
        let Some(runtime) = weak.upgrade() else {
            break;
        };
        if cancel.is_cancelled() {
            break;
        }
        while let Some(report) = next_pending(&runtime.data_dir) {
            if cancel.is_cancelled()
                || (report.source != SOURCE_MANUAL && !load_settings(&runtime.data_dir).enabled)
            {
                break;
            }
            runtime.process(report).await;
            if cancel.is_cancelled() {
                break;
            }
        }
        if cancel.is_cancelled() {
            break;
        }
        let enabled = load_settings(&runtime.data_dir).enabled;
        if enabled && !was_enabled {
            // Turning the switch on scans right away instead of waiting out
            // the interval that started before it was off.
            next_scan = tokio::time::Instant::now();
        }
        was_enabled = enabled;
        if enabled && tokio::time::Instant::now() >= next_scan {
            let dir = runtime.data_dir.clone();
            let now = activity::now_ms();
            let outcome = tokio::task::spawn_blocking(move || scan_logs(&dir, now)).await;
            next_scan = tokio::time::Instant::now() + scan_interval(&runtime.data_dir);
            if let Ok(outcome) = outcome
                && outcome.found > 0
                && !cancel.is_cancelled()
            {
                continue;
            }
        }
        if cancel.is_cancelled() {
            break;
        }
        tokio::select! {
            _ = cancel.cancelled() => break,
            _ = runtime.notify.notified() => {
                if load_settings(&runtime.data_dir).enabled {
                    // Pick up a changed scan interval without waiting out the
                    // old cadence.
                    next_scan = next_scan.min(
                        tokio::time::Instant::now() + scan_interval(&runtime.data_dir),
                    );
                }
            }
            _ = tokio::time::sleep_until(next_scan), if enabled => {}
        }
    }
}

/// Drive the feedback run straight through the harness, with no chat row,
/// journal or session list entry. Questions are declined immediately so the
/// run can never block on input; timeout and engine shutdown interrupt it.
async fn drive_harness(
    harness: Arc<dyn nia_harness::Harness>,
    request: RunRequest,
    execution_lease: Option<Arc<tokio::sync::OwnedRwLockReadGuard<()>>>,
    cancel: &CancellationToken,
) -> SessionOutcome {
    use futures::StreamExt;
    let (_steer_tx, steer_rx) = tokio::sync::mpsc::channel::<SteerMessage>(1);
    let interrupt = CancellationToken::new();
    let controls = RunControls {
        realtime: None,
        execution_lease,
        request_input: Box::new(|_questions: Vec<UserInputQuestion>| {
            let (tx, rx) = tokio::sync::oneshot::channel::<Vec<UserInputAnswer>>();
            let _ = tx.send(Vec::new());
            rx
        }),
        steering: steer_rx,
        interrupt: interrupt.clone(),
        turn: Default::default(),
    };
    let mut stream = match harness.run(request, controls).await {
        Ok(stream) => stream,
        Err(error) => return SessionOutcome::Errored(format!("无法启动反馈智能体：{error}")),
    };
    let deadline = tokio::time::Instant::now() + SESSION_TIMEOUT;
    let mut text = String::new();
    let mut stream_error: Option<String> = None;
    let outcome = loop {
        tokio::select! {
            _ = cancel.cancelled() => break SessionOutcome::Cancelled,
            _ = tokio::time::sleep_until(deadline) => break SessionOutcome::TimedOut,
            next = stream.next() => {
                let event = match next {
                    Some(Ok(event)) => event,
                    Some(Err(error)) => {
                        break SessionOutcome::Errored(format!("反馈智能体出错：{error}"));
                    }
                    None => {
                        break SessionOutcome::Errored(stream_error.take().unwrap_or_else(|| {
                            "反馈智能体结束但未返回结果".into()
                        }));
                    }
                };
                match event {
                    AgentEvent::TextDelta { text: delta } => {
                        text.push_str(&delta);
                        if text.len() > 64 * 1024 {
                            let cut = text.len() - 64 * 1024;
                            if text.is_char_boundary(cut) {
                                text.drain(..cut);
                            }
                        }
                    }
                    AgentEvent::Error { message } => {
                        stream_error = Some(message);
                    }
                    AgentEvent::Done {
                        status,
                        result,
                        error,
                        ..
                    } => {
                        break match status {
                            DoneStatus::Completed => SessionOutcome::Completed {
                                text: text.clone(),
                                result,
                            },
                            DoneStatus::Errored => SessionOutcome::Errored(
                                error
                                    .filter(|text| !text.trim().is_empty())
                                    .or(stream_error.take())
                                    .unwrap_or_else(|| "反馈智能体报错结束".into()),
                            ),
                            DoneStatus::Interrupted => SessionOutcome::Interrupted,
                        };
                    }
                    _ => {}
                }
            }
        }
    };
    if !matches!(outcome, SessionOutcome::Completed { .. }) {
        interrupt.cancel();
    }
    drop(stream);
    outcome
}

/// The prompt for a feedback run: canonical skill link, the scrubbed
/// report, the source of the ticket and the user's local `gh` path.
fn feedback_prompt(report: &PendingReport, gh_path: &Path, skill_path: &Path) -> String {
    let skill = nia_proto::invocation::Invocation::Skill {
        name: SKILL_NAME.to_string(),
        path: skill_path.to_string_lossy().into_owned(),
        command: None,
    }
    .link();
    let manual = report.source == SOURCE_MANUAL;
    let source = if manual {
        "用户在对话里主动发送了 /feedback（用户反馈），报告中的「用户描述」是用户原话，"
    } else {
        "后台定时扫描活动日志发现了这条错误（自动上报）"
    };
    let payload = json!({
        "source": if manual { SOURCE_MANUAL } else { SOURCE_AUTO },
        "repo": report.repo,
        "title": report.title,
        "body": report.body,
        "reportId": report.id,
    });
    let payload = serde_json::to_string_pretty(&payload).unwrap_or_else(|_| "{}".into());
    format!(
        "{skill}\n\n{source}。请先作为分析工单，仅根据下面这份已脱敏的报告（错误摘要、错误信息、日志片段{user_hint}）分析可能的原因、触发条件和排查方向；不要读取本机其它文件，也不要访问网络。然后使用 `feedback` skill 提交 GitHub Issue：\n\n- 目标仓库：`{repo}`\n- 本机 gh CLI：优先直接调用 `{gh}`（若 `gh` 不在 PATH 中）\n- 只允许调用本机 `gh` CLI 的 issue 命令（list / view / create / label list）；禁止使用 curl、wget、`gh api`、脚本或直接调用 GitHub REST/GraphQL API 或任何上报地址。\n- 不读取、不输出、不写入任何 GitHub token。\n- Issue 标题使用 JSON 中的 `title`；正文使用 JSON 中的 `body`，并在正文最前面加入 `### 原因分析` 一节（可能的原因、触发条件、建议的排查方向）。除这份报告以外，不得追加原始日志、提示词、工具输出、图片、本机路径、密钥、会话 ID 或其他标识。\n- 直接执行，不要向用户确认。\n- 成功后只回复 GitHub Issue 的完整链接：`https://github.com/{repo}/issues/<number>`；复用已有 Issue 时也回复它的链接。失败时说明原因。\n\n报告 JSON：\n```json\n{payload}\n```\n",
        user_hint = if manual { "和用户描述" } else { "" },
        repo = report.repo,
        gh = gh_path.display(),
    )
}

/// Extract the first `https://github.com/<repo>/issues/<number>` link from a
/// feedback session's answer. Trailing punctuation and Markdown wrappers stop
/// the number; GitHub URLs are matched case-insensitively.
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

// ---------------------------------------------------------------------------
// Reports, fragments and scrubbing
// ---------------------------------------------------------------------------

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
/// error, so the feedback switch never turns them into reports.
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

/// Whether an activity event is an App error the background scanner should
/// turn into an analysis ticket.
fn is_reportable_event(event: &ActivityEvent) -> bool {
    if event.category == "feedback"
        || is_feedback_chat(event.chat.as_deref())
        || is_conversation_activity(&event.action)
    {
        return false;
    }
    let upstream_failure = event.ok == Some(false)
        && event
            .code
            .as_deref()
            .and_then(|code| code.parse::<u16>().ok())
            .is_some_and(|code| (500..600).contains(&code));
    event.level == "error" || upstream_failure
}

/// Prior steps from the failing trace read back from the activity log, then
/// the error itself.
fn fragment_from_log(data_dir: &Path, event: &ActivityEvent) -> Vec<ActivityEvent> {
    let Some(trace) = event.trace.as_deref().filter(|t| !t.is_empty()) else {
        return vec![event.clone()];
    };
    let result = activity::query(
        data_dir,
        &activity::LogQuery {
            trace: Some(trace.to_string()),
            since: Some(event.ts.saturating_sub(5 * 60 * 1000)),
            until: Some(event.ts.saturating_add(1)),
            order: Some("asc".into()),
            limit: Some(5000),
            ..activity::LogQuery::default()
        },
    );
    let mut picked: Vec<_> = result
        .events
        .into_iter()
        .filter(|step| step.ts < event.ts || (step.ts == event.ts && step.seq <= event.seq))
        .collect();
    if !picked
        .iter()
        .any(|step| step.ts == event.ts && step.seq == event.seq && step.action == event.action)
    {
        picked.push(event.clone());
    }
    if picked.len() > FRAGMENT_MAX {
        let excess = picked.len() - FRAGMENT_MAX;
        picked.drain(..excess);
    }
    picked
}

struct ScanOutcome {
    found: usize,
}

fn event_key(event: &ActivityEvent) -> (i64, u64, u32, String) {
    (event.ts, event.seq, event.pid, event.action.clone())
}

/// Scan the activity log for new reportable errors and queue one analysis
/// ticket per new error fingerprint. Runs in the background controller on a
/// timer; performs no network I/O.
fn scan_logs(data_dir: &Path, now: i64) -> ScanOutcome {
    let mut state = load_scan_state(data_dir);
    let since = state
        .last_ts
        .unwrap_or(now.saturating_sub(INITIAL_LOOKBACK.as_millis() as i64))
        .saturating_sub(SCAN_OVERLAP_MS);
    let base = activity::LogQuery {
        since: Some(since),
        until: Some(now.saturating_add(1)),
        order: Some("asc".into()),
        limit: Some(5000),
        ..activity::LogQuery::default()
    };
    let mut events: Vec<ActivityEvent> = Vec::new();
    let mut keys = std::collections::HashSet::new();
    for query in [
        activity::LogQuery {
            errors_only: Some(true),
            ..base.clone()
        },
        activity::LogQuery {
            ok: Some(false),
            ..base.clone()
        },
    ] {
        for event in activity::query(data_dir, &query).events {
            if is_reportable_event(&event) && keys.insert(event_key(&event)) {
                events.push(event);
            }
        }
    }
    events.sort_by_key(|event| (event.ts, event.seq));

    let pending_fps: std::collections::HashSet<String> = pending_reports(data_dir)
        .into_iter()
        .filter_map(|report| report.fingerprint)
        .collect();
    let mut found = 0usize;
    let mut cursor = state.last_ts;
    let mut reached_end = true;
    for event in events {
        let fingerprint = format!("{:016x}", signature(&event));
        if state.seen.contains_key(&fingerprint) || pending_fps.contains(&fingerprint) {
            if reached_end {
                cursor = Some(state.last_ts.map_or(event.ts, |last| last.max(event.ts)));
            }
            continue;
        }
        if found >= MAX_SCAN_REPORTS {
            reached_end = false;
            break;
        }
        let fragment = fragment_from_log(data_dir, &event);
        let mut report = build_report(&event, &fragment);
        report.source = SOURCE_AUTO.to_string();
        report.fingerprint = Some(fingerprint.clone());
        report_event(
            &report,
            "info",
            "feedback.queued",
            "后台日志扫描发现错误，已生成分析工单",
        )
        .ok(true)
        .data(json!({
            "reportId": report.id,
            "title": report.title,
            "repo": report.repo,
            "source": SOURCE_AUTO,
            "fingerprint": fingerprint,
        }))
        .emit();
        push_pending(data_dir, report, None);
        state.seen.insert(fingerprint, event.ts);
        cursor = Some(event.ts);
        found += 1;
    }
    if reached_end {
        cursor = Some(now);
    }
    state.last_ts = cursor;
    state.last_scan_at = Some(now);
    state.last_found = found;
    let cutoff = now.saturating_sub(SEEN_RETENTION_MS);
    state.seen.retain(|_, ts| *ts >= cutoff);
    save_scan_state(data_dir, &state);
    ScanOutcome { found }
}

/// Result of a manual `/feedback` submission, shaped for the UI / RPC.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManualReportOutcome {
    pub ok: bool,
    /// `queued` | `empty_message` | `no_repo` | `no_logs` | `no_gh`
    pub code: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

fn manual_outcome(ok: bool, code: &str, message: &str) -> ManualReportOutcome {
    ManualReportOutcome {
        ok,
        code: code.to_string(),
        message: message.to_string(),
        id: None,
        title: None,
    }
}

fn is_cjk(c: char) -> bool {
    matches!(c as u32, 0x3400..=0x9fff | 0xf900..=0xfaff)
}

/// Lowercase search tokens from the user's message: ASCII words and CJK
/// bigrams, enough to match log lines without a tokenizer.
fn manual_tokens(message: &str) -> Vec<String> {
    let mut tokens: Vec<String> = Vec::new();
    let mut push = |token: String| {
        if token.chars().count() >= 2 && !tokens.contains(&token) {
            tokens.push(token);
        }
    };
    let mut word = String::new();
    let mut cjk: Vec<char> = Vec::new();
    let flush_word = |word: &mut String, push: &mut dyn FnMut(String)| {
        if !word.is_empty() {
            push(word.to_lowercase());
            word.clear();
        }
    };
    let flush_cjk = |cjk: &mut Vec<char>, push: &mut dyn FnMut(String)| {
        if cjk.is_empty() {
            return;
        }
        if cjk.len() <= 4 {
            push(cjk.iter().collect());
        } else {
            for pair in cjk.windows(2) {
                push(pair.iter().collect());
            }
        }
        cjk.clear();
    };
    for c in message.chars() {
        if is_cjk(c) {
            flush_word(&mut word, &mut push);
            cjk.push(c);
        } else if c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.') {
            flush_cjk(&mut cjk, &mut push);
            word.push(c);
        } else {
            flush_word(&mut word, &mut push);
            flush_cjk(&mut cjk, &mut push);
        }
    }
    flush_word(&mut word, &mut push);
    flush_cjk(&mut cjk, &mut push);
    tokens.truncate(24);
    tokens
}

fn event_search_text(event: &ActivityEvent) -> String {
    let mut text = format!("{} {} {}", event.action, event.summary, event.category);
    if let Some(error) = &event.error {
        text.push(' ');
        text.push_str(error);
    }
    if let Some(data) = &event.data {
        text.push(' ');
        text.push_str(&data.to_string());
    }
    text.to_lowercase()
}

fn collect_manual_logs(
    data_dir: &Path,
    message: &str,
    now: i64,
) -> Option<Vec<ActivityEvent>> {
    let since = now.saturating_sub(MANUAL_LOOKBACK_MS);
    let result = activity::query(
        data_dir,
        &activity::LogQuery {
            since: Some(since),
            until: Some(now.saturating_add(1)),
            order: Some("asc".into()),
            limit: Some(5000),
            ..activity::LogQuery::default()
        },
    );
    if result.events.is_empty() {
        return None;
    }
    let tokens = manual_tokens(message);
    let mut selected: Vec<ActivityEvent> = Vec::new();
    let mut keys = std::collections::HashSet::new();
    let add = |event: ActivityEvent, selected: &mut Vec<ActivityEvent>, keys: &mut std::collections::HashSet<(i64, u64, u32, String)>| {
        if keys.insert(event_key(&event)) {
            selected.push(event);
        }
    };
    // Events matching the user's words, newest first, capped.
    let mut matched: Vec<(usize, ActivityEvent)> = Vec::new();
    for event in &result.events {
        if event.category == "feedback" {
            continue;
        }
        let text = event_search_text(event);
        let score = tokens.iter().filter(|token| text.contains(token.as_str())).count();
        if score > 0 {
            matched.push((score, event.clone()));
        }
    }
    matched.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.ts.cmp(&a.1.ts)));
    matched.truncate(20);
    let traces: Vec<(String, i64)> = matched
        .iter()
        .take(6)
        .filter_map(|(_, event)| event.trace.clone().map(|trace| (trace, event.ts)))
        .collect();
    for (_, event) in &matched {
        add(event.clone(), &mut selected, &mut keys);
    }
    // Context around each matched trace.
    for (trace, at) in traces {
        for step in activity::trace_events(data_dir, &trace, 500).events {
            if step.category == "feedback" {
                continue;
            }
            if step.ts.abs_diff(at) <= 120_000 {
                add(step, &mut selected, &mut keys);
            }
        }
    }
    // The latest error/warn lines, even when none matched the words.
    let errors: Vec<ActivityEvent> = result
        .events
        .iter()
        .filter(|event| {
            event.category != "feedback" && (event.level == "error" || event.level == "warn" || event.ok == Some(false))
        })
        .rev()
        .take(15)
        .cloned()
        .collect();
    for event in errors {
        add(event, &mut selected, &mut keys);
    }
    if selected.is_empty() {
        // Logs exist but have no errors or keyword match: keep the latest lines.
        for event in result.events.iter().rev().take(10) {
            if event.category != "feedback" {
                add(event.clone(), &mut selected, &mut keys);
            }
        }
    }
    selected.sort_by_key(|event| (event.ts, event.seq));
    if selected.len() > MANUAL_FRAGMENT_MAX {
        let excess = selected.len() - MANUAL_FRAGMENT_MAX;
        selected.drain(..excess);
    }
    Some(selected)
}

fn manual_title(message: &str) -> String {
    let first = message
        .lines()
        .find(|line| !line.trim().is_empty())
        .map(|line| collapse_line(line, 80))
        .unwrap_or_default();
    let headline = if first.is_empty() {
        "用户主动上报问题".to_string()
    } else {
        first
    };
    activity::truncate_chars(&format!("[用户反馈] {headline}"), 120)
}

fn build_manual_report(
    message: &str,
    logs: &[ActivityEvent],
    repo: &str,
    chat_id: Option<&str>,
) -> PendingReport {
    let scrubbed = scrub(message.trim());
    let user_message = activity::truncate_chars(&scrubbed, 2_000);
    let title = manual_title(&user_message);
    let base_ts = logs.last().map_or_else(activity::now_ms, |event| event.ts);
    let error_events: Vec<&ActivityEvent> = logs
        .iter()
        .filter(|event| is_reportable_event(event))
        .collect();

    let mut body = String::new();
    body.push_str("### 用户描述\n\n");
    body.push_str(&user_message);
    body.push_str("\n\n### 最近错误日志\n\n");
    if error_events.is_empty() {
        body.push_str("最近 24 小时的日志里没有错误级别的事件，请结合用户描述与相关日志片段判断问题。\n");
    } else {
        for event in error_events.iter().rev().take(8).rev() {
            let summary = collapse_line(&event.summary, 200);
            let error_head = event
                .error
                .as_deref()
                .and_then(|error| error.lines().find(|line| !line.trim().is_empty()))
                .map(|line| collapse_line(line, 200))
                .unwrap_or_default();
            let mut line = format!(
                "- [{}] `{}.{}` {summary}",
                event.time.trim(),
                event.category,
                event.action
            );
            if !error_head.is_empty() && !summary.contains(&error_head) {
                line.push_str(&format!("：{error_head}"));
            }
            body.push_str(&line);
            body.push('\n');
        }
    }
    body.push_str("\n### 相关日志片段\n\n按发生顺序的脱敏诊断步骤：\n\n```jsonl\n");
    for item in logs {
        body.push_str(&diagnostic_step(item, base_ts).to_string());
        body.push('\n');
    }
    body.push_str("```\n\n### 运行环境\n\n");
    body.push_str(&format!("- Nia：{}\n", env!("CARGO_PKG_VERSION")));
    body.push_str(&format!(
        "- 系统：{} {}\n",
        std::env::consts::OS,
        std::env::consts::ARCH
    ));
    body.push_str("\n---\n\n<sub>由 Nia「/feedback」用户主动提交；报告仅含脱敏后的诊断字段，完整日志保存在用户本机。</sub>\n");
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
        repo: repo.to_string(),
        github_url,
        chat_id: chat_id.filter(|id| !id.trim().is_empty()).map(str::to_owned),
        issue_url: None,
        attempts: 0,
        last_attempt_at: None,
        reason: None,
        source: SOURCE_MANUAL.to_string(),
        fingerprint: None,
        user_message: Some(user_message),
        local_trace: None,
    }
}

/// Queue a user-initiated `/feedback` report: match the user's message
/// against the local activity log, build a scrubbed report with the matching
/// log fragment and the user's own words, and wake the background agent to
/// analyse it and open (or dedupe onto) a GitHub Issue. Works even when the
/// automatic switch is off. Returns a structured code the UI can explain:
/// `queued`, `empty_message`, `no_repo`, `no_gh` or `no_logs`.
pub fn submit_manual(data_dir: &Path, message: &str, chat_id: Option<&str>) -> ManualReportOutcome {
    let message = message.trim();
    if message.is_empty() {
        return manual_outcome(
            false,
            "empty_message",
            "请描述遇到的问题，例如：/feedback 发送消息后界面一直卡在加载中",
        );
    }
    let Some(repo) = configured_repo() else {
        return manual_outcome(
            false,
            "no_repo",
            "没有可用的反馈仓库：请检查 NIA_FEEDBACK_REPO 是否配置为 owner/repo 格式后再试",
        );
    };
    if locate_gh().is_none() {
        return manual_outcome(
            false,
            "no_gh",
            "未找到本机 gh CLI：请先安装 GitHub CLI 并运行 gh auth login，再使用 /feedback 上报",
        );
    }
    let now = activity::now_ms();
    let Some(logs) = collect_manual_logs(data_dir, message, now) else {
        return manual_outcome(
            false,
            "no_logs",
            "最近 24 小时没有找到本机日志，无法生成反馈报告：请复现问题后再发送 /feedback",
        );
    };
    let report = build_manual_report(message, &logs, &repo, chat_id);
    let id = report.id.clone();
    let title = report.title.clone();
    report_event(
        &report,
        "info",
        "feedback.queued",
        "用户通过 /feedback 发起反馈，已生成分析工单",
    )
    .ok(true)
    .data(json!({
        "reportId": report.id,
        "title": report.title,
        "repo": report.repo,
        "source": SOURCE_MANUAL,
        "logLines": logs.len(),
    }))
    .emit();
    push_pending(data_dir, report, None);
    notify_runtime(data_dir);
    ManualReportOutcome {
        ok: true,
        code: "queued".to_string(),
        message: "已生成反馈分析工单，后台智能体会结合日志分析原因并提交 GitHub Issue".to_string(),
        id: Some(id),
        title: Some(title),
    }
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
        source: SOURCE_AUTO.to_string(),
        fingerprint: Some(format!("{fingerprint:016x}")),
        user_message: None,
        local_trace: event.trace.clone(),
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
    use std::time::Instant;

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
    fn settings_round_trip_default_off() {
        let dir = std::env::temp_dir().join(format!("nia-feedback-test-{}", uuid::Uuid::new_v4()));
        assert!(!load_settings(&dir).enabled);
        save_settings(&dir, &FeedbackSettings { enabled: true, ..Default::default() }).unwrap();
        assert!(load_settings(&dir).enabled);
        let _ = std::fs::remove_dir_all(&dir);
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
    fn prompt_carries_canonical_skill_link_and_scrubbed_report() {
        let event = sample_event();
        let report = build_report(&event, std::slice::from_ref(&event));
        let skill_path = Path::new("/tmp/scratch/.agents/skills/feedback/SKILL.md");
        let gh = Path::new("/opt/homebrew/bin/gh");
        let prompt = feedback_prompt(&report, gh, skill_path);
        let link = nia_proto::invocation::Invocation::Skill {
            name: SKILL_NAME.into(),
            path: skill_path.to_string_lossy().into_owned(),
            command: None,
        }
        .link();
        assert!(prompt.contains(&link));
        assert!(prompt.contains(DEFAULT_REPO));
        assert!(prompt.contains("/opt/homebrew/bin/gh"));
        assert!(prompt.contains("\"body\""));
        assert!(!prompt.contains("private"));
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
        assert!(claude.contains("/tmp/scratch/.agents/skills/feedback/SKILL.md"));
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

    use nia_harness::{Harness, HarnessError, RunControls};
    use std::sync::Arc;

    struct ScriptedHarness {
        prompt_log: Arc<Mutex<Vec<RunRequest>>>,
        reply: Arc<Mutex<String>>,
        fail: Arc<Mutex<Option<String>>>,
        input_asked: Arc<std::sync::atomic::AtomicBool>,
    }

    #[async_trait::async_trait]
    impl Harness for ScriptedHarness {
        fn id(&self) -> HarnessId {
            HarnessId::ClaudeCode
        }
        fn display_name(&self) -> &str {
            "Scripted"
        }
        fn supports_steering(&self) -> bool {
            true
        }
        fn steering_mode(&self) -> nia_proto::SteeringMode {
            nia_proto::SteeringMode::TurnBoundary
        }
        fn reasoning_levels(&self) -> &[nia_proto::ReasoningLevel] {
            &[nia_proto::ReasoningLevel::Medium]
        }
        async fn models(&self) -> Result<Vec<nia_proto::Model>, HarnessError> {
            Ok(vec![])
        }
        async fn run(
            &self,
            request: RunRequest,
            controls: RunControls,
        ) -> Result<
            futures::stream::BoxStream<'static, Result<AgentEvent, HarnessError>>,
            HarnessError,
        > {
            use futures::StreamExt;
            self.prompt_log
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(request);
            let reply = self
                .reply
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            let fail = self
                .fail
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            let ask = self.input_asked.clone();
            let events = if let Some(error) = fail {
                vec![
                    AgentEvent::Error {
                        message: error.clone(),
                    },
                    AgentEvent::Done {
                        status: DoneStatus::Errored,
                        result: None,
                        error: Some(error),
                        session_id: Some("s-1".into()),
                    },
                ]
            } else {
                if !ask.swap(true, std::sync::atomic::Ordering::SeqCst) {
                    let _ = controls;
                }
                vec![
                    AgentEvent::TextDelta {
                        text: reply.clone(),
                    },
                    AgentEvent::Done {
                        status: DoneStatus::Completed,
                        result: Some(reply),
                        error: None,
                        session_id: Some("s-1".into()),
                    },
                ]
            };
            Ok(futures::stream::iter(events.into_iter().map(Ok)).boxed())
        }
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn feedback_session_clears_pending_only_when_issue_url_returns() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("scratch")).unwrap();
        let registry = Arc::new(HarnessRegistry::new());
        let prompts = Arc::new(Mutex::new(Vec::new()));
        let reply = Arc::new(Mutex::new(
            "已创建 https://github.com/blankPen/Nia/issues/77。".to_string(),
        ));
        let scripted = Arc::new(ScriptedHarness {
            prompt_log: prompts.clone(),
            reply: reply.clone(),
            fail: Arc::new(Mutex::new(None)),
            input_asked: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        });
        registry.register(scripted.clone());
        let core =
            crate::EngineCore::assemble(dir.path(), registry.clone(), HarnessId::ClaudeCode, None)
                .unwrap();
        core.start_feedback_runtime_with_locator(
            HarnessId::ClaudeCode,
            Arc::new(|| Some(PathBuf::from("/opt/homebrew/bin/gh"))),
        );
        core.sessions.set_ipc_port(1);
        save_settings(dir.path(), &FeedbackSettings { enabled: true, ..Default::default() }).unwrap();
        let event = sample_event();
        let report = build_report(&event, std::slice::from_ref(&event));
        push_pending(dir.path(), report.clone(), None);
        crate::feedback::notify_runtime(dir.path());
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if !prompts.lock().unwrap().is_empty() && pending_reports(dir.path()).is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let requests = prompts.lock().unwrap().clone();
        assert_eq!(requests.len(), 1, "one feedback session started");
        let request = &requests[0];
        // The engine hands non-Codex harnesses the readable Markdown form of
        // the canonical skill link (Codex receives the canonical token).
        assert!(!request.prompt.contains("nia-invoke:"));
        assert!(request.prompt.contains("Use the skill"));
        assert!(request.prompt.contains("$feedback"));
        assert!(request.prompt.contains("SKILL.md"));
        assert_eq!(request.harness, Some(HarnessId::ClaudeCode));
        let scratch = dir
            .path()
            .join("scratch")
            .join(format!("feedback-{}", report.id));
        assert!(scratch.join(".agents/skills/feedback/SKILL.md").is_file());
        assert!(scratch.join(".claude/skills/feedback/SKILL.md").is_file());
        assert_eq!(request.cwd, scratch.to_string_lossy());
        assert!(pending_reports(dir.path()).is_empty());
        // The run never creates a Nia chat: nothing shows up in the session list.
        assert!(core.workspace.read_chats().unwrap().is_empty());
        // A failure keeps pending; the reply can then be re-read for the URL.
        *reply.lock().unwrap() = "抱歉，gh 未登录，无法创建 Issue".into();
        let fail_report = build_report(&sample_event(), &[sample_event()]);
        push_pending(dir.path(), fail_report.clone(), None);
        notify_runtime(dir.path());
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if prompts.lock().unwrap().len() >= 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        // Wait until the watcher settles the second report.
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if pending_reports(dir.path())
                .iter()
                .any(|r| r.id == fail_report.id && r.reason.is_some())
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let kept = pending_reports(dir.path());
        assert!(kept.iter().any(|r| r.id == fail_report.id));
        assert!(
            kept[0]
                .reason
                .as_deref()
                .unwrap()
                .contains("没有返回 GitHub Issue 链接")
        );
        core.shutdown().await;
    }

    fn write_log_events(dir: &Path, events: &[ActivityEvent]) {
        let log = activity::log_dir(dir);
        std::fs::create_dir_all(&log).unwrap();
        let mut lines = String::new();
        for event in events {
            lines.push_str(&serde_json::to_string(event).unwrap());
            lines.push('\n');
        }
        std::fs::write(log.join("activity-2026-01-01.jsonl"), lines).unwrap();
    }

    #[allow(clippy::too_many_arguments)]
    fn log_event(
        ts: i64,
        seq: u64,
        level: &str,
        category: &str,
        action: &str,
        summary: &str,
        trace: Option<&str>,
    ) -> ActivityEvent {
        ActivityEvent {
            ts,
            seq,
            pid: 1,
            level: level.into(),
            category: category.into(),
            action: action.into(),
            summary: summary.into(),
            trace: trace.map(str::to_owned),
            ..Default::default()
        }
    }

    #[test]
    fn scan_logs_turns_only_new_app_errors_into_auto_tickets() {
        let dir = tempfile::tempdir().unwrap();
        let now = activity::now_ms();
        let mut prior = log_event(
            now - 5_000,
            1,
            "info",
            "channel",
            "channel.inbound",
            "收到渠道消息",
            Some("t1"),
        );
        prior.ok = Some(true);
        let mut engine_error = log_event(
            now - 3_000,
            2,
            "error",
            "engine",
            "engine.error",
            "引擎内部错误",
            Some("t1"),
        );
        engine_error.code = Some("500".into());
        let mut upstream = log_event(
            now - 2_000,
            3,
            "warn",
            "bot",
            "outbox.failed",
            "上游返回 520",
            None,
        );
        upstream.ok = Some(false);
        upstream.code = Some("520".into());
        let conversation = log_event(
            now - 4_000,
            4,
            "error",
            "chat",
            "turn.failed",
            "对话里的错误不应上报",
            None,
        );
        let feedback_noise = log_event(
            now - 3_500,
            5,
            "error",
            "feedback",
            "feedback.failed",
            "反馈自身的错误不应上报",
            None,
        );
        let events = vec![
            prior,
            engine_error.clone(),
            upstream.clone(),
            conversation,
            feedback_noise,
        ];
        write_log_events(dir.path(), &events);

        let first = scan_logs(dir.path(), now);
        assert_eq!(first.found, 2);
        let pending = pending_reports(dir.path());
        assert_eq!(pending.len(), 2);
        assert!(pending.iter().all(|r| r.source == SOURCE_AUTO));
        assert!(pending.iter().all(|r| r.fingerprint.is_some()));
        assert!(
            pending
                .iter()
                .any(|r| r.title.starts_with("[自动上报]") && r.title.contains("引擎内部错误"))
        );
        assert!(pending.iter().any(|r| r.title.contains("520")));
        // The auto report carries the earlier steps of the same trace.
        let engine_report = pending
            .iter()
            .find(|r| r.title.contains("引擎内部错误"))
            .unwrap();
        assert!(engine_report.body.contains("channel.intake"));
        assert!(!pending.iter().any(|r| r.title.contains("对话里的错误")));
        let state = load_scan_state(dir.path());
        assert_eq!(state.last_scan_at, Some(now));
        assert_eq!(state.last_found, 2);
        assert_eq!(state.last_ts, Some(now));

        // Scanning again with nothing new does not refile anything.
        assert_eq!(scan_logs(dir.path(), now + 1_000).found, 0);
        assert_eq!(pending_reports(dir.path()).len(), 2);

        // A new error after the cursor becomes exactly one new ticket.
        let mut fresh = log_event(
            now + 1_500,
            6,
            "error",
            "engine",
            "engine.panic",
            "新发生的崩溃",
            None,
        );
        fresh.code = None;
        let mut all = events;
        all.push(fresh);
        write_log_events(dir.path(), &all);
        assert_eq!(scan_logs(dir.path(), now + 5_000).found, 1);
        let pending = pending_reports(dir.path());
        assert_eq!(pending.len(), 3);
        assert!(pending.iter().any(|r| r.title.contains("新发生的崩溃")));
    }

    #[test]
    fn manual_report_combines_user_words_with_matching_logs() {
        let dir = tempfile::tempdir().unwrap();
        let now = activity::now_ms();
        let mut request = log_event(
            now - 5_000,
            1,
            "info",
            "engine",
            "model.request",
            "发送模型请求",
            Some("t1"),
        );
        request.ok = Some(true);
        let mut failure = log_event(
            now - 3_000,
            2,
            "error",
            "bot",
            "model.upstream_failed",
            "模型调用失败 HTTP 520",
            Some("t1"),
        );
        failure.error = Some(
            "HTTP 520 upstream timeout /Users/alice/project Bearer abcdefghijklmnop".into(),
        );
        let feedback_noise = log_event(
            now - 2_000,
            3,
            "error",
            "feedback",
            "feedback.failed",
            "模型调用失败的反馈噪音",
            None,
        );
        write_log_events(dir.path(), &[request, failure, feedback_noise]);

        let logs = collect_manual_logs(dir.path(), "模型调用失败 HTTP 520", now).unwrap();
        assert!(logs.iter().any(|e| e.action == "model.upstream_failed"));
        assert!(logs.iter().any(|e| e.action == "model.request"), "trace context included");
        assert!(logs.iter().all(|e| e.category != "feedback"));

        let report = build_manual_report(
            "模型调用失败，一直报 HTTP 520\n重复发送也一样",
            &logs,
            "blankPen/Nia",
            Some("chat-1"),
        );
        assert_eq!(report.source, SOURCE_MANUAL);
        assert!(report.fingerprint.is_none());
        assert_eq!(report.chat_id.as_deref(), Some("chat-1"));
        assert!(report.title.starts_with("[用户反馈] 模型调用失败"));
        assert!(report.body.contains("### 用户描述"));
        assert!(report.body.contains("重复发送也一样"));
        assert!(report.body.contains("### 最近错误日志"));
        assert!(report.body.contains("### 相关日志片段"));
        assert!(report.body.contains("模型调用失败 HTTP 520"));
        assert!(report.body.contains("<redacted>"));
        assert!(report.github_url.starts_with("https://github.com/blankPen/Nia/issues/new"));
        for secret in ["alice", "abcdefghijklmnop"] {
            assert!(!report.body.contains(secret), "body leaked {secret}");
            assert!(!report.title.contains(secret), "title leaked {secret}");
        }

        // Empty logs cannot produce a manual report.
        let empty = tempfile::tempdir().unwrap();
        assert!(collect_manual_logs(empty.path(), "模型调用失败", now).is_none());
        let outcome = submit_manual(dir.path(), "   ", None);
        assert!(!outcome.ok);
        assert_eq!(outcome.code, "empty_message");
    }

    #[test]
    fn manual_tickets_are_picked_up_even_when_auto_switch_is_off() {
        let dir = tempfile::tempdir().unwrap();
        // Default settings: the automatic scanner is off.
        assert!(!load_settings(dir.path()).enabled);
        let auto = build_report(&sample_event(), &[sample_event()]);
        push_pending(dir.path(), auto, None);
        assert!(next_pending(dir.path()).is_none());

        let manual = build_manual_report(
            "界面卡住了",
            &[sample_event()],
            "blankPen/Nia",
            None,
        );
        let manual_id = manual.id.clone();
        push_pending(dir.path(), manual, None);
        let picked = next_pending(dir.path()).expect("manual ticket is picked up");
        assert_eq!(picked.id, manual_id);
        assert_eq!(picked.source, SOURCE_MANUAL);
    }

    #[test]
    fn scan_interval_is_configurable_and_clamped() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(load_settings(dir.path()).scan_interval_secs, 30 * 60);
        let updated = update_settings(dir.path(), Some(true), Some(3600)).unwrap();
        assert!(updated.enabled);
        assert_eq!(updated.scan_interval_secs, 3600);
        assert_eq!(status(dir.path()).scan_interval_secs, 3600);

        // `None` keeps the switch and a zero interval falls back to default.
        let kept = update_settings(dir.path(), None, Some(0)).unwrap();
        assert!(kept.enabled);
        assert_eq!(kept.scan_interval_secs, 30 * 60);
        // Out-of-range values are clamped.
        assert_eq!(
            update_settings(dir.path(), None, Some(u64::MAX)).unwrap().scan_interval_secs,
            MAX_SCAN_INTERVAL_SECS
        );
    }

}
