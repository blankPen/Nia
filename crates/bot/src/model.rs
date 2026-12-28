//! The Bot model.
//!
//! The wire types live in `nia-proto` (`nia_proto::bot`) — the UI and the
//! engine both read them, so they are the shared truth. This module re-exports
//! This module re-exports them and adds the internal types the engine needs.

pub use nia_proto::bot::{
    Bot, BotPolicy, BotSummary, BotTask, BotTaskStatus, BotTaskSummary, CheckoutMode, InboxItem,
    Need, NeedKind, ProjectBinding, Ticket, TicketCompletionPolicy, TicketEvent, TicketResult,
    TicketStatus, TicketSummary, WorktreeRef, DEFAULT_MAX_CONCURRENT_TICKETS,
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
