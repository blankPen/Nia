//! Automatic error feedback through a dedicated Nia session.
//!
//! When the "反馈错误日志" switch is on, reportable activity errors (for
//! example an upstream HTTP 520) are first written to
//! `{data}/logs/feedback-pending.jsonl` as a scrubbed diagnostic report. The
//! engine's feedback controller then creates an ordinary Nia session in a
//! scratch folder with the built-in `feedback` skill installed and asks that
//! session to submit the report. The skill uses the user's local `gh` CLI
//! (`gh issue list` / `gh issue view` / `gh issue create`) to dedupe and open
//! a GitHub Issue; Nia itself makes no HTTP request to GitHub and never
//! reads or writes a GitHub token.
//!
//! Reports are deduplicated per error signature, capped per process, and only
//! allowlisted diagnostic metadata leaves the device. A report stays pending
//! until a feedback session returns an Issue URL; a missing `gh`, a session
//! failure or timeout, or engine shutdown leave it pending for a later retry.
//! Errors logged by a feedback session itself never create another report.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};

use nia_proto::{
    AccessMode, AgentEvent, ChatConfig, DoneStatus, HarnessId, RunRequest, SandboxLevel,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

use crate::activity::{self, ActivityEvent};
use crate::registry::HarnessRegistry;
use crate::sessions::{JournaledEvent, SessionsEngine};
use crate::workspace_host::WorkspaceHost;

const DEFAULT_REPO: &str = "blankPen/Nia";
const SKILL_NAME: &str = "feedback";
const SKILL_SOURCE: &str = include_str!("feedback_skill/SKILL.md");
const DEDUP_WINDOW: Duration = Duration::from_secs(10 * 60);
const MAX_REPORTS_PER_PROCESS: usize = 20;
const MAX_PENDING: usize = 50;
const FRAGMENT_MAX: usize = 60;
const SESSION_TIMEOUT: Duration = Duration::from_secs(10 * 60);
const REPORT_FORMAT: u8 = 2;
const MAX_FEEDBACK_CHATS: usize = 200;
static PENDING_WRITE: Mutex<()> = Mutex::new(());

/// The persisted switch.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct FeedbackSettings {
    pub enabled: bool,
}

/// One scrubbed error report kept until a feedback session submits it.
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

/// Write the embedded `feedback` skill into the feedback session's folder in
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

fn write_feedback_chats(data_dir: &Path, chats: &[String]) {
    if let Ok(body) = serde_json::to_vec(chats) {
        let _ = crate::private_file::write_private_atomic(&chats_path(data_dir), &body);
    }
}

/// Whether `chat` is one of the engine's feedback sessions. Errors raised by
/// those sessions must never create another feedback session.
pub fn is_feedback_chat(chat: Option<&str>) -> bool {
    let Some(chat) = chat.filter(|id| !id.trim().is_empty()) else {
        return false;
    };
    let Some(data_dir) = activity::data_dir() else {
        return false;
    };
    if let Some(runtime) = runtimes()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(data_dir)
        .and_then(Weak::upgrade)
    {
        return lock(&runtime.feedback_chats).iter().any(|id| id == chat);
    }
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
/// ordinary Nia sessions that execute the `feedback` skill, serially, one
/// report at a time.
pub(crate) struct FeedbackRuntime {
    data_dir: PathBuf,
    device_id: String,
    default_harness: HarnessId,
    registry: Arc<HarnessRegistry>,
    sessions: SessionsEngine,
    workspace: WorkspaceHost,
    notify: tokio::sync::Notify,
    cancel: CancellationToken,
    task: Mutex<Option<tokio::task::JoinHandle<()>>>,
    feedback_chats: Mutex<Vec<String>>,
    gh_locator: GhLocator,
}

impl FeedbackRuntime {
    pub(crate) fn start(
        data_dir: PathBuf,
        device_id: String,
        default_harness: HarnessId,
        registry: Arc<HarnessRegistry>,
        sessions: SessionsEngine,
        workspace: WorkspaceHost,
        gh_locator: GhLocator,
    ) -> Arc<Self> {
        let mut chats = read_feedback_chats(&data_dir);
        for report in pending_reports(&data_dir) {
            if let Some(chat_id) = report.chat_id
                && !chats.contains(&chat_id)
            {
                chats.push(chat_id);
            }
        }
        if load_settings(&data_dir).enabled && !pending_reports(&data_dir).is_empty() {
            reset_pending(&data_dir);
        }
        let cancel = CancellationToken::new();
        let runtime = Arc::new(Self {
            data_dir,
            device_id,
            default_harness,
            registry,
            sessions,
            workspace,
            notify: tokio::sync::Notify::new(),
            cancel: cancel.clone(),
            task: Mutex::new(None),
            feedback_chats: Mutex::new(chats),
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

    fn register_feedback_chat(&self, chat_id: &str) {
        let mut chats = lock(&self.feedback_chats);
        if chats.iter().any(|id| id == chat_id) {
            return;
        }
        chats.push(chat_id.to_string());
        if chats.len() > MAX_FEEDBACK_CHATS {
            let excess = chats.len() - MAX_FEEDBACK_CHATS;
            chats.drain(..excess);
        }
        write_feedback_chats(&self.data_dir, &chats);
    }

    fn select_harness(&self) -> Option<HarnessId> {
        let enabled = self.registry.enabled_set();
        if enabled.contains(&self.default_harness) {
            return Some(self.default_harness);
        }
        enabled.into_iter().next()
    }

    fn feedback_report(&self, report: &PendingReport) -> activity::Event {
        report_event(
            report,
            "info",
            "feedback.session_started",
            "已创建反馈会话，正在提交错误报告",
        )
        .data(json!({
            "reportId": report.id,
            "title": report.title,
            "repo": report.repo,
        }))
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
                "本机未找到 gh CLI：请安装 gh 并运行 gh auth login 后重试创建反馈会话",
            );
            return;
        };
        let Some(harness_id) = self.select_harness() else {
            self.wait(
                &report,
                "当前没有可用的可用智能体：错误报告已保留，启用一个代理后可重试创建反馈会话",
            );
            return;
        };

        let chat_id = uuid::Uuid::new_v4().to_string();
        let scratch_name = format!("feedback-{}", report.id);
        let cwd_relative = format!("{}/{}", nia_proto::projectless::SCRATCH_ROOT, scratch_name);
        let scratch_dir = self.data_dir.join("scratch").join(&scratch_name);
        let skill_path = match install_skill(&scratch_dir) {
            Ok(path) => path,
            Err(error) => {
                self.wait(&report, &format!("无法准备反馈技能目录：{error}"));
                return;
            }
        };
        self.register_feedback_chat(&chat_id);

        let config = ChatConfig {
            harness: harness_id,
            model: None,
            reasoning: None,
            model_options: Default::default(),
            sandbox: SandboxLevel::DangerFullAccess,
            access: AccessMode::FullAccess,
            plan: false,
        };
        if let Err(error) = self.workspace.create_chat_hosted(
            &chat_id,
            None,
            Some(&self.device_id),
            None,
            Some(config.clone()),
            Some(cwd_relative.clone()),
            None,
            None,
        ) {
            self.wait(&report, &format!("无法创建反馈会话：{error}"));
            return;
        }
        let title = format!(
            "反馈错误日志 · {}",
            activity::truncate_chars(report.title.trim(), 60)
        );
        let _ = self.workspace.rename_chat(&chat_id, &title);

        mutate_pending(&self.data_dir, &report_id, |entry| {
            entry.chat_id = Some(chat_id.clone());
            entry.attempts = 1;
            entry.last_attempt_at = Some(now);
            entry.reason = None;
        });
        report.chat_id = Some(chat_id.clone());

        let (replay, rx) = match self.sessions.subscribe(&chat_id, 0) {
            Ok(subscription) => subscription,
            Err(error) => {
                self.fail(&report, &chat_id, &format!("无法监听反馈会话：{error}"));
                return;
            }
        };
        let prompt = feedback_prompt(&report, &gh_path, &skill_path);
        let request = RunRequest {
            prompt,
            harness: Some(harness_id),
            model: None,
            reasoning: None,
            model_options: Default::default(),
            cwd: cwd_relative,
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
        self.feedback_report(&report).chat(&chat_id).ok(true).emit();
        if let Err(error) = self
            .sessions
            .dispatch(&chat_id, harness_id, request, None)
            .await
        {
            self.fail(&report, &chat_id, &format!("无法启动反馈会话：{error}"));
            return;
        }

        let outcome = watch_session(self, &chat_id, replay, rx).await;
        self.finish(&report, &chat_id, outcome);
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
            "错误报告已保存在待上报列表，等待创建反馈会话",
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

    fn fail(&self, report: &PendingReport, chat_id: &str, reason: &str) {
        mutate_pending(&self.data_dir, &report.id, |entry| {
            entry.chat_id = Some(chat_id.to_string());
            entry.attempts = 1;
            entry.reason = Some(scrub(reason));
        });
        report_event(
            report,
            "warn",
            "feedback.failed",
            "反馈会话创建或启动失败，错误报告仍待上报",
        )
        .chat(chat_id)
        .ok(false)
        .error(reason)
        .data(json!({
            "reportId": report.id,
            "title": report.title,
            "chatId": chat_id,
            "reason": scrub(reason),
        }))
        .emit();
    }

    fn finish(&self, report: &PendingReport, chat_id: &str, outcome: SessionOutcome) {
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
                            "反馈会话已提交 GitHub Issue",
                        )
                        .chat(chat_id)
                        .ok(true)
                        .data(json!({
                            "reportId": report.id,
                            "title": report.title,
                            "repo": report.repo,
                            "chatId": chat_id,
                            "issueUrl": url,
                        }))
                        .emit();
                    }
                    None => self.keep_pending(
                        report,
                        chat_id,
                        "feedback.pending",
                        "反馈会话完成但没有返回 GitHub Issue 链接，报告仍待上报",
                    ),
                }
            }
            SessionOutcome::Errored(message) => {
                let reason = format!(
                    "反馈会话失败：{}",
                    activity::truncate_chars(message.trim(), 300)
                );
                self.keep_pending(report, chat_id, "feedback.pending", &reason);
            }
            SessionOutcome::Interrupted => {
                self.keep_pending(
                    report,
                    chat_id,
                    "feedback.pending",
                    "反馈会话被中断，报告仍待上报",
                );
            }
            SessionOutcome::TimedOut => {
                let reason = "反馈会话超时（10 分钟），报告仍待上报";
                mutate_pending(&self.data_dir, &report.id, |entry| {
                    entry.attempts = 1;
                    entry.reason = Some(reason.to_string());
                });
                report_event(
                    report,
                    "warn",
                    "feedback.pending",
                    "反馈会话超时，错误报告仍待上报",
                )
                .chat(chat_id)
                .ok(false)
                .error(reason)
                .data(json!({
                    "reportId": report.id,
                    "title": report.title,
                    "chatId": chat_id,
                    "reason": reason,
                }))
                .emit();
            }
            SessionOutcome::Cancelled => {
                let reason = "引擎关闭，反馈会话未完成，报告将在重启后重试";
                mutate_pending(&self.data_dir, &report.id, |entry| {
                    entry.attempts = 0;
                    entry.reason = Some(reason.to_string());
                });
                report_event(
                    report,
                    "info",
                    "feedback.pending",
                    "引擎关闭，反馈会话未完成，报告将在重启后重试",
                )
                .chat(chat_id)
                .ok(false)
                .data(json!({
                    "reportId": report.id,
                    "title": report.title,
                    "chatId": chat_id,
                    "reason": reason,
                }))
                .emit();
            }
        }
    }

    fn keep_pending(&self, report: &PendingReport, chat_id: &str, action: &str, reason: &str) {
        mutate_pending(&self.data_dir, &report.id, |entry| {
            entry.chat_id = Some(chat_id.to_string());
            entry.attempts = 1;
            entry.reason = Some(scrub(reason));
        });
        report_event(report, "warn", action, "错误报告仍保存在待上报列表")
            .chat(chat_id)
            .ok(false)
            .error(reason)
            .data(json!({
                "reportId": report.id,
                "title": report.title,
                "chatId": chat_id,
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

#[derive(Default)]
struct WatchState {
    last_seq: u64,
    all_text: String,
}

async fn watch_session(
    runtime: &FeedbackRuntime,
    chat_id: &str,
    replay: Vec<JournaledEvent>,
    mut rx: broadcast::Receiver<JournaledEvent>,
) -> SessionOutcome {
    let mut state = WatchState::default();
    for event in &replay {
        if let Some(outcome) = observe_event(runtime, &chat_id, &mut state, event) {
            return outcome;
        }
    }
    let deadline = tokio::time::Instant::now() + SESSION_TIMEOUT;
    loop {
        tokio::select! {
            _ = runtime.cancel.cancelled() => return SessionOutcome::Cancelled,
            _ = tokio::time::sleep_until(deadline) => {
                let _ = runtime.sessions.stop_turn(chat_id).await;
                return SessionOutcome::TimedOut;
            }
            received = rx.recv() => {
                let event = match received {
                    Ok(event) => event,
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        let (gap, new_rx) = match runtime.sessions.subscribe(chat_id, state.last_seq) {
                            Ok(subscription) => subscription,
                            Err(error) => {
                                return SessionOutcome::Errored(format!("反馈会话事件流丢失：{error}"));
                            }
                        };
                        rx = new_rx;
                        for missed in &gap {
                            if let Some(outcome) = observe_event(runtime, chat_id, &mut state, missed) {
                                return outcome;
                            }
                        }
                        continue;
                    }
                    Err(broadcast::error::RecvError::Closed) => {
                        return SessionOutcome::Errored("反馈会话事件流已关闭，未收到结果".into());
                    }
                };
                if let Some(outcome) = observe_event(runtime, chat_id, &mut state, &event) {
                    return outcome;
                }
            }
        }
    }
}

fn observe_event(
    runtime: &FeedbackRuntime,
    chat_id: &str,
    state: &mut WatchState,
    event: &JournaledEvent,
) -> Option<SessionOutcome> {
    if event.seq <= state.last_seq {
        return None;
    }
    state.last_seq = event.seq;
    match &event.event {
        AgentEvent::TextDelta { text } => {
            state.all_text.push_str(text);
            if state.all_text.len() > 64 * 1024 {
                let cut = state.all_text.len() - 64 * 1024;
                if state.all_text.is_char_boundary(cut) {
                    state.all_text.drain(..cut);
                }
            }
        }
        AgentEvent::InputRequested { request_id, .. } => {
            let _ = runtime
                .sessions
                .respond_input(chat_id, request_id, Vec::new());
        }
        AgentEvent::Done {
            status,
            result,
            error,
            ..
        } => {
            return Some(match status {
                DoneStatus::Completed => SessionOutcome::Completed {
                    text: state.all_text.clone(),
                    result: result.clone(),
                },
                DoneStatus::Errored => SessionOutcome::Errored(
                    error
                        .clone()
                        .filter(|text| !text.trim().is_empty())
                        .unwrap_or_else(|| "反馈会话报错结束".into()),
                ),
                DoneStatus::Interrupted => SessionOutcome::Interrupted,
            });
        }
        _ => {}
    }
    None
}

/// The prompt for a feedback session: canonical skill link, the scrubbed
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

/// An error event reached the activity log. Persist a scrubbed report and
/// wake the feedback controller; this function itself performs no network I/O.
pub fn enqueue_error(event: &ActivityEvent) {
    let Some(data_dir) = activity::data_dir().map(Path::to_path_buf) else {
        return;
    };
    if !load_settings(&data_dir).enabled {
        return;
    }
    if event.category == "feedback" || is_feedback_chat(event.chat.as_deref()) {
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
        "错误报告已生成，等待反馈会话提交",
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

fn build_report(event: &ActivityEvent, fragment: &[ActivityEvent]) -> PendingReport {
    let code = diagnostic_code(event)
        .map(|c| format!("[{c}] "))
        .unwrap_or_default();
    let title = format!("[自动上报] {code}{}", diagnostic_action(&event.action));
    let mut body = String::new();
    body.push_str("### 自动上报的错误日志\n\n仅包含诊断字段；详细记录仅在本机查看。\n\n#### 日志片段\n\n```jsonl\n");
    for item in fragment {
        body.push_str(&diagnostic_step(item, event.ts).to_string());
        body.push('\n');
    }
    body.push_str("```\n\n#### 运行环境\n\n");
    body.push_str(&format!("- Nia：{}\n", env!("CARGO_PKG_VERSION")));
    body.push_str(&format!(
        "- 系统：{} {}\n",
        std::env::consts::OS,
        std::env::consts::ARCH
    ));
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
            action: "turn.failed".into(),
            summary: "private conversation".into(),
            trace: Some("private trace".into()),
            chat: Some("private chat".into()),
            ticket: Some("private ticket".into()),
            code: Some("520".into()),
            error: Some("HTTP 520 private request".into()),
            data: Some(json!({"prompt": "private prompt", "output": "private tool output"})),
            ..Default::default()
        }
    }

    #[test]
    fn report_contains_event_and_fragment() {
        let event = sample_event();
        let report = build_report(&event, std::slice::from_ref(&event));
        assert!(report.title.contains("520"));
        assert!(report.body.contains("日志片段"));
        assert!(report.body.contains("\"httpStatus\":520"));
        assert!(!report.body.contains("private"));
        assert!(!report.title.contains("private"));
        assert!(!report.github_url.contains("private"));
        assert!(report.github_url.starts_with("https://github.com/"));
        assert_eq!(report.repo, DEFAULT_REPO);
        assert_eq!(
            report_event(&report, "info", "feedback.submitted", "submitted").trace,
            event.trace,
        );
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
        let runtime = core.feedback_runtime.get().unwrap();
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
        let chats = runtime.read_feedback_chat_ids_for_test();
        assert_eq!(chats.len(), 1);
        let chat = core.workspace.chat(&chats[0]).unwrap().unwrap();
        assert!(chat.title.unwrap_or_default().contains("反馈错误日志"));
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

    impl FeedbackRuntime {
        fn read_feedback_chat_ids_for_test(&self) -> Vec<String> {
            lock(&self.feedback_chats).clone()
        }
    }
}
