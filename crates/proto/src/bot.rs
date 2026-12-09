//! Bot and ticket wire types shared by the engine, the MCP tools and the UI.
//!
//! A Bot is one folder of files (`SOUL.md`, `MEMORY.md`, `memory/`) plus one
//! row in the ledger plus one home chat. Tickets are the unit of work a Bot
//! hands out; each one gets its own worktree and its own worker chat.
//!
//! Nothing here is synced across devices in phase 1 — the ledger is local.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::{AccessMode, HarnessId, SandboxLevel};

/// Default number of tickets a Bot may run at once.
pub const DEFAULT_MAX_CONCURRENT_TICKETS: u8 = 5;
/// Default number of unfinished tickets a Bot may hold.
pub const DEFAULT_MAX_OPEN_TICKETS: u8 = 20;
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
}

impl NeedKind {
    pub fn as_str(self) -> &'static str {
        match self {
            NeedKind::Input => "input",
            NeedKind::Approval => "approval",
            NeedKind::Review => "review",
            NeedKind::Unblock => "unblock",
        }
    }

    pub fn from_str_lossy(value: &str) -> Option<Self> {
        match value {
            "input" => Some(NeedKind::Input),
            "approval" => Some(NeedKind::Approval),
            "review" => Some(NeedKind::Review),
            "unblock" => Some(NeedKind::Unblock),
            _ => None,
        }
    }
}

/// Why a ticket is waiting. A waiting ticket always carries a note: the
/// "what is it waiting for" line. The question and options are optional.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Need {
    pub kind: NeedKind,
    /// One line saying what it is waiting for.
    pub note: String,
    /// The question to put to the person.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub question: Option<String>,
    /// Suggested answers, when the question has a fixed set.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<String>,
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
    #[serde(default = "default_base_branch")]
    pub base_branch: String,
    #[serde(default)]
    pub checkout: CheckoutMode,
    /// Free-form notes about the project: how to test it, how it ships.
    #[serde(default)]
    pub instructions: String,
    /// Per-project concurrency cap. `None` means the Bot's global cap.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_concurrent: Option<u8>,
}

fn default_base_branch() -> String {
    "main".to_string()
}

/// A Bot's limits and permissions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotPolicy {
    #[serde(default = "default_max_concurrent_tickets")]
    pub max_concurrent_tickets: u8,
    #[serde(default = "default_max_open_tickets")]
    pub max_open_tickets: u8,
    #[serde(default)]
    pub access: AccessMode,
    #[serde(default = "default_sandbox")]
    pub sandbox: SandboxLevel,
}

fn default_sandbox() -> SandboxLevel {
    SandboxLevel::WorkspaceWrite
}

fn default_max_concurrent_tickets() -> u8 {
    DEFAULT_MAX_CONCURRENT_TICKETS
}

fn default_max_open_tickets() -> u8 {
    DEFAULT_MAX_OPEN_TICKETS
}

impl Default for BotPolicy {
    fn default() -> Self {
        BotPolicy {
            max_concurrent_tickets: DEFAULT_MAX_CONCURRENT_TICKETS,
            max_open_tickets: DEFAULT_MAX_OPEN_TICKETS,
            access: AccessMode::default(),
            sandbox: SandboxLevel::WorkspaceWrite,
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
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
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
}

/// A ticket: one unit of work a Bot handed to a worker.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Ticket {
    /// `tk-<number>`.
    pub id: String,
    pub bot_id: String,
    pub number: u32,
    pub title: String,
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
    pub updated_at: DateTime<Utc>,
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
                max_concurrent: None,
            }],
            paused: false,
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
}
