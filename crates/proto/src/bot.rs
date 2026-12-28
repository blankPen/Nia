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
            TicketCompletionPolicy::PullRequestMerged => "pull-request-merged",
        }
    }

    pub fn from_str_lossy(value: &str) -> Option<Self> {
        match value {
            "worker-report" => Some(TicketCompletionPolicy::WorkerReport),
            "command-pass" => Some(TicketCompletionPolicy::CommandPass),
            "human-review" => Some(TicketCompletionPolicy::HumanReview),
            "pull-request-created" => Some(TicketCompletionPolicy::PullRequestCreated),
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
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct BotRuntime {
    pub slim_claude: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<ReasoningLevel>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worker: Option<BotWorkerConfig>,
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
    /// How ticket events are reported to the home chat and bound channels.
    #[serde(default)]
    pub report: ReportPolicy,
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
            report: ReportPolicy::default(),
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
}

impl TicketResult {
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
    /// The worker chat running it, while one is (the sidebar groups it
    /// under its Bot).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_chat_id: Option<String>,
    /// Put away by a person (see [`Ticket::archived`]).
    #[serde(default)]
    pub archived: bool,
    pub updated_at: DateTime<Utc>,
    /// Source device for a ticket synced from another device; `None` = this
    /// device's own ledger. A synced ticket is read-only here: its ledger
    /// and worker live on the device that owns the Bot.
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
