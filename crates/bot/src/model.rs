//! The Bot model.
//!
//! The wire types live in `nia-proto` (`nia_proto::bot`) — the UI and the
//! engine both read them, so they are the shared truth. This module re-exports
//! them and adds the few types that are internal to the engine: the draft a
//! ticket starts life as, and what resolving a ticket's project produced.

pub use nia_proto::bot::{
    Bot, BotPolicy, BotSummary, CheckoutMode, InboxItem, Need, NeedKind, ProjectBinding, Ticket,
    TicketCompletionPolicy, TicketEvent, TicketResult, TicketStatus, TicketSummary, WorktreeRef,
    DEFAULT_MAX_CONCURRENT_TICKETS, DEFAULT_MAX_OPEN_TICKETS, MAX_CONCURRENT_TICKETS_LIMIT,
};

use chrono::{DateTime, Utc};

/// A ticket before it has a project: what the Bot asked for, before the
/// engine decided which repository it lands in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TicketDraft {
    /// The title the Bot gave the ticket.
    pub title: String,
    /// The longer description: what to do.
    pub brief: String,
    /// What "done" means for this ticket, written down at creation so the
    /// Bot can judge the result against it later.
    pub done_means: String,
    /// The person's original words, kept verbatim.
    pub request: String,
    /// The project the Bot named, if it named one (an alias or a space id).
    pub project: Option<String>,
    /// The branch the Bot asked for, if it asked for one.
    pub branch: Option<String>,
}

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

impl NewTicket {
    /// A short summary of the request, for the board and the inbox.
    pub fn summary_line(&self) -> String {
        let mut line = self.title.clone();
        if !self.done_means.is_empty() {
            line.push_str(" · 验收：");
            line.push_str(&self.done_means);
        }
        line
    }
}

/// When a Bot was created and last touched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timestamps {
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_ticket_summarizes_its_acceptance_criteria() {
        let ticket = NewTicket {
            bot_id: "bot_1".into(),
            title: "把登录超时改成 30 秒".into(),
            branch_slug: String::new(),
            brief: String::new(),
            done_means: "scripts/dev.sh affected 通过".into(),
            request: "把 nia 的登录超时改成 30 秒".into(),
            project: ProjectBinding {
                space_id: "space_1".into(),
                alias: "nia".into(),
                base_branch: "main".into(),
                checkout: CheckoutMode::Worktree,
                instructions: String::new(),
                max_concurrent: None,
            },
            requester: None,
            completion_policy: TicketCompletionPolicy::WorkerReport,
        };
        let line = ticket.summary_line();
        assert!(line.starts_with("把登录超时改成 30 秒"));
        assert!(line.contains("scripts/dev.sh affected 通过"));
    }
}
