//! The Bot model.
//!
//! The wire types live in `nia-proto` (`nia_proto::bot`) — the UI and the
//! engine both read them, so they are the shared truth. This module re-exports
//! them and adds the internal types the engine needs.

pub use nia_proto::bot::{
    Bot, BotPolicy, BotSummary, BotTask, BotTaskStatus, BotTaskSummary, CheckoutMode,
    ControlStage, HeartbeatPolicy, HeartbeatResult, HeartbeatSuggestion, InboxItem, Need, NeedKind,
    NeedSource, ProjectBinding, ReportPolicy, SuggestionAction, Ticket, TicketCompletionPolicy,
    TicketEvent, TicketResult, TicketStatus, TicketSummary, TicketView, WorkerView, WorktreeRef,
    DEFAULT_HEARTBEAT_INTERVAL_MS, DEFAULT_MAX_CONCURRENT_TICKETS, DEFAULT_PROGRESS_QUIET_MS,
    MAX_CONCURRENT_TICKETS_LIMIT,
};

use chrono::{DateTime, Utc};

/// A ticket the Bot opened, ready to be stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewTicket {
    pub bot_id: String,
    pub title: String,
    /// The semantic English branch slug the Bot supplied, cleaned by the
    /// engine before it becomes the branch leaf. Empty means "make one from
    /// the title".
    pub branch_slug: String,
    pub brief: String,
    pub done_means: String,
    pub request: String,
    pub project: ProjectBinding,
    pub requester: Option<String>,
    /// How much evidence closing needs; fixed when the ticket is opened.
    pub completion_policy: TicketCompletionPolicy,
}

/// A rebuildable view of a worker session. It is derived from session events,
/// so a restart can reconstruct it instead of trusting a mutable status file.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerSnapshot {
    pub ticket_id: String,
    pub worker_chat_id: String,
    pub session_status: String,
    pub last_activity_at: Option<DateTime<Utc>>,
    pub summary: Option<String>,
    pub waiting: Option<Need>,
    pub changed_files: Vec<String>,
    pub commands: Vec<String>,
    pub checks: Vec<String>,
    pub result: Option<TicketResult>,
    pub pull_request: Option<String>,
    pub worktree: Option<String>,
    pub branch: Option<String>,
    /// A previous Review gate was superseded by a new worker turn.
    #[serde(default)]
    pub review_pending: bool,
}

/// A persisted heartbeat suggestion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredSuggestion {
    pub id: String,
    pub bot_id: String,
    pub ticket_id: Option<String>,
    pub title: String,
    pub reason: String,
    pub action: SuggestionAction,
    pub dedupe_key: String,
    /// `pending` | `accepted` | `dismissed` | `expired`.
    pub status: String,
    pub created_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
}

/// Durable retry bookkeeping for a `verified-pull-request` ticket whose PR
/// cannot be checked right now (a transient GitHub failure, or a PR/CI state
/// that has not settled yet). It survives engine restarts and is the source
/// of truth for the bounded retry streak and the escalated gate.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VerifyRetryState {
    pub ticket_id: String,
    pub goal_revision: u64,
    /// Consecutive retryable probe results since the last concrete outcome.
    pub streak: u32,
    /// True once automatic retrying stopped and the ticket waits for a person.
    pub escalated: bool,
    pub last_reason: String,
    pub last_detail: String,
    pub next_retry_at: Option<DateTime<Utc>>,
    pub escalated_at: Option<DateTime<Utc>>,
}

/// One retryable probe result to persist: the new retry state, the ticket's
/// wait note, and the audit event, written in one transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifyRetryUpdate {
    pub goal_revision: u64,
    pub streak: u32,
    pub escalated: bool,
    pub reason: String,
    pub detail: String,
    pub next_retry_at: Option<DateTime<Utc>>,
    /// `retrying` | `escalated` | `patrol-recheck-failed`.
    pub event_outcome: String,
    pub note: String,
    pub decision_needed: bool,
    pub responsible: String,
    pub wake_condition: String,
}

/// One recorded heartbeat turn, for budgets and diagnostics.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeartbeatRun {
    pub id: i64,
    pub bot_id: String,
    pub trigger: String,
    pub fingerprint: String,
    pub silent: bool,
    pub summary: String,
    pub suggestions_json: String,
    pub sent: bool,
    pub tokens: u32,
    pub created_at: DateTime<Utc>,
}

/// A background task the Bot is starting, ready to be stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewBotTask {
    pub bot_id: String,
    pub title: String,
    /// The standalone instruction for the background agent.
    pub prompt: String,
    /// The person's original words.
    pub request: String,
    /// Project alias, when one was chosen.
    pub project: Option<String>,
    /// Project space id, when one was chosen.
    pub space_id: Option<String>,
    /// Working folder the background agent starts in.
    pub cwd: String,
    /// The chat the background agent runs in.
    pub chat_id: String,
}
