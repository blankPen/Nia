//! Bot and ticket wire types shared by the engine, the MCP tools and the UI.
//!
//! A Bot is one folder of files (`SOUL.md`, `MEMORY.md`, `memory/`) plus one
//! row in the ledger plus one home chat. Tickets are the unit of work a Bot
//! hands out; each one gets its own worktree and its own worker chat.
//!
//! The Bot row is mirrored into the synced registry (`bots` kind) so other
//! devices can see it; the ledger itself (`bots.sqlite3`) stays local.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::{
    AccessMode, ChatConfig, ChatIndicator, HarnessId, ReasoningLevel, SandboxLevel, SessionStatus,
};

/// Default number of tickets a Bot may run at once.
pub const DEFAULT_MAX_CONCURRENT_TICKETS: u8 = 5;
/// Default context-usage percentage at which the main chat offers to rotate.
pub const DEFAULT_CONTEXT_ROTATE_PERCENT: u8 = 80;

fn default_context_rotate_percent() -> u8 {
    DEFAULT_CONTEXT_ROTATE_PERCENT
}
/// Ceiling on the per-bot concurrency dial (the wizard rejects more).
pub const MAX_CONCURRENT_TICKETS_LIMIT: u8 = 8;

/// Where a ticket's worker runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CheckoutMode {
    /// One worktree per ticket (the default): concurrent tickets never
    /// tread on each other's working copy.
    Worktree,
    /// The space's own directory, one ticket at a time. For "look at the
    /// working tree I already have" work.
    Shared,
}

impl Default for CheckoutMode {
    fn default() -> Self {
        CheckoutMode::Worktree
    }
}

/// How much a Bot may do before it has to ask.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TicketStatus {
    /// Queued. Not dispatched yet — no worktree, no chat.
    Todo,
    /// A worker chat is running on it.
    Running,
    /// Blocked on something: a question for a person, an approval, a review
    /// request, or a failure that needs an unblock. See [`Need`].
    Waiting,
    /// Finished. The Bot decides when a ticket is done, against the
    /// `done_means` it wrote when opening the ticket.
    Done,
    Cancelled,
}

impl TicketStatus {
    /// The wire/database spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            TicketStatus::Todo => "todo",
            TicketStatus::Running => "running",
            TicketStatus::Waiting => "waiting",
            TicketStatus::Done => "done",
            TicketStatus::Cancelled => "cancelled",
        }
    }

    /// Parse the wire/database spelling.
    pub fn from_str_lossy(value: &str) -> Option<Self> {
        match value {
            "todo" => Some(TicketStatus::Todo),
            "running" => Some(TicketStatus::Running),
            "waiting" => Some(TicketStatus::Waiting),
            "done" => Some(TicketStatus::Done),
            "cancelled" => Some(TicketStatus::Cancelled),
            _ => None,
        }
    }

    /// Whether the ticket still occupies a slot in the Bot's concurrency
    /// budget. Only `running` does — `todo` is queued, not running.
    pub fn is_running(self) -> bool {
        matches!(self, TicketStatus::Running)
    }

    /// Whether the ticket is finished (either way).
    pub fn is_closed(self) -> bool {
        matches!(self, TicketStatus::Done | TicketStatus::Cancelled)
    }
}

/// Where a ticket sits in its lifecycle.
///
/// This is the control plane: `queued` waits for a worker, `open` is bound to
/// a worker session, and `closed` is frozen. The five-way `TicketStatus` is a
/// derived display projection of this plus the live session fact.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ControlStage {
    /// Waiting to be dispatched; no live binding.
    Queued,
    /// Bound to a worker session (or one is being created); not closed.
    Open,
    /// Done or cancelled; frozen against later session activity.
    Closed,
}

impl Default for ControlStage {
    fn default() -> Self {
        ControlStage::Queued
    }
}

impl ControlStage {
    pub fn as_str(self) -> &'static str {
        match self {
            ControlStage::Queued => "queued",
            ControlStage::Open => "open",
            ControlStage::Closed => "closed",
        }
    }

    pub fn from_str_lossy(value: &str) -> Option<Self> {
        match value {
            "queued" => Some(ControlStage::Queued),
            "open" => Some(ControlStage::Open),
            "closed" => Some(ControlStage::Closed),
            _ => None,
        }
    }
}

/// Head prefixes of the hidden ticket status notices the engine queues into a
/// Bot's home chat. They wake the Bot to look at a ticket; the chat UI draws
/// them as a ticket marker, never as a person's message.
pub const TICKET_NOTICE_RECEIPT: &str = "[Issue 回报]";
pub const TICKET_NOTICE_PROGRESS: &str = "[Issue 进展]";
pub const TICKET_NOTICE_WAITING: &str = "[Issue 等待]";
pub const TICKET_NOTICE_BLOCKED: &str = "[Issue 卡住]";
pub const TICKET_NOTICE_FAILURE: &str = "[Issue 失败]";

/// What a hidden ticket notice is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TicketNoticeKind {
    /// A worker finished or reported and left a receipt for the Bot to read.
    Receipt,
    /// A worker is still running and made progress.
    Progress,
    /// The ticket is waiting on the Bot or a person.
    Waiting,
    /// A ticket could not start and waits on a person before any worker ran.
    Blocked,
    /// A worker failed and the Bot needs to look at the ticket.
    Failure,
}

impl TicketNoticeKind {
    pub fn prefix(self) -> &'static str {
        match self {
            TicketNoticeKind::Receipt => TICKET_NOTICE_RECEIPT,
            TicketNoticeKind::Progress => TICKET_NOTICE_PROGRESS,
            TicketNoticeKind::Waiting => TICKET_NOTICE_WAITING,
            TicketNoticeKind::Blocked => TICKET_NOTICE_BLOCKED,
            TicketNoticeKind::Failure => TICKET_NOTICE_FAILURE,
        }
    }

    pub fn from_text(text: &str) -> Option<Self> {
        let text = text.trim_start();
        [
            TicketNoticeKind::Receipt,
            TicketNoticeKind::Progress,
            TicketNoticeKind::Waiting,
            TicketNoticeKind::Blocked,
            TicketNoticeKind::Failure,
        ]
        .into_iter()
        .find(|kind| text.starts_with(kind.prefix()))
    }
}

/// The first line of a ticket notice, as the chat UI reads it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TicketNoticeHead<'a> {
    pub kind: TicketNoticeKind,
    pub ticket_id: &'a str,
    pub title: &'a str,
}

/// Read a ticket notice's head (`[Issue 回报] NIA-24 · 标题`). `None` for any
/// ordinary message.
pub fn ticket_notice_head(text: &str) -> Option<TicketNoticeHead<'_>> {
    let kind = TicketNoticeKind::from_text(text)?;
    let rest = text.trim_start().strip_prefix(kind.prefix())?.trim_start();
    let line = rest.lines().next().unwrap_or("").trim();
    let (ticket_id, title) = match line.split_once(" · ") {
        Some((id, title)) => (id.trim(), title.trim()),
        None => (line, ""),
    };
    if ticket_id.is_empty() {
        return None;
    }
    Some(TicketNoticeHead {
        kind,
        ticket_id,
        title,
    })
}

/// Whether `text` is a hidden ticket notice rather than a person's message.
pub fn is_ticket_notice(text: &str) -> bool {
    TicketNoticeKind::from_text(text).is_some()
}

/// How much evidence the Bot must have before a ticket may close as done.
/// Fixed when the ticket is opened, and read off the ledger forever.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TicketCompletionPolicy {
    /// The worker's own report of a finished result is enough.
    WorkerReport,
    /// A check — a test run, a build, a lint — must have passed.
    CommandPass,
    /// A person has to look at the result and accept it.
    HumanReview,
    /// A pull request must exist before the Bot may close the ticket.
    PullRequestCreated,
    VerifiedPullRequest,
    /// A pull request must be merged before the Bot may close the ticket.
    PullRequestMerged,
}

impl TicketCompletionPolicy {
    pub fn as_str(self) -> &'static str {
        match self {
            TicketCompletionPolicy::WorkerReport => "worker-report",
            TicketCompletionPolicy::CommandPass => "command-pass",
            TicketCompletionPolicy::HumanReview => "human-review",
            TicketCompletionPolicy::PullRequestCreated => "pull-request-created",
            TicketCompletionPolicy::VerifiedPullRequest => "verified-pull-request",
            TicketCompletionPolicy::PullRequestMerged => "pull-request-merged",
        }
    }

    pub fn from_str_lossy(value: &str) -> Option<Self> {
        match value {
            "worker-report" => Some(TicketCompletionPolicy::WorkerReport),
            "command-pass" => Some(TicketCompletionPolicy::CommandPass),
            "human-review" => Some(TicketCompletionPolicy::HumanReview),
            "pull-request-created" => Some(TicketCompletionPolicy::PullRequestCreated),
            "verified-pull-request" => Some(TicketCompletionPolicy::VerifiedPullRequest),
            "pull-request-merged" => Some(TicketCompletionPolicy::PullRequestMerged),
            _ => None,
        }
    }
}

impl Default for TicketCompletionPolicy {
    fn default() -> Self {
        TicketCompletionPolicy::WorkerReport
    }
}

/// What a waiting ticket is waiting for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum NeedKind {
    /// A question the worker asked that only a person can answer.
    Input,
    /// A permission request. A Bot may not approve these for a person.
    Approval,
    /// The Bot wants a person to look at something before it continues.
    /// Optional: not every ticket needs one.
    Review,
    /// Something failed repeatedly and needs a person to decide.
    Unblock,
    /// Waiting for an external system such as CI, a provider, or a timer.
    External,
}

impl Default for NeedKind {
    fn default() -> Self {
        Self::Input
    }
}

impl NeedKind {
    pub fn as_str(self) -> &'static str {
        match self {
            NeedKind::Input => "input",
            NeedKind::Approval => "approval",
            NeedKind::Review => "review",
            NeedKind::Unblock => "unblock",
            NeedKind::External => "external",
        }
    }

    pub fn from_str_lossy(value: &str) -> Option<Self> {
        match value {
            "input" => Some(NeedKind::Input),
            "approval" => Some(NeedKind::Approval),
            "review" => Some(NeedKind::Review),
            "unblock" => Some(NeedKind::Unblock),
            "external" => Some(NeedKind::External),
            _ => None,
        }
    }
}

/// Who owns a ticket's current gate. A session gate is the worker asking a
/// person something; a delivery gate comes from the completion policy and
/// evidence; a policy gate comes from retries, recovery or a manual stop.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum NeedSource {
    Session,
    Delivery,
    Policy,
}

impl Default for NeedSource {
    fn default() -> Self {
        NeedSource::Session
    }
}

impl NeedSource {
    pub fn as_str(self) -> &'static str {
        match self {
            NeedSource::Session => "session",
            NeedSource::Delivery => "delivery",
            NeedSource::Policy => "policy",
        }
    }

    pub fn from_str_lossy(value: &str) -> Option<Self> {
        match value {
            "session" => Some(NeedSource::Session),
            "delivery" => Some(NeedSource::Delivery),
            "policy" => Some(NeedSource::Policy),
            _ => None,
        }
    }
}

/// Why a ticket is waiting. A waiting ticket always carries a note: the
/// "what is it waiting for" line. The question and options are optional.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Need {
    pub kind: NeedKind,
    /// Who owns this gate (session input/approval, delivery review, policy).
    #[serde(default)]
    pub source: NeedSource,
    /// One line saying what it is waiting for.
    pub note: String,
    /// The question to put to the person.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub question: Option<String>,
    /// Suggested answers, when the question has a fixed set.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<String>,
    /// Who must act or whose system is being waited on.
    #[serde(default)]
    pub responsible: String,
    /// What event or condition wakes the ticket up again.
    #[serde(default)]
    pub wake_condition: String,
    /// Optional deadline. A missing deadline means the supervisor's patrol
    /// policy remains in force.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<DateTime<Utc>>,
}

/// The worktree a ticket's worker runs in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeRef {
    /// Absolute path of the worktree.
    pub path: String,
    /// The branch checked out there.
    pub branch: String,
}

/// A project a Bot may send tickets to. Always a Nia Space (a folder on a
/// device), never a raw path — the Space is the one source of truth.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectBinding {
    pub space_id: String,
    /// Local nickname. The Bot can name a project by alias in a request.
    pub alias: String,
    /// The branch tickets start from. Empty means "not chosen yet": the
    /// engine fills it with the repository's real default branch.
    #[serde(default)]
    pub base_branch: String,
    #[serde(default)]
    pub checkout: CheckoutMode,
    /// Free-form notes about the project: how to test it, how it ships.
    #[serde(default)]
    pub instructions: String,
}

/// Optional overrides. Old bots keep the full home agent and use its
/// harness/model with the provider's default effort for new tickets.
/// 原生前台的模型供应商。`OpenAiCompat` 覆盖 OpenRouter、DeepSeek 等
/// OpenAI 兼容端点；`Local` 用于本地 Ollama / llama.cpp 等免 key 端点。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum NativeProvider {
    Anthropic,
    OpenAi,
    OpenAiCompat,
    Local,
}

fn default_native_rounds() -> u8 {
    4
}

/// 驱动 Bot 主会话的运行时。缺省（`None`）走 `Harness`，旧 Bot 行为不变。
///
/// `Harness` 复用本机安装的编码代理（精简模式由 `slim_claude` 控制）；
/// `Native` 由引擎内的轻量 Agent Loop 直接调用模型 API。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum FrontDeskRuntime {
    /// 复用本地编码代理，可选精简前台模式。
    Harness,
    /// 原生前台：引擎自己跑 Agent Loop，直接调模型 API。
    Native {
        provider: NativeProvider,
        model: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        base_url: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reasoning: Option<ReasoningLevel>,
        /// 凭据槽位的名字，不是密钥本身；密钥存在本机 0600 存储里。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        credential: Option<String>,
        #[serde(default = "default_native_rounds")]
        max_rounds: u8,
    },
}

impl FrontDeskRuntime {
    pub fn is_native(&self) -> bool {
        matches!(self, FrontDeskRuntime::Native { .. })
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct BotRuntime {
    pub slim_claude: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<ReasoningLevel>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worker: Option<BotWorkerConfig>,
    /// 前台运行时；省略表示维持原行为（harness + slim_claude 开关）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frontdesk: Option<FrontDeskRuntime>,
}

impl BotRuntime {
    fn is_default(&self) -> bool {
        self == &Self::default()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotWorkerConfig {
    pub harness: HarnessId,
    /// Omit to use the worker provider default, even on the same harness.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<ReasoningLevel>,
}

/// A Bot's limits and permissions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotPolicy {
    #[serde(default, skip_serializing_if = "BotRuntime::is_default")]
    pub runtime: BotRuntime,
    #[serde(default, skip_serializing_if = "ReportPolicy::is_default")]
    pub report_policy: ReportPolicy,
    #[serde(default = "default_max_concurrent_tickets")]
    pub max_concurrent_tickets: u8,
    #[serde(default)]
    pub access: AccessMode,
    #[serde(default = "default_sandbox")]
    pub sandbox: SandboxLevel,
    /// Context usage (percent of the window, 1–100) at which the home chat
    /// shows the "start a fresh session" prompt. Manual: nothing rotates
    /// until the person clicks.
    #[serde(default = "default_context_rotate_percent")]
    pub context_rotate_percent: u8,
    /// Optional LLM heartbeat: periodic whole-board summary and suggestions.
    #[serde(default)]
    pub heartbeat: HeartbeatPolicy,
}

/// Default quiet window between progress reports for the same ticket.
pub const DEFAULT_PROGRESS_QUIET_MS: u64 = 90_000;
/// Default heartbeat interval (30 minutes).
pub const DEFAULT_HEARTBEAT_INTERVAL_MS: u64 = 30 * 60 * 1000;

/// Deterministic reporting policy for ticket events.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ReportPolicy {
    /// Quiet period between ordinary progress reports per ticket.
    pub progress_quiet_ms: u64,
    /// Wake the home chat once when a ticket completes.
    pub wake_on_done: bool,
    /// Wake the home chat when a worker fails.
    pub wake_on_failure: bool,
    /// Wake the home chat when a worker needs a person.
    pub wake_on_waiting: bool,
    /// Compatibility switch: true keeps ordinary progress out of the home
    /// wake path (board/log only); false allows progress per `progress_quiet_ms`.
    pub silent_progress: bool,
    /// Whether bound channels receive ordinary progress updates.
    pub notify_progress: bool,
    /// Whether bound channels receive delivery/terminal updates.
    pub notify_delivery: bool,
    /// Duplicate-event throttle window for the same ticket (milliseconds).
    pub merge_window_ms: u64,
}

impl ReportPolicy {
    fn is_default(&self) -> bool {
        self == &Self::default()
    }
}

impl Default for ReportPolicy {
    fn default() -> Self {
        ReportPolicy {
            progress_quiet_ms: DEFAULT_PROGRESS_QUIET_MS,
            wake_on_done: true,
            wake_on_failure: true,
            wake_on_waiting: true,
            silent_progress: true,
            notify_progress: false,
            notify_delivery: true,
            merge_window_ms: 800,
        }
    }
}

/// Optional model heartbeat configuration. Hard limits live on the engine;
/// `HEARTBEAT.md` only informs the prompt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct HeartbeatPolicy {
    /// Off by default so upgrades never spend tokens without consent.
    pub enabled: bool,
    /// Minimum time between two heartbeat turns.
    pub interval_ms: u64,
    /// Local hour the quiet window starts (inclusive, 0-23).
    pub quiet_start_hour: u8,
    /// Local hour the quiet window ends (exclusive, 0-24).
    pub quiet_end_hour: u8,
    /// Model calls allowed per rolling hour.
    pub max_runs_per_hour: u32,
    /// Daily token budget for heartbeat turns.
    pub daily_token_budget: u32,
    /// Delay after the person's last message in the home chat.
    pub min_interval_after_user_ms: u64,
    /// Maximum pending suggestions kept per Bot.
    pub max_suggestions: u8,
    /// Days a dismissed/accepted suggestion key is not proposed again.
    pub suggestion_dedupe_days: u32,
}

impl Default for HeartbeatPolicy {
    fn default() -> Self {
        HeartbeatPolicy {
            enabled: false,
            interval_ms: DEFAULT_HEARTBEAT_INTERVAL_MS,
            quiet_start_hour: 22,
            quiet_end_hour: 8,
            max_runs_per_hour: 4,
            daily_token_budget: 200_000,
            min_interval_after_user_ms: 300_000,
            max_suggestions: 3,
            suggestion_dedupe_days: 7,
        }
    }
}

/// One actionable next step proposed by a heartbeat turn.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SuggestionAction {
    /// `open_chat` | `retry_ticket` | `answer_need` | `view_pr` | `custom`.
    #[serde(default)]
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ticket_id: Option<String>,
    #[serde(default)]
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload: Option<serde_json::Value>,
}

/// One suggestion submitted by a heartbeat turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HeartbeatSuggestion {
    #[serde(default)]
    pub dedupe_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ticket_id: Option<String>,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub action: SuggestionAction,
}

/// Structured result a heartbeat turn submits via `bot_heartbeat_submit`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HeartbeatResult {
    #[serde(default)]
    pub silent: bool,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub suggestions: Vec<HeartbeatSuggestion>,
}

fn default_sandbox() -> SandboxLevel {
    SandboxLevel::WorkspaceWrite
}

fn default_max_concurrent_tickets() -> u8 {
    DEFAULT_MAX_CONCURRENT_TICKETS
}

impl Default for BotPolicy {
    fn default() -> Self {
        BotPolicy {
            runtime: BotRuntime::default(),
            max_concurrent_tickets: DEFAULT_MAX_CONCURRENT_TICKETS,
            access: AccessMode::default(),
            sandbox: SandboxLevel::WorkspaceWrite,
            context_rotate_percent: DEFAULT_CONTEXT_ROTATE_PERCENT,
            report_policy: ReportPolicy::default(),
            heartbeat: HeartbeatPolicy::default(),
        }
    }
}

/// A Bot: one folder of files, one ledger row, one home chat.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Bot {
    /// `bot_<ulid>`.
    pub id: String,
    pub name: String,
    /// Data-directory slug: the Bot's folder name under `bots/`.
    pub folder: String,
    pub harness: HarnessId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// The Bot's own chat — the one a person talks to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub home_chat_id: Option<String>,
    #[serde(default)]
    pub policy: BotPolicy,
    #[serde(default)]
    pub projects: Vec<ProjectBinding>,
    /// The Bot stops claiming queued tickets while paused. Running workers
    /// are untouched.
    #[serde(default)]
    pub paused: bool,
    /// Its avatar: `None` = the default, `preset:<id>` = a built-in animated
    /// avatar shipped with the app, `data:image/...;base64,...` = a picture
    /// the person picked. Optional so bots written before avatars read as
    /// the default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar: Option<String>,
    /// The device this Bot belongs to. `None` on the device that owns it;
    /// the id of the source device when read back from the synced registry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_id: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl Bot {
    pub fn home_config(&self) -> ChatConfig {
        ChatConfig {
            harness: self.harness,
            model: self.model.clone(),
            reasoning: self.policy.runtime.reasoning,
            model_options: Default::default(),
            sandbox: self.policy.sandbox,
            access: self.policy.access,
            plan: false,
        }
    }

    pub fn worker_config(&self) -> ChatConfig {
        let mut config = self.home_config();
        // Never propagate a low foreground reasoning budget to a ticket.
        config.reasoning = None;
        if let Some(worker) = &self.policy.runtime.worker {
            config.harness = worker.harness;
            config.model = worker
                .model
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned);
            config.reasoning = worker.reasoning;
        }
        config
    }
}

/// The short form the Bots list and the board show.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotSummary {
    pub id: String,
    pub name: String,
    pub folder: String,
    pub harness: HarnessId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// First line of `SOUL.md` — what this Bot is for, at a glance.
    #[serde(default)]
    pub soul_summary: String,
    /// Its main chat, where talking to the Bot happens (none: not made yet).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub home_chat_id: Option<String>,
    /// Dedicated Channel conversation (Feishu etc.), separate history from
    /// the main chat but the same folder/memory. None until created.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel_chat_id: Option<String>,
    pub project_count: usize,
    pub running_tickets: usize,
    pub todo_tickets: usize,
    pub paused: bool,
    /// Avatar (see [`Bot::avatar`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar: Option<String>,
    /// Source device for a Bot synced from another device; `None` = local.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_id: Option<String>,
    /// A local file holding a custom (`data:`) avatar, materialized on this
    /// device for the UI to show (not synced; derived from `avatar`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar_file: Option<String>,
    /// Context-usage percentage at which the home chat offers to rotate
    /// (see [`BotPolicy::context_rotate_percent`]).
    #[serde(default = "default_context_rotate_percent")]
    pub context_rotate_percent: u8,
}

/// What a ticket's worker left behind when it finished: the auditable record
/// the Bot checks `done_means` against. Every field defaults, so an empty or
/// missing record reads as "no result yet".
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct TicketResult {
    /// One paragraph: what was done and whether it worked.
    #[serde(default)]
    pub summary: String,
    /// Files the worker touched.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changed_files: Vec<String>,
    /// Where the work happened (an absolute worktree path).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<String>,
    /// The branch the work landed on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// Commands that were run.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub commands: Vec<String>,
    /// Checks that ran and passed — test suites, lints, builds.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub checks: Vec<String>,
    /// Artifacts produced.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub artifacts: Vec<String>,
    /// The commit SHA, when the work was committed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    /// A pull request URL or number, when one was opened.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pull_request: Option<String>,
    /// Whether the associated CI checks passed.
    #[serde(default)]
    pub ci_passed: bool,
    /// Whether the associated pull request was merged.
    #[serde(default)]
    pub merged: bool,
    /// True when a person instructed the Bot to close a verified ticket by
    /// hand instead of waiting for the engine's independent acceptance. A
    /// manual confirmation is auditable evidence of who said so, never proof
    /// that CI passed or that the PR was merged.
    #[serde(default)]
    pub manual_confirmation: bool,
    /// The user's instruction that authorized closing the ticket by hand.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_instruction: Option<String>,
}

/// The trimmed pull request URL when it is a real pull-request link: an
/// `http(s)` URL whose path names a numeric PR (`/pull/<n>`,
/// `/-/merge_requests/<n>`, `/pull-requests/<n>`) under a real host and
/// repository. Placeholder links — `https://github.com/example/repo/pull/7`,
/// reserved `example.*`/`.invalid` hosts, or URLs without owner/repo — return
/// `None` so they never surface on a ticket or count as delivery evidence.
pub fn real_pull_request_url(raw: &str) -> Option<String> {
    let url = raw.trim();
    if url.is_empty() {
        return None;
    }
    let (scheme, rest) = url.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return None;
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    let host = authority
        .split(':')
        .next()
        .unwrap_or("")
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if host.is_empty() || !host.contains('.') {
        return None;
    }
    if matches!(host.as_str(), "localhost" | "127.0.0.1" | "0.0.0.0") {
        return None;
    }
    const RESERVED_SUFFIXES: [&str; 4] = [".invalid", ".test", ".example", ".localhost"];
    if RESERVED_SUFFIXES.iter().any(|suffix| host.ends_with(suffix)) {
        return None;
    }
    const RESERVED_HOSTS: [&str; 4] = [
        "example.com",
        "example.org",
        "example.net",
        "example.invalid",
    ];
    if RESERVED_HOSTS.contains(&host.as_str()) {
        return None;
    }
    let path = &rest[authority.len()..];
    let path = path.split(['?', '#']).next().unwrap_or("");
    let parts: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
    let mut marker = None;
    for index in 0..parts.len().saturating_sub(1) {
        let number = parts[index + 1];
        if matches!(parts[index], "pull" | "merge_requests" | "pull-requests")
            && !number.is_empty()
            && number.chars().all(|ch| ch.is_ascii_digit())
            && number.parse::<u64>().is_ok_and(|number| number > 0)
        {
            marker = Some(index);
            break;
        }
    }
    let marker = marker?;
    // GitHub/Bitbucket: /<owner>/<repo>/pull/<n>; GitLab:
    // /<group>/<project>/-/merge_requests/<n>.
    let repo_index = if marker > 0 && parts[marker - 1] == "-" {
        marker.checked_sub(2)?
    } else {
        marker.checked_sub(1)?
    };
    let owner_index = repo_index.checked_sub(1)?;
    let owner = parts[owner_index].to_ascii_lowercase();
    let repo = parts[repo_index].to_ascii_lowercase();
    const PLACEHOLDER_OWNERS: [&str; 9] = [
        "example",
        "example-org",
        "owner",
        "placeholder",
        "your-name",
        "your-org",
        "your-username",
        "yourname",
        "username",
    ];
    const PLACEHOLDER_REPOS: [&str; 5] = [
        "example",
        "your-repo",
        "your_repo",
        "placeholder",
        "repository",
    ];
    if PLACEHOLDER_OWNERS.contains(&owner.as_str())
        || PLACEHOLDER_REPOS.contains(&repo.as_str())
        || (repo == "repo" && PLACEHOLDER_OWNERS.contains(&owner.as_str()))
    {
        return None;
    }
    Some(url.to_owned())
}

impl TicketResult {
    /// Drop placeholder pull request links and never let one carry `merged`
    /// or `ciPassed` as evidence. A manual confirmation likewise never claims
    /// CI passed or the PR was merged, and only a manual confirmation may
    /// carry the user's instruction.
    pub fn sanitized(&self) -> Self {
        let mut out = self.clone();
        if let Some(raw) = out.pull_request.as_deref() {
            match real_pull_request_url(raw) {
                Some(url) => out.pull_request = Some(url),
                None => {
                    out.pull_request = None;
                    out.merged = false;
                    out.ci_passed = false;
                }
            }
        }
        if out.manual_confirmation {
            out.merged = false;
            out.ci_passed = false;
            out.user_instruction = out
                .user_instruction
                .map(|words| words.trim().to_string())
                .filter(|words| !words.is_empty());
        } else {
            out.user_instruction = None;
        }
        out
    }

    /// Whether the result names a real pull request link.
    pub fn has_real_pull_request(&self) -> bool {
        self.pull_request
            .as_deref()
            .is_some_and(|url| real_pull_request_url(url).is_some())
    }

    /// True when there is nothing to audit: no summary, no files, no commands,
    /// no checks, no artifacts, no commit, no pull request.
    pub fn is_empty(&self) -> bool {
        self.summary.trim().is_empty()
            && self.changed_files.is_empty()
            && self.worktree.is_none()
            && self.branch.is_none()
            && self.commands.is_empty()
            && self.checks.is_empty()
            && self.artifacts.is_empty()
            && self.commit.is_none()
            && self.pull_request.is_none()
            && !self.ci_passed
            && !self.merged
            && !self.manual_confirmation
            && self.user_instruction.is_none()
    }
}

/// A ticket: one unit of work a Bot handed to a worker.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Ticket {
    /// `NIA-<number>`.
    pub id: String,
    pub bot_id: String,
    pub number: u32,
    pub title: String,
    /// A semantic English kebab-case slug the Bot supplied when it opened the
    /// ticket, naming the work itself (`limit-bot-reply-length`). Empty when
    /// the Bot gave none; the worker's branch then falls back to a slug of the
    /// title. The engine cleans it and prefixes `NIA-<number>-`, so the Bot
    /// should leave out the `NIA-` prefix and any `nia/` namespace.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub branch_slug: String,
    /// What to do, in the Bot's words.
    #[serde(default)]
    pub brief: String,
    /// What "finished" means. Written when the ticket is opened, and the yard
    /// stick the Bot checks the result against.
    #[serde(default)]
    pub done_means: String,
    /// The person's original words, as the Bot received them.
    #[serde(default)]
    pub request: String,
    pub status: TicketStatus,
    /// Control-plane stage; `status` is derived from this plus session facts.
    #[serde(default)]
    pub control_stage: ControlStage,
    /// Applied worker-journal cursor for the session binder.
    #[serde(default)]
    pub last_seq: u64,
    /// Bumped whenever a new result is recorded; used to spot stale reviews.
    #[serde(default)]
    pub result_revision: u64,
    #[serde(default)]
    pub goal_revision: u64,
    #[serde(default)]
    pub control_revision: u64,
    /// Set when a person manually stopped the worker; blocks auto retry.
    #[serde(default)]
    pub paused: bool,
    /// The previous review gate is kept as stale while a new worker turn
    /// runs; persisted so repeated projections do not lose it.
    #[serde(default)]
    pub review_pending: bool,
    /// Set while the ticket is waiting. `None` otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub need: Option<Need>,
    /// The project and base branch, fixed when the ticket was opened.
    pub project: ProjectBinding,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_chat_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<WorktreeRef>,
    /// How many times the ticket has been dispatched.
    #[serde(default)]
    pub attempt: u8,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closed_at: Option<DateTime<Utc>>,
    /// The auditable record of what the worker did. `None` until a worker (or
    /// a person) leaves one; `done` is refused while it is `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<TicketResult>,
    /// How much evidence closing needs, fixed when the ticket was opened.
    #[serde(default)]
    pub completion_policy: TicketCompletionPolicy,
    /// Put away by a person: hidden from the open board and the sidebar,
    /// still in the ledger. Archiving never changes the status.
    #[serde(default)]
    pub archived: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum OutcomeAutomation {
    Observe,
    RepairConflicts,
    RepairChecks,
    RepairBlockers,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OutcomeGrant {
    pub bot_id: String,
    pub space_id: String,
    pub repository: String,
    pub base_branch: String,
    pub mode: OutcomeAutomation,
    pub revision: u64,
    pub expires_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", rename_all_fields = "camelCase")]
pub enum OutcomeControl {
    Pause,
    Resume,
    Cancel,
    Reopen,
    AmendGoal { brief: String, done_means: String },
    ResolveAction { attempt_key: String, note: String },
}

/// Live worker-session facts shown alongside a ticket.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerView {
    pub chat_id: String,
    /// False when the chat no longer exists in the workspace.
    pub present: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_status: Option<SessionStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub indicator: Option<ChatIndicator>,
    #[serde(default)]
    pub turn_in_flight: bool,
    #[serde(default)]
    pub background_work: bool,
    #[serde(default)]
    pub queued_input: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_activity_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_step: Option<String>,
}

/// The unified derived view the board, RPC and Bot read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TicketView {
    pub ticket: Ticket,
    /// Derived main status (`todo` / `running` / `waiting` / `done` / `cancelled`).
    pub status: TicketStatus,
    pub control_stage: ControlStage,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub need: Option<Need>,
    /// A previous review gate was superseded because the worker is running again.
    #[serde(default)]
    pub review_pending: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker: Option<WorkerView>,
    #[serde(default)]
    pub result_revision: u64,
    /// Optional outcome-oriented display for the verified-delivery pilot.
    /// Older clients ignore it; absence preserves the old reading.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<TicketOutcomeView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TicketOutcomeView {
    pub kind: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_step: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence: Option<TicketEvidenceView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TicketEvidenceView {
    pub source: String,
    pub freshness: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
}

/// Where a background task is in its life.
///
/// A background task is not a ticket: it has no project board card, no
/// worker lease and no completion policy. It is a single chat the Bot starts
/// on its own and reports back when it ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BotTaskStatus {
    Running,
    Done,
    Failed,
    Cancelled,
}

impl BotTaskStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            BotTaskStatus::Running => "running",
            BotTaskStatus::Done => "done",
            BotTaskStatus::Failed => "failed",
            BotTaskStatus::Cancelled => "cancelled",
        }
    }

    pub fn from_str_lossy(value: &str) -> Option<Self> {
        match value {
            "running" => Some(BotTaskStatus::Running),
            "done" => Some(BotTaskStatus::Done),
            "failed" => Some(BotTaskStatus::Failed),
            "cancelled" => Some(BotTaskStatus::Cancelled),
            _ => None,
        }
    }

    pub fn is_running(self) -> bool {
        self == BotTaskStatus::Running
    }

    pub fn is_closed(self) -> bool {
        !self.is_running()
    }
}

/// A Bot's background task (a subagent-like long task that is not a ticket).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotTask {
    /// `bg-<number>`.
    pub id: String,
    pub bot_id: String,
    pub number: u32,
    pub title: String,
    /// The standalone instruction the background agent was given.
    #[serde(default)]
    pub prompt: String,
    /// The person's original words that asked for it.
    #[serde(default)]
    pub request: String,
    /// Project alias when the task was given a project folder to work in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    pub status: BotTaskStatus,
    /// The chat the background agent runs in, so the person can open it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_id: Option<String>,
    /// The agent's final conclusion once it finished.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<DateTime<Utc>>,
}

/// The short form the background-tasks tab and the Bot board show.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotTaskSummary {
    pub id: String,
    pub bot_id: String,
    pub number: u32,
    pub title: String,
    pub status: BotTaskStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_id: Option<String>,
    /// A short excerpt of the result (or the failure reason).
    #[serde(default)]
    pub result_summary: String,
    pub updated_at: DateTime<Utc>,
}

/// One entry of a ticket's audit trail. Who moved the ticket where, and when.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TicketEvent {
    pub id: i64,
    pub ticket_id: String,
    pub at: DateTime<Utc>,
    /// `created` | `status` | `note` | `dispatched` | `artifact`.
    pub kind: String,
    /// `owner` | `bot` | `worker` | `auto`.
    pub actor: String,
    /// Free-form JSON payload.
    #[serde(default)]
    pub data: serde_json::Value,
}

/// A ticket as the board shows it: enough to place a card in a column.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TicketSummary {
    pub id: String,
    pub bot_id: String,
    pub number: u32,
    pub title: String,
    pub status: TicketStatus,
    pub alias: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub need_kind: Option<NeedKind>,
    /// What a waiting ticket is waiting on, in the person's words. Present
    /// even when there is no worker chat to open (a ticket that never got
    /// dispatched still says why it is stuck).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub need_note: Option<String>,
    /// The pull request the ticket's worker opened, when one is recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pull_request: Option<String>,
    /// The worker chat running it, while one is (the sidebar groups it
    /// under its Bot).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_chat_id: Option<String>,
    /// Put away by a person (see [`Ticket::archived`]).
    #[serde(default)]
    pub archived: bool,
    pub updated_at: DateTime<Utc>,
    /// Source device for a ticket synced from another device; `None` = this
    /// device's own ledger. A synced ticket's ledger and worker live on that
    /// device: edits here go there by naming it (`targetDeviceId`) and the
    /// result comes back through this mirror row.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_id: Option<String>,
}

/// An item in the inbox: something waiting on a person.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InboxItem {
    pub ticket_id: String,
    pub bot_id: String,
    pub bot_name: String,
    pub number: u32,
    pub title: String,
    pub need: Need,
    pub updated_at: DateTime<Utc>,
}

/// When a scheduled task runs, in this device's local time — or, for a
/// webhook task, whatever inbound HTTP request triggers it.
///
/// The engine computes the next run from the spec every time, so an edited
/// task can never keep a stale slot. Webhook tasks have no slot at all.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ScheduleSpec {
    /// Every N minutes (1 minute to 7 days).
    #[serde(rename_all = "camelCase")]
    Interval { every_minutes: u32 },
    /// At a local clock time (`"HH:MM"`). `days` are 0 = Monday … 6 = Sunday;
    /// empty means every day.
    #[serde(rename_all = "camelCase")]
    Daily {
        time: String,
        #[serde(default)]
        days: Vec<u8>,
    },
    /// Once, at an absolute instant. After it fires the task stays saved but
    /// has no next slot.
    #[serde(rename_all = "camelCase")]
    Once { run_at: DateTime<Utc> },
    /// On an inbound HTTP request to the engine's webhook listener.
    #[serde(rename_all = "camelCase")]
    Webhook {
        /// Opaque URL-safe token identifying this task's endpoint. Empty on
        /// the way in from the form; the ledger assigns one on save.
        #[serde(default)]
        endpoint_token: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        signature: Option<WebhookSignature>,
        /// Reject requests whose timestamp is older than this many minutes.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_delivery_age_minutes: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        dedupe: Option<WebhookDedupe>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        filters: Vec<WebhookFilter>,
    },
}

/// How an inbound webhook request is authenticated: an HMAC-SHA256 of the raw
/// body, sent in `header` as `<prefix><hex|base64 digest>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebhookSignature {
    pub header: String,
    #[serde(default)]
    pub prefix: String,
    pub encoding: WebhookSignatureEncoding,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum WebhookSignatureEncoding {
    #[default]
    Hex,
    Base64,
}

/// Duplicate and burst control for webhook deliveries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct WebhookDedupe {
    /// A path into the request whose value acts as an idempotency key: the
    /// same key runs only once within 7 days.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replay_key: Option<String>,
    /// A path into the request whose value groups deliveries: burst
    /// deliveries sharing a key run once, with the latest payload, when the
    /// window from the first delivery closes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coalesce_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coalesce_window_seconds: Option<u32>,
}

/// A single predicate a webhook request must satisfy before it runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebhookFilter {
    /// `body.a.b`, `headers.x-name` or `query.name`.
    pub path: String,
    pub op: WebhookFilterOp,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<WebhookFilterValue>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WebhookFilterOp {
    Equals,
    NotEquals,
    StartsWith,
    #[serde(rename = "in")]
    In,
    Exists,
}

/// A filter's operand: one string, or a list for `in`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum WebhookFilterValue {
    One(String),
    Many(Vec<String>),
}

/// A task's webhook endpoint, as the UI shows it. The secret itself never
/// leaves the ledger; `has_secret` only says one is stored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduledTaskWebhook {
    pub path: String,
    pub url: String,
    #[serde(default)]
    pub has_secret: bool,
}

/// What happens to the chat a task runs in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ScheduledThreadMode {
    /// A brand-new thread on every run.
    #[default]
    NewThread,
    /// One thread, continuing the same conversation on every run.
    Continue,
    /// One thread, but a fresh agent session (no remembered context) each run.
    FreshSession,
}

impl ScheduledThreadMode {
    pub fn as_str(self) -> &'static str {
        match self {
            ScheduledThreadMode::NewThread => "new_thread",
            ScheduledThreadMode::Continue => "continue",
            ScheduledThreadMode::FreshSession => "fresh_session",
        }
    }

    pub fn from_str_lossy(value: &str) -> Self {
        match value {
            "continue" => ScheduledThreadMode::Continue,
            "fresh_session" => ScheduledThreadMode::FreshSession,
            _ => ScheduledThreadMode::NewThread,
        }
    }
}

/// Where a task's runs check out the project before working.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ScheduledWorkspace {
    /// Work directly in the project checkout.
    #[default]
    Root,
    /// Work in a checkout that already exists on disk.
    #[serde(rename_all = "camelCase")]
    ExistingWorktree { worktree_path: String },
    /// Cut a new git worktree for every run, based on `base_ref` (empty means
    /// the repository's default branch).
    #[serde(rename_all = "camelCase")]
    Worktree {
        #[serde(default)]
        base_ref: String,
        #[serde(default = "default_start_from_origin")]
        start_from_origin: bool,
    },
}

fn default_start_from_origin() -> bool {
    true
}

/// The harness + model a task's runs use. `None` on a task keeps the
/// engine's default harness in the project folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduledModelSelection {
    pub harness: HarnessId,
    pub model: String,
}

/// The shortest interval accepted: one minute (cron's granularity).
pub const MIN_SCHEDULE_INTERVAL_MINUTES: u32 = 1;
/// The longest interval accepted: seven days.
pub const MAX_SCHEDULE_INTERVAL_MINUTES: u32 = 7 * 24 * 60;
/// Bounds for how stale a webhook delivery's timestamp may be.
pub const MIN_WEBHOOK_AGE_MINUTES: u32 = 1;
pub const MAX_WEBHOOK_AGE_MINUTES: u32 = 1440;
/// Bounds for the coalesce window, in seconds.
pub const MIN_COALESCE_WINDOW_SECONDS: u32 = 10;
pub const MAX_COALESCE_WINDOW_SECONDS: u32 = 3600;
/// Default coalesce window when a coalesce key is given without one.
pub const DEFAULT_COALESCE_WINDOW_SECONDS: u32 = 120;
/// At most this many filters on one webhook task.
pub const MAX_WEBHOOK_FILTERS: usize = 16;
/// How long a replay key blocks duplicates.
pub const WEBHOOK_REPLAY_WINDOW_SECONDS: i64 = 7 * 24 * 60 * 60;
/// Default header carrying a delivery timestamp.
pub const WEBHOOK_TIMESTAMP_HEADER: &str = "x-webhook-timestamp";

fn parse_clock_time(value: &str) -> Option<(u32, u32)> {
    let (hour, minute) = value.trim().split_once(':')?;
    if hour.is_empty() || hour.len() > 2 || minute.len() != 2 {
        return None;
    }
    if !hour.bytes().all(|b| b.is_ascii_digit()) || !minute.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let hour: u32 = hour.parse().ok()?;
    let minute: u32 = minute.parse().ok()?;
    (hour < 24 && minute < 60).then_some((hour, minute))
}

/// Whether `path` names a value in the request for a dedupe key:
/// `request`, or `body`/`headers`/`query` followed by dot-separated,
/// non-empty segments.
pub fn valid_webhook_key_path(path: &str) -> bool {
    let path = path.trim();
    if path == "request" {
        return true;
    }
    let mut parts = path.split('.');
    let Some(root) = parts.next() else {
        return false;
    };
    if !matches!(root, "body" | "headers" | "query") {
        return false;
    }
    let mut any = false;
    for segment in parts {
        if segment.trim().is_empty() || segment.contains(|c: char| c.is_whitespace()) {
            return false;
        }
        any = true;
    }
    any
}

/// Whether `path` is a valid filter target: `body`, `headers` or `query`,
/// optionally followed by `.anything`.
pub fn valid_webhook_filter_path(path: &str) -> bool {
    ["body", "headers", "query"]
        .iter()
        .any(|root| path == *root || path.starts_with(&format!("{root}.")))
}

fn valid_endpoint_token(token: &str) -> bool {
    !token.is_empty()
        && token.len() <= 64
        && token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

impl ScheduleSpec {
    /// Whether the spec is well-formed; the message is shown to the person.
    pub fn validate(&self) -> Result<(), String> {
        match self {
            ScheduleSpec::Interval { every_minutes } => {
                if !(MIN_SCHEDULE_INTERVAL_MINUTES..=MAX_SCHEDULE_INTERVAL_MINUTES)
                    .contains(every_minutes)
                {
                    return Err(format!(
                        "间隔需在 {MIN_SCHEDULE_INTERVAL_MINUTES} 分钟到 {} 天之间",
                        MAX_SCHEDULE_INTERVAL_MINUTES / (24 * 60)
                    ));
                }
                Ok(())
            }
            ScheduleSpec::Daily { time, days } => {
                if parse_clock_time(time).is_none() {
                    return Err(format!("时间格式应为 HH:MM，收到 {time:?}"));
                }
                if days.iter().any(|day| *day > 6) {
                    return Err("星期只能是 0（周一）到 6（周日）".into());
                }
                Ok(())
            }
            ScheduleSpec::Once { .. } => Ok(()),
            ScheduleSpec::Webhook {
                endpoint_token,
                signature,
                max_delivery_age_minutes,
                dedupe,
                filters,
            } => {
                if !valid_endpoint_token(endpoint_token) {
                    return Err("webhook 端点标识无效".into());
                }
                if let Some(signature) = signature
                    && signature.header.trim().is_empty()
                {
                    return Err("签名校验需要填写请求头名称".into());
                }
                if let Some(age) = max_delivery_age_minutes
                    && !(MIN_WEBHOOK_AGE_MINUTES..=MAX_WEBHOOK_AGE_MINUTES).contains(age)
                {
                    return Err(format!(
                        "请求有效期需在 {MIN_WEBHOOK_AGE_MINUTES} 到 {MAX_WEBHOOK_AGE_MINUTES} 分钟之间"
                    ));
                }
                if let Some(dedupe) = dedupe {
                    for (label, key) in [
                        ("去重 key", &dedupe.replay_key),
                        ("合并 key", &dedupe.coalesce_key),
                    ] {
                        if let Some(key) = key
                            && !key.trim().is_empty()
                            && !valid_webhook_key_path(key)
                        {
                            return Err(format!(
                                "{label} 路径无效，应为 request 或 body.x / headers.x / query.x"
                            ));
                        }
                    }
                    if let Some(window) = dedupe.coalesce_window_seconds
                        && !(MIN_COALESCE_WINDOW_SECONDS..=MAX_COALESCE_WINDOW_SECONDS)
                            .contains(&window)
                    {
                        return Err(format!(
                            "合并窗口需在 {MIN_COALESCE_WINDOW_SECONDS} 到 {MAX_COALESCE_WINDOW_SECONDS} 秒之间"
                        ));
                    }
                }
                if filters.len() > MAX_WEBHOOK_FILTERS {
                    return Err(format!("过滤条件最多 {MAX_WEBHOOK_FILTERS} 条"));
                }
                for filter in filters {
                    if !valid_webhook_filter_path(&filter.path) {
                        return Err(format!(
                            "过滤路径无效：{}，应为 body.x / headers.x / query.x",
                            filter.path
                        ));
                    }
                    match filter.op {
                        WebhookFilterOp::In => {
                            if !matches!(filter.value, Some(WebhookFilterValue::Many(_))) {
                                return Err("in 过滤条件需要一个值列表".into());
                            }
                        }
                        WebhookFilterOp::Exists => {}
                        _ => {
                            if !matches!(filter.value, Some(WebhookFilterValue::One(_))) {
                                return Err("过滤条件需要填写比较值".into());
                            }
                        }
                    }
                }
                Ok(())
            }
        }
    }

    /// The first run strictly after `from`. Webhook tasks have no slot.
    ///
    /// Intervals count elapsed time from `from` (so DST changes don't shift
    /// them); daily runs resolve a local wall-clock time afresh each day (so
    /// a repeated fall-back hour is never picked twice).
    pub fn next_after(&self, from: DateTime<Utc>) -> Option<DateTime<Utc>> {
        match self {
            ScheduleSpec::Interval { every_minutes } => {
                let minutes = (*every_minutes).clamp(
                    MIN_SCHEDULE_INTERVAL_MINUTES,
                    MAX_SCHEDULE_INTERVAL_MINUTES,
                );
                Some(from + chrono::Duration::minutes(i64::from(minutes)))
            }
            ScheduleSpec::Daily { time, days } => {
                use chrono::{Local, TimeZone};
                let (hour, minute) = parse_clock_time(time)?;
                let local_from = from.with_timezone(&Local);
                for offset in 0..=8 {
                    let date = (local_from + chrono::Duration::days(offset)).date_naive();
                    if !days.is_empty() {
                        use chrono::Datelike;
                        let weekday = date.weekday().num_days_from_monday() as u8;
                        if !days.contains(&weekday) {
                            continue;
                        }
                    }
                    let naive = date.and_hms_opt(hour, minute, 0)?;
                    let Some(candidate) = Local.from_local_datetime(&naive).earliest() else {
                        continue;
                    };
                    let candidate = candidate.with_timezone(&Utc);
                    if candidate > from {
                        return Some(candidate);
                    }
                }
                None
            }
            ScheduleSpec::Once { run_at } => (*run_at > from).then_some(*run_at),
            ScheduleSpec::Webhook { .. } => None,
        }
    }
}

/// The status of one scheduled task run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ScheduledRunStatus {
    Running,
    Ok,
    Failed,
    Cancelled,
}

impl ScheduledRunStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            ScheduledRunStatus::Running => "running",
            ScheduledRunStatus::Ok => "ok",
            ScheduledRunStatus::Failed => "failed",
            ScheduledRunStatus::Cancelled => "cancelled",
        }
    }

    pub fn from_str_lossy(value: &str) -> Option<Self> {
        match value {
            "running" => Some(ScheduledRunStatus::Running),
            "ok" => Some(ScheduledRunStatus::Ok),
            "failed" => Some(ScheduledRunStatus::Failed),
            "cancelled" => Some(ScheduledRunStatus::Cancelled),
            _ => None,
        }
    }

    pub fn is_running(self) -> bool {
        self == ScheduledRunStatus::Running
    }
}

/// A user-defined scheduled task: a natural-language instruction run by an
/// agent on a schedule, optionally bound to one project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduledTask {
    pub id: String,
    pub name: String,
    /// The instruction the agent receives; plain natural language (with
    /// `{{body.x}}`-style placeholders on webhook tasks).
    #[serde(default)]
    pub prompt: String,
    /// The project (Nia Space) the runs work in. `None` runs without a project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_space_id: Option<String>,
    /// Snapshot of the project's display name and folder when last saved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_path: Option<String>,
    /// The device the runs execute on; `None` / the local device means here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_name: Option<String>,
    /// Whether runs open a new thread, continue one, or reuse it with a
    /// fresh agent session.
    #[serde(default)]
    pub thread_mode: ScheduledThreadMode,
    /// The thread reused by Continue / FreshSession modes, once a run exists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_id: Option<String>,
    /// Where the project is checked out for each run.
    #[serde(default)]
    pub workspace: ScheduledWorkspace,
    /// Harness + model for the runs; `None` keeps the engine default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<ScheduledModelSelection>,
    pub schedule: ScheduleSpec,
    /// The webhook endpoint as shown to the user (webhook tasks only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub webhook: Option<ScheduledTaskWebhook>,
    pub enabled: bool,
    /// When the next scheduled run is due; `None` while disabled or for
    /// webhook tasks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_run_at: Option<DateTime<Utc>>,
    /// The most recent run's start, status and result excerpt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run_status: Option<ScheduledRunStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run_summary: Option<String>,
    #[serde(default)]
    pub run_count: u32,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// One execution of a scheduled task, kept in history.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduledTaskRun {
    pub id: String,
    pub task_id: String,
    /// `"schedule"` for a due run, `"manual"` for "run now".
    pub trigger: String,
    pub status: ScheduledRunStatus,
    /// The dedicated agent chat the run executed in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_id: Option<String>,
    /// The slot the run was due for (scheduled runs only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scheduled_for: Option<DateTime<Utc>>,
    /// The agent's final answer, once it finished.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    /// Why it failed, if it did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub started_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<DateTime<Utc>>,
}


// ---------------------------------------------------------------------------
// Interactive questions (NIA-104): a Bot asks the person to choose.
// ---------------------------------------------------------------------------

/// The notice prefix a Bot's question is persisted under in the chat doc.
/// It is an ordinary assistant text row; older clients read the readable
/// lines that follow, new clients parse the structured marker into a card.
pub const QUESTION_NOTICE_PREFIX: &str = "[提问]";
/// The machine payload marker line (`<!--nia-question:{...}-->`).
pub const QUESTION_MARKER_PREFIX: &str = "<!--nia-question:";
pub const QUESTION_MARKER_SUFFIX: &str = "-->";
/// A custom ("其他") answer is sent to the Bot as this prefix + the typed
/// words, so the card can tell a custom pick from a typed reply.
pub const QUESTION_CUSTOM_PREFIX: &str = "其他：";
/// A question needs two or three mutually exclusive options.
pub const QUESTION_MIN_OPTIONS: usize = 2;
pub const QUESTION_MAX_OPTIONS: usize = 3;

/// One option of a Bot's question. `effect` states exactly what choosing
/// it authorizes; the card shows it under the label and the Bot is told the
/// tap authorizes that action and nothing beyond it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AskQuestionOption {
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effect: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// A structured question a Bot asks the person in its chat.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AskQuestion {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header: Option<String>,
    pub question: String,
    pub options: Vec<AskQuestionOption>,
    #[serde(default)]
    pub multi_select: bool,
    #[serde(default)]
    pub allow_custom: bool,
}

fn clipped(value: &str, max_chars: usize) -> String {
    let value = value.trim();
    if value.chars().count() <= max_chars {
        return value.to_owned();
    }
    let mut out: String = value.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// Mint a fresh question id (`q-<millis>-<seq>`), unique per process.
pub fn next_question_id() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let seq = NEXT.fetch_add(1, Ordering::Relaxed);
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis())
        .unwrap_or(0);
    format!("q-{millis:x}-{seq}")
}

impl AskQuestion {
    /// Build and validate a question from the `bot_ask_question` tool args:
    /// `{ question, options: [{ label, effect?, description? }], header?,
    /// multiSelect?, allowCustom? }`. Option ids are minted in order.
    pub fn from_tool_args(id: impl Into<String>, args: &serde_json::Value) -> Result<Self, String> {
        let question = args
            .get("question")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .ok_or_else(|| "question 不能为空：写清需要用户决定的问题".to_string())?;
        let raw_options = args
            .get("options")
            .and_then(serde_json::Value::as_array)
            .ok_or_else(|| "options 必填：给 2~3 个互斥选项".to_string())?;
        if raw_options.len() < QUESTION_MIN_OPTIONS || raw_options.len() > QUESTION_MAX_OPTIONS {
            return Err(format!(
                "options 需要 {QUESTION_MIN_OPTIONS}~{QUESTION_MAX_OPTIONS} 个互斥选项（现在 {} 个）",
                raw_options.len()
            ));
        }
        let mut options: Vec<AskQuestionOption> = Vec::new();
        for (ix, raw) in raw_options.iter().enumerate() {
            let label = raw
                .get("label")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .ok_or_else(|| format!("options[{ix}] 缺少 label"))?;
            let label = clipped(label, 60);
            if options.iter().any(|option| option.label == label) {
                return Err(format!("options 的 label 不能重复：{label}"));
            }
            let text = |key: &str, max: usize| {
                raw.get(key)
                    .and_then(serde_json::Value::as_str)
                    .map(str::trim)
                    .filter(|text| !text.is_empty())
                    .map(|text| clipped(text, max))
            };
            options.push(AskQuestionOption {
                id: format!("opt-{}", ix + 1),
                label,
                effect: text("effect", 200),
                description: text("description", 200),
            });
        }
        Ok(Self {
            id: id.into(),
            header: args
                .get("header")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .map(|text| clipped(text, 40)),
            question: clipped(question, 600),
            options,
            multi_select: args.get("multiSelect").and_then(serde_json::Value::as_bool).unwrap_or(false),
            allow_custom: args.get("allowCustom").and_then(serde_json::Value::as_bool).unwrap_or(false),
        })
    }

    /// The assistant text row persisted into the chat doc: readable lines
    /// for people (and old clients) first, then the machine marker the
    /// workbench parses into a clickable card.
    pub fn render_notice(&self) -> String {
        let mut out = String::new();
        out.push_str(QUESTION_NOTICE_PREFIX);
        out.push(' ');
        out.push_str(&self.question);
        out.push('\n');
        for (ix, option) in self.options.iter().enumerate() {
            out.push_str(&format!("{}. {}", ix + 1, option.label));
            let detail = option
                .effect
                .as_deref()
                .or(option.description.as_deref())
                .filter(|text| !text.is_empty());
            if let Some(detail) = detail {
                out.push_str(" — ");
                out.push_str(detail);
            }
            out.push('\n');
        }
        if self.multi_select {
            out.push_str("可多选\n");
        }
        if self.allow_custom {
            out.push_str("可选「其他」自定义回答\n");
        }
        let payload = serde_json::to_string(self).unwrap_or_else(|_| "{}".into());
        out.push_str(QUESTION_MARKER_PREFIX);
        out.push_str(&payload);
        out.push_str(QUESTION_MARKER_SUFFIX);
        out
    }

    /// Parse a question notice back out of a chat message; `None` for any
    /// other text or a malformed payload.
    pub fn parse_notice(text: &str) -> Option<Self> {
        if !text.trim_start().starts_with(QUESTION_NOTICE_PREFIX) {
            return None;
        }
        let start = text.find(QUESTION_MARKER_PREFIX)? + QUESTION_MARKER_PREFIX.len();
        let end = text[start..].find(QUESTION_MARKER_SUFFIX)? + start;
        serde_json::from_str(&text[start..end]).ok()
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schedule_spec_serializes_as_tagged_camel_case() {
        let interval = ScheduleSpec::Interval { every_minutes: 30 };
        assert_eq!(
            serde_json::to_value(&interval).unwrap(),
            serde_json::json!({ "kind": "interval", "everyMinutes": 30 })
        );
        let daily: ScheduleSpec =
            serde_json::from_str(r#"{"kind":"daily","time":"09:30","days":[0,2,4]}"#).unwrap();
        assert_eq!(
            daily,
            ScheduleSpec::Daily { time: "09:30".into(), days: vec![0, 2, 4] }
        );
        assert!(interval.validate().is_ok());
        assert!(daily.validate().is_ok());
        assert!(ScheduleSpec::Interval { every_minutes: 0 }.validate().is_err());
        assert!(ScheduleSpec::Daily { time: "25:00".into(), days: vec![] }.validate().is_err());
        assert!(ScheduleSpec::Daily { time: "09:00".into(), days: vec![7] }.validate().is_err());
        let once: ScheduleSpec =
            serde_json::from_str(r#"{"kind":"once","runAt":"2026-12-31T09:00:00Z"}"#).unwrap();
        assert!(matches!(once, ScheduleSpec::Once { .. }));
        assert!(once.validate().is_ok());
        assert!(once.next_after(DateTime::parse_from_rfc3339("2026-12-31T08:00:00Z").unwrap().with_timezone(&Utc)).is_some());
        assert!(once.next_after(DateTime::parse_from_rfc3339("2026-12-31T10:00:00Z").unwrap().with_timezone(&Utc)).is_none());
        let webhook: ScheduleSpec = serde_json::from_str(
            r#"{"kind":"webhook","endpointToken":"tok_1","signature":{"header":"X-Sig","prefix":"sha256=","encoding":"hex"},"maxDeliveryAgeMinutes":5,"dedupe":{"replayKey":"body.id","coalesceKey":"query.k","coalesceWindowSeconds":30},"filters":[{"path":"body.action","op":"equals","value":"opened"}]}"#,
        )
        .unwrap();
        assert!(webhook.validate().is_ok());
        assert!(webhook.next_after(Utc::now()).is_none());
        let bad_webhook: ScheduleSpec = serde_json::from_str(
            r#"{"kind":"webhook","endpointToken":"tok_1","filters":[{"path":"headers.X","op":"equals","value":"1"}],"maxDeliveryAgeMinutes":0}"#,
        )
        .unwrap();
        assert!(bad_webhook.validate().is_err());
    }

    #[test]
    fn scheduled_task_new_fields_round_trip_with_defaults() {
        let old: ScheduledTask = serde_json::from_str(
            r#"{"id":"st_1","name":"n","schedule":{"kind":"interval","everyMinutes":5},"enabled":true,"createdAt":"2026-12-31T00:00:00Z","updatedAt":"2026-12-31T00:00:00Z"}"#,
        )
        .unwrap();
        assert_eq!(old.thread_mode, ScheduledThreadMode::NewThread);
        assert_eq!(old.workspace, ScheduledWorkspace::Root);
        assert!(old.model.is_none());
        assert!(old.webhook.is_none());
        let ws: ScheduledWorkspace = serde_json::from_str(
            r#"{"kind":"worktree","baseRef":"main","startFromOrigin":false}"#,
        )
        .unwrap();
        assert_eq!(
            ws,
            ScheduledWorkspace::Worktree { base_ref: "main".into(), start_from_origin: false }
        );
        let ws: ScheduledWorkspace = serde_json::from_str(r#"{"kind":"worktree"}"#).unwrap();
        assert!(matches!(ws, ScheduledWorkspace::Worktree { ref base_ref, start_from_origin: true } if base_ref.is_empty()));
        let ws: ScheduledWorkspace = serde_json::from_str(
            r#"{"kind":"existingWorktree","worktreePath":"/tmp/wt"}"#,
        )
        .unwrap();
        assert!(matches!(ws, ScheduledWorkspace::ExistingWorktree { .. }));
        assert_eq!(ScheduledThreadMode::FreshSession.as_str(), "fresh_session");
        assert_eq!(
            ScheduledThreadMode::from_str_lossy("continue"),
            ScheduledThreadMode::Continue
        );
    }

    #[test]
    fn interval_runs_count_elapsed_time() {
        let from = DateTime::parse_from_rfc3339("2026-12-31T01:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let next = ScheduleSpec::Interval { every_minutes: 90 }.next_after(from).unwrap();
        assert_eq!(next, from + chrono::Duration::minutes(90));
    }

    #[test]
    fn daily_runs_resolve_the_next_local_wall_time() {
        use chrono::{Datelike, Local, TimeZone};
        let today = Local::now().date_naive();
        let noon = Local
            .from_local_datetime(&today.and_hms_opt(12, 0, 0).unwrap())
            .earliest()
            .unwrap()
            .with_timezone(&Utc);
        let daily = ScheduleSpec::Daily { time: "13:15".into(), days: vec![] };
        let next = daily.next_after(noon).unwrap();
        let local = next.with_timezone(&Local);
        assert_eq!(chrono::Timelike::hour(&local), 13);
        assert_eq!(chrono::Timelike::minute(&local), 15);
        assert!(next > noon);
        // After 13:15 today, the next run is tomorrow's 13:15.
        let later = daily.next_after(next).unwrap();
        assert_eq!(chrono::Timelike::hour(&later.with_timezone(&Local)), 13);
        assert!(later > next);
        // A weekday list skips days not listed.
        let tomorrow = (today + chrono::Duration::days(1))
            .weekday()
            .num_days_from_monday() as u8;
        let only_tomorrow = ScheduleSpec::Daily { time: "13:15".into(), days: vec![tomorrow] };
        let next = only_tomorrow.next_after(noon).unwrap();
        assert_eq!(next.with_timezone(&Local).date_naive(), today + chrono::Duration::days(1));
    }

    #[test]
    fn ticket_status_round_trips_through_its_wire_spelling() {
        for status in [
            TicketStatus::Todo,
            TicketStatus::Running,
            TicketStatus::Waiting,
            TicketStatus::Done,
            TicketStatus::Cancelled,
        ] {
            assert_eq!(TicketStatus::from_str_lossy(status.as_str()), Some(status));
        }
        assert_eq!(TicketStatus::from_str_lossy("nonsense"), None);
    }

    #[test]
    fn only_running_tickets_hold_a_concurrency_slot() {
        assert!(TicketStatus::Running.is_running());
        assert!(!TicketStatus::Todo.is_running());
        assert!(!TicketStatus::Waiting.is_running());
        assert!(TicketStatus::Done.is_closed());
        assert!(TicketStatus::Cancelled.is_closed());
        assert!(!TicketStatus::Todo.is_closed());
    }

    #[test]
    fn bot_uses_camel_case_fields() {
        let bot = Bot {
            id: "bot_1".into(),
            name: "代码管家".into(),
            folder: "code-steward".into(),
            harness: HarnessId::ClaudeCode,
            model: None,
            home_chat_id: Some("chat_1".into()),
            policy: BotPolicy::default(),
            projects: vec![ProjectBinding {
                space_id: "space_1".into(),
                alias: "nia".into(),
                base_branch: "main".into(),
                checkout: CheckoutMode::Worktree,
                instructions: String::new(),
            }],
            paused: false,
            avatar: None,
            device_id: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        };
        let value = serde_json::to_value(&bot).unwrap();
        assert_eq!(value["homeChatId"], "chat_1");
        assert_eq!(value["createdAt"].is_string(), true);
        assert_eq!(value["projects"][0]["baseBranch"], "main");
        assert_eq!(value["projects"][0]["checkout"], "worktree");
        assert_eq!(value["policy"]["maxConcurrentTickets"], 5);
    }

    #[test]
    fn old_runtime_json_without_frontdesk_keeps_harness_default() {
        let runtime: BotRuntime = serde_json::from_str("{\"slimClaude\":true}").unwrap();
        assert!(runtime.slim_claude);
        assert!(runtime.frontdesk.is_none());
        let value = serde_json::to_value(&runtime).unwrap();
        assert!(value.get("frontdesk").is_none());
    }

    #[test]
    fn native_frontdesk_round_trips_and_uses_camel_case() {
        let runtime = BotRuntime {
            frontdesk: Some(FrontDeskRuntime::Native {
                provider: NativeProvider::OpenAiCompat,
                model: "gpt-fast".into(),
                base_url: Some("https://example.test/v1".into()),
                reasoning: Some(ReasoningLevel::Low),
                credential: Some("frontdesk".into()),
                max_rounds: 4,
            }),
            ..Default::default()
        };
        let value = serde_json::to_value(&runtime).unwrap();
        assert_eq!(value["frontdesk"]["kind"], "native");
        assert_eq!(value["frontdesk"]["provider"], "openAiCompat");
        assert_eq!(value["frontdesk"]["model"], "gpt-fast");
        assert_eq!(value["frontdesk"]["baseUrl"], "https://example.test/v1");
        assert_eq!(value["frontdesk"]["maxRounds"], 4);
        let back: BotRuntime = serde_json::from_value(value).unwrap();
        assert_eq!(back, runtime);
        assert!(back.frontdesk.as_ref().unwrap().is_native());

        let harness: FrontDeskRuntime = serde_json::from_str("{\"kind\":\"harness\"}").unwrap();
        assert!(!harness.is_native());
    }

    #[test]
    fn native_frontdesk_defaults_max_rounds_to_four() {
        let runtime: FrontDeskRuntime =
            serde_json::from_str("{\"kind\":\"native\",\"provider\":\"anthropic\",\"model\":\"claude-fast\"}")
                .unwrap();
        match runtime {
            FrontDeskRuntime::Native { max_rounds, base_url, .. } => {
                assert_eq!(max_rounds, 4);
                assert!(base_url.is_none());
            }
            _ => panic!("expected native"),
        }
    }

    #[test]
    fn need_kind_uses_kebab_case() {
        assert_eq!(
            serde_json::to_string(&NeedKind::Unblock).unwrap(),
            "\"unblock\""
        );
        assert_eq!(
            serde_json::to_string(&NeedKind::Approval).unwrap(),
            "\"approval\""
        );
    }

    #[test]
    fn completion_policy_round_trips_through_its_wire_spelling() {
        for policy in [
            TicketCompletionPolicy::WorkerReport,
            TicketCompletionPolicy::CommandPass,
            TicketCompletionPolicy::HumanReview,
        ] {
            assert_eq!(
                TicketCompletionPolicy::from_str_lossy(policy.as_str()),
                Some(policy)
            );
        }
        assert_eq!(TicketCompletionPolicy::from_str_lossy("nonsense"), None);
    }

    #[test]
    fn ticket_notices_parse_their_head() {
        let head = ticket_notice_head("[Issue 回报] NIA-24 · 修复 · 登录\n详情").unwrap();
        assert_eq!(head.kind, TicketNoticeKind::Receipt);
        assert_eq!(head.ticket_id, "NIA-24");
        assert_eq!(head.title, "修复 · 登录");
        for (prefix, kind) in [
            (TICKET_NOTICE_RECEIPT, TicketNoticeKind::Receipt),
            (TICKET_NOTICE_PROGRESS, TicketNoticeKind::Progress),
            (TICKET_NOTICE_WAITING, TicketNoticeKind::Waiting),
            (TICKET_NOTICE_BLOCKED, TicketNoticeKind::Blocked),
            (TICKET_NOTICE_FAILURE, TicketNoticeKind::Failure),
        ] {
            let sample = format!("{prefix} NIA-49 · 等口径");
            assert!(is_ticket_notice(&sample));
            assert_eq!(ticket_notice_head(&sample).unwrap().kind, kind);
        }
        assert!(is_ticket_notice("  [Issue 失败] NIA-3 · 失败"));
        assert!(!is_ticket_notice("你好，[Issue 回报] NIA-1"));
        assert_eq!(ticket_notice_head("普通用户消息"), None);
        assert_eq!(ticket_notice_head("[Issue 回报] "), None);
    }

    #[test]
    fn an_empty_result_reads_as_all_defaults() {
        let result: TicketResult = serde_json::from_str("{}").unwrap();
        assert!(result.is_empty());
        assert_eq!(result.summary, "");
        assert!(result.changed_files.is_empty());
        assert!(result.worktree.is_none());
        assert!(result.pull_request.is_none());
        assert!(!TicketResult {
            summary: "did".into(),
            ..TicketResult::default()
        }
        .is_empty());
    }

    #[test]
    fn placeholder_pull_request_links_are_not_real() {
        for placeholder in [
            "https://github.com/example/repo/pull/7",
            "https://EXAMPLE.com/owner/repo/pull/7",
            "https://example.com/a/b/pull/7",
            "https://example.invalid/nia/pull/1",
            "https://example/pr/1",
            "https://github.com/your-org/your-repo/pull/7",
            "https://github.com/owner/repo/pull/7",
            "https://github.com/example/repo/pull/abc",
            "https://github.com/example/repo/pull/0",
            "https://github.com/example/repo/issues/7",
            "https://github.com/example/repo/pull/7",
            "git@github.com:blankPen/Nia.git",
            "  ",
        ] {
            assert_eq!(real_pull_request_url(placeholder), None, "{placeholder}");
        }
        for real in [
            "https://github.com/blankPen/Nia/pull/190",
            "  https://github.com/blankPen/Nia/pull/191  ",
            "https://gitlab.com/group/proj/-/merge_requests/42",
            "https://bitbucket.org/team/app/pull-requests/12",
            "http://github.com/a/b/pull/3",
        ] {
            let got = real_pull_request_url(real).expect(real);
            assert_eq!(got, real.trim());
        }
    }

    #[test]
    fn sanitized_result_drops_placeholder_pr_and_its_flags() {
        let placeholder = TicketResult {
            summary: "done".into(),
            pull_request: Some("https://github.com/example/repo/pull/7".into()),
            merged: true,
            ci_passed: true,
            ..TicketResult::default()
        }
        .sanitized();
        assert_eq!(placeholder.pull_request, None);
        assert!(!placeholder.merged);
        assert!(!placeholder.ci_passed);
        assert!(!placeholder.has_real_pull_request());

        let real = TicketResult {
            summary: "done".into(),
            pull_request: Some(" https://github.com/blankPen/Nia/pull/190 ".into()),
            merged: true,
            ci_passed: true,
            ..TicketResult::default()
        }
        .sanitized();
        assert_eq!(
            real.pull_request.as_deref(),
            Some("https://github.com/blankPen/Nia/pull/190")
        );
        assert!(real.merged);
        assert!(real.ci_passed);
        assert!(real.has_real_pull_request());
    }

    #[test]
    fn ask_question_round_trips_through_the_notice() {
        let args = serde_json::json!({
            "header": "合并确认",
            "question": "PR #231 检查全过，要合并吗？",
            "options": [
                { "label": "合并 PR", "effect": "把 PR #231 合入 main，仅此一步" },
                { "label": "先不合并", "description": "保持 PR 打开" }
            ],
            "multiSelect": false,
            "allowCustom": true
        });
        let q = AskQuestion::from_tool_args("q-1", &args).unwrap();
        assert_eq!(q.options[0].id, "opt-1");
        assert_eq!(q.options[1].id, "opt-2");
        assert_eq!(q.options[0].effect.as_deref(), Some("把 PR #231 合入 main，仅此一步"));
        assert!(q.allow_custom);
        let notice = q.render_notice();
        assert!(notice.starts_with("[提问] PR #231 检查全过，要合并吗？"));
        assert!(notice.contains("1. 合并 PR — 把 PR #231 合入 main，仅此一步"));
        assert!(notice.contains("可选「其他」自定义回答"));
        assert_eq!(AskQuestion::parse_notice(&notice), Some(q));
        assert_eq!(AskQuestion::parse_notice("普通消息"), None);
    }

    #[test]
    fn ask_question_needs_two_to_three_unique_options() {
        let one = serde_json::json!({ "question": "Q?", "options": [{ "label": "A" }] });
        assert!(AskQuestion::from_tool_args("q", &one).unwrap_err().contains("2~3"));
        let four = serde_json::json!({ "question": "Q?", "options": [
            { "label": "A" }, { "label": "B" }, { "label": "C" }, { "label": "D" }
        ] });
        assert!(AskQuestion::from_tool_args("q", &four).unwrap_err().contains("2~3"));
        let dup = serde_json::json!({ "question": "Q?", "options": [
            { "label": "A" }, { "label": " A " }
        ] });
        assert!(AskQuestion::from_tool_args("q", &dup).unwrap_err().contains("不能重复"));
        let empty = serde_json::json!({ "question": "  ", "options": [{ "label": "A" }, { "label": "B" }] });
        assert!(AskQuestion::from_tool_args("q", &empty).unwrap_err().contains("question"));
        let blank_option = serde_json::json!({ "question": "Q?", "options": [{ "label": "A" }, { "label": " " }] });
        assert!(AskQuestion::from_tool_args("q", &blank_option).unwrap_err().contains("label"));
    }
}
