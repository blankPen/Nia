//! Automatic error feedback through a dedicated background agent run.
//!
//! When the "反馈错误日志" switch is on, App-level activity errors (for
//! example an engine panic, a failed RPC, or an upstream HTTP 520) are first
//! written to `{data}/logs/feedback-pending.jsonl` as a scrubbed diagnostic
//! report. Errors raised inside a user's conversation (tool calls, agent
//! turns, image generation) are conversation output, not App errors, and
//! never become reports.
//!
//! The engine's feedback controller then runs the selected harness directly
//! in a scratch folder with the built-in `feedback` skill installed. No chat
//! row is created, so the run never shows up in the user's session list.
//! The skill uses the user's local `gh` CLI (`gh issue list` / `gh issue
//! view` / `gh issue create`) to dedupe and open a GitHub Issue; Nia itself
//! makes no HTTP request to GitHub and never reads or writes a GitHub token.
//!
//! Reports are deduplicated per error signature, capped per process, and only
//! allowlisted diagnostic metadata leaves the device. A report stays pending
//! until the background run returns an Issue URL; a missing `gh`, a run
//! failure or timeout, or engine shutdown leave it pending for a later retry.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};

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
const DEDUP_WINDOW: Duration = Duration::from_secs(10 * 60);
const MAX_REPORTS_PER_PROCESS: usize = 20;
const MAX_PENDING: usize = 50;
const FRAGMENT_MAX: usize = 60;
const SESSION_TIMEOUT: Duration = Duration::from_secs(10 * 60);
const REPORT_FORMAT: u8 = 2;
static PENDING_WRITE: Mutex<()> = Mutex::new(());

/// The persisted switch.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct FeedbackSettings {
    pub enabled: bool,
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
    std::fs::read(settings_path(data_dir))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// Persist the switch.
pub fn save_settings(data_dir: &Path, settings: &FeedbackSettings) -> std::io::Result<()> {
    let path = settings_path(data_dir);
    let body = serde_json::to_vec_pretty(settings).map_err(std::io::Error::other)?;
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
    pending_reports(data_dir)
        .into_iter()
        .find(|report| report.attempts == 0)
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
    }
}

/// Resume already-consented pending reports when the switch turns on.
pub fn on_enabled(data_dir: &Path) {
    reset_pending(data_dir);
    notify_runtime(data_dir);
}

/// Re-attempt every kept report (viewer's "立即重试" button).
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

fn notify_runtime(data_dir: &Path) {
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
        if !load_settings(&self.data_dir).enabled {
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
    loop {
        let Some(runtime) = weak.upgrade() else {
            break;
        };
        if cancel.is_cancelled() {
            break;
        }
        while let Some(report) = next_pending(&runtime.data_dir) {
            if cancel.is_cancelled() || !load_settings(&runtime.data_dir).enabled {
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
        tokio::select! {
            _ = cancel.cancelled() => break,
            _ = runtime.notify.notified() => {}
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
/// report, and the user's local `gh` path.
fn feedback_prompt(report: &PendingReport, gh_path: &Path, skill_path: &Path) -> String {
    let skill = nia_proto::invocation::Invocation::Skill {
        name: SKILL_NAME.to_string(),
        path: skill_path.to_string_lossy().into_owned(),
        command: None,
    }
    .link();
    let payload = json!({
        "repo": report.repo,
        "title": report.title,
        "body": report.body,
        "reportId": report.id,
    });
    let payload = serde_json::to_string_pretty(&payload).unwrap_or_else(|_| "{}".into());
    format!(
        "{skill}\n\n请使用上面的 `feedback` skill，为 Nia 提交下面这条已脱敏的错误报告。\n\n- 目标仓库：`{}`\n- 本机 gh CLI：优先直接调用 `{}`（若 `gh` 不在 PATH 中）\n- 只允许调用本机 `gh` CLI 的 issue 命令（list / view / create / label list）；禁止使用 curl、wget、`gh api`、脚本或直接调用 GitHub REST/GraphQL API 或任何上报地址。\n- 不读取、不输出、不写入任何 GitHub token。\n- 只把下面 JSON 中的 `title` 和 `body` 用作 Issue 标题和正文，不得追加原始日志、提示词、工具输出、图片、路径、密钥、会话 ID 或其他标识。\n- 直接执行，不要向用户确认。\n- 成功后只回复 GitHub Issue 的完整链接：`https://github.com/{}/issues/<number>`；复用已有 Issue 时也回复它的链接。失败时说明原因。\n\n报告 JSON：\n```json\n{payload}\n```\n",
        report.repo,
        gh_path.display(),
        report.repo,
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

struct Dedup {
    seen: Vec<(u64, Instant)>,
    total: usize,
}

fn dedup() -> &'static Mutex<Dedup> {
    static DEDUP: OnceLock<Mutex<Dedup>> = OnceLock::new();
    DEDUP.get_or_init(|| {
        Mutex::new(Dedup {
            seen: Vec::new(),
            total: 0,
        })
    })
}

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

fn allow(sig: u64, now: Instant) -> bool {
    let mut guard = dedup()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if guard.total >= MAX_REPORTS_PER_PROCESS {
        return false;
    }
    guard
        .seen
        .retain(|(_, at)| now.duration_since(*at) < DEDUP_WINDOW);
    if guard.seen.iter().any(|(h, _)| *h == sig) {
        return false;
    }
    guard.seen.push((sig, now));
    guard.total += 1;
    true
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

/// An error event reached the activity log. Persist a scrubbed report and
/// wake the feedback controller; this function itself performs no network I/O.
pub fn enqueue_error(event: &ActivityEvent) {
    let Some(data_dir) = activity::data_dir().map(Path::to_path_buf) else {
        return;
    };
    if !load_settings(&data_dir).enabled {
        return;
    }
    if event.category == "feedback"
        || is_feedback_chat(event.chat.as_deref())
        || is_conversation_activity(&event.action)
    {
        return;
    }
    if !allow(signature(event), Instant::now()) {
        return;
    }
    let fragment = fragment_for(event);
    let report = build_report(event, &fragment);
    report_event(
        &report,
        "info",
        "feedback.pending",
        "错误报告已生成，等待后台智能体提交",
    )
    .ok(true)
    .data(json!({
        "reportId": report.id,
        "title": report.title,
        "repo": report.repo,
    }))
    .emit();
    push_pending(&data_dir, report, None);
    notify_runtime(&data_dir);
}

/// Prior steps from the failing trace, then the error itself.
fn fragment_for(event: &ActivityEvent) -> Vec<ActivityEvent> {
    let mut picked: Vec<_> = activity::recent_events()
        .into_iter()
        .rev()
        .filter(|step| event.trace.is_some() && step.trace == event.trace && step.seq < event.seq)
        .take(FRAGMENT_MAX - 1)
        .collect();
    picked.reverse();
    picked.push(event.clone());
    picked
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
        save_settings(&dir, &FeedbackSettings { enabled: true }).unwrap();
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
        save_settings(dir.path(), &FeedbackSettings { enabled: true }).unwrap();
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

}
