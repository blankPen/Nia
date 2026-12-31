//! The Bot ledger (`bots.sqlite3`).
//!
//! One file per profile store root, next to the other profile data. It holds
//! what needs asking rather than reading: which Bots exist, which projects
//! they may touch, the tickets they opened and the trail of what happened to
//! each. The persona and memory stay in files — this ledger only indexes them.
//!
//! Every write is a transaction. The ledger is the audit trail, so a partial
//! write is worse than none.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use chrono::{DateTime, TimeZone, Utc};
use nia_proto::agent::{AccessMode, HarnessId, SandboxLevel};
use nia_proto::bot::{
    Bot, BotPolicy, BotTask, BotTaskStatus, BotTaskSummary, CheckoutMode, ControlStage,
    HeartbeatPolicy, InboxItem, Need, NeedKind, NeedSource, ProjectBinding, ReportPolicy,
    SuggestionAction, Ticket, TicketCompletionPolicy, TicketEvent, TicketResult, TicketStatus,
    TicketSummary, WorktreeRef,
};
use rusqlite::{Connection, OptionalExtension, params};

use crate::model::{NewBotTask, NewTicket, VerifyRetryState, VerifyRetryUpdate};
use crate::state::TransitionError;

mod outcome;
pub use outcome::{MergeReviewClaim, MergeReviewRecord, TriageClaim};

mod notices;
pub use notices::{ChannelHealth, VerifiedNotice};
mod scheduled;
pub use scheduled::{NewScheduledRun, NewScheduledTask, ScheduledTaskPatch};
mod migrations;
mod ticket_state;
use ticket_state::require_current_state;

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    /// (The driver's words, kept as text: which SQLite this crate uses is its
    /// own business, not the caller's.)
    #[error("the Bot ledger is unavailable: {0}")]
    Sql(String),
    #[error("could not create the Bot ledger at {path}: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("there is no ticket {0}")]
    NoSuchTicket(String),
    #[error("{0}")]
    Invalid(String),
    #[error("Bot worker capacity is temporarily unavailable")]
    DispatchAtCapacity,
}

pub type Result<T> = std::result::Result<T, StoreError>;

impl From<rusqlite::Error> for StoreError {
    fn from(error: rusqlite::Error) -> Self {
        StoreError::Sql(error.to_string())
    }
}

// ---- dispatch leases ------------------------------------------------------

/// The attempt was claimed; no worker exists yet.
pub const DISPATCH_CLAIMED: &str = "claimed";
/// The attempt has a worker; its lease is being renewed.
pub const DISPATCH_DISPATCHED: &str = "dispatched";
/// The worker finished.
pub const DISPATCH_FINISHED: &str = "finished";
/// The dispatch failed and the ticket went back to the queue.
pub const DISPATCH_FAILED: &str = "failed";
/// The worker is gone; the lease is not renewed any more.
pub const DISPATCH_LOST: &str = "lost";
/// The attempt was given up (recovered, or the ticket moved on).
pub const DISPATCH_RELEASED: &str = "released";

/// A worktree a dispatch made, still in use.
pub const WORKTREE_ACTIVE: &str = "active";
/// A worktree nobody owns any more; it can be cleaned.
pub const WORKTREE_PENDING_CLEANUP: &str = "pending_cleanup";
/// A worktree that was cleaned.
pub const WORKTREE_CLEANED: &str = "cleaned";

/// The substance of one ask: title, brief and acceptance folded into a
/// comparison key. A home turn's verbatim `request` is the same user message
/// for every ticket that turn opens, so it cannot tell two distinct asks
/// apart. Tickets in the same turn are the same ticket only when this key
/// matches; a retry that sends the same ask still matches.
pub fn ticket_intent(title: &str, brief: &str, done_means: &str) -> String {
    fn fold(text: &str) -> String {
        text.split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase()
    }
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    for part in [title, brief, done_means] {
        hasher.update(fold(part).as_bytes());
        hasher.update([0u8]);
    }
    let digest = hasher.finalize();
    digest.iter().take(16).map(|b| format!("{b:02x}")).collect()
}

fn new_ticket_intent(new: &NewTicket) -> String {
    ticket_intent(&new.title, &new.brief, &new.done_means)
}

fn ticket_row_intent(ticket: &Ticket) -> String {
    ticket_intent(&ticket.title, &ticket.brief, &ticket.done_means)
}

/// The home-turn trigger context. `prefix` spans every trigger fired by one
/// source; `message_event_id` is the bare `message_id` key and `legacy_ids`
/// are the pre-intent keys rows may already carry.
struct HomeTurn<'a> {
    prefix: &'a str,
    message_event_id: &'a str,
    legacy_ids: Vec<String>,
    intent: String,
}

/// A retry receives the original receipt, even if its ticket has since closed.
#[derive(Debug)]
pub struct TicketReceipt {
    pub ticket: Ticket,
    pub reused: bool,
    /// The dispatch claim taken in the same transaction as the ticket, when
    /// there was capacity to start it right away.
    pub lease: Option<DispatchLease>,
}

/// Exact counts with only the most relevant rows for a home-chat turn.
#[derive(Debug, Default)]
pub struct TaskBoard {
    pub counts: Vec<(TicketStatus, usize)>,
    pub tickets: Vec<Ticket>,
}

/// One dispatch attempt: the lease a running worker holds.
///
/// The lease answers one question — *is the worker still there?* — and it is
/// answered two ways: the worker says so (a heartbeat, from the watcher that
/// follows it) or it stops saying so and the lease runs out. A lease also
/// names the engine process that took it, so a restart knows at once that
/// the leases of the process before it are stale.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DispatchLease {
    /// The attempt's own key. Every message about this attempt carries it.
    pub attempt_key: String,
    pub ticket_id: String,
    pub bot_id: String,
    /// The trigger that asked for the dispatch. The same trigger twice is
    /// the same dispatch.
    pub event_id: String,
    pub attempt: u8,
    /// The engine process that holds the lease.
    pub owner: String,
    /// One of the `DISPATCH_*` states.
    pub state: String,
    /// The worker's chat, once it exists.
    pub worker_chat_id: Option<String>,
    /// When the lease runs out.
    pub lease_expires_at: DateTime<Utc>,
    /// When the worker last said it was there.
    pub heartbeat_at: DateTime<Utc>,
}

impl DispatchLease {
    /// Whether the lease has run out: nobody said the worker was there.
    pub fn is_expired(&self, now: DateTime<Utc>) -> bool {
        self.lease_expires_at <= now
    }

    pub fn is_outcome_action(&self) -> bool {
        self.event_id.starts_with("delivery-conflict:") || self.event_id.starts_with("delivery-checks:")
    }
}

/// What happened to a ticket whose dispatch went stale.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Recovery {
    /// No worker was ever created: the ticket is queued again.
    Requeued {
        ticket_id: String,
        attempt: u8,
    },
    /// A worker may still be running: the ticket waits for a person.
    Waiting {
        ticket_id: String,
        attempt: u8,
        /// The worker that may still be running, if one was ever created.
        chat_id: Option<String>,
    },
}

/// A worktree a Bot's dispatch made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotWorktree {
    pub id: i64,
    pub ticket_id: String,
    pub attempt_key: Option<String>,
    pub repo_path: String,
    pub path: String,
    pub branch: String,
    /// The branch the worktree was cut from.
    pub base_branch: String,
    pub base_sha: Option<String>,
    /// One of the `WORKTREE_*` states.
    pub state: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// The ledger. Cheap to clone-share via `Arc`; internally serialized.
pub struct BotStore {
    path: Option<PathBuf>,
    conn: Mutex<Connection>,
}

impl BotStore {
    /// Open (creating if needed) the ledger at `path`.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref().to_path_buf();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|source| StoreError::Io {
                path: parent.display().to_string(),
                source,
            })?;
        }
        let conn = Connection::open(&path)?;
        migrations::prepare(&conn)?;
        Ok(BotStore {
            path: Some(path),
            conn: Mutex::new(conn),
        })
    }

    /// An in-memory ledger, for tests.
    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        migrations::prepare(&conn)?;
        Ok(BotStore {
            path: None,
            conn: Mutex::new(conn),
        })
    }

    /// Where the ledger lives, when it lives on disk.
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    pub(crate) fn with<T>(&self, work: impl FnOnce(&mut Connection) -> Result<T>) -> Result<T> {
        let mut guard = self
            .conn
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        work(&mut guard)
    }

    // ---- Bots -----------------------------------------------------------

    pub fn upsert_bot(&self, bot: &Bot) -> Result<()> {
        self.with(|conn| {
            let transaction = conn.transaction()?;
            transaction.execute(
                "INSERT INTO bots (id, name, folder, harness, model, home_chat_id,
                     max_concurrent_tickets, access, sandbox, paused,
                     created_at, updated_at, avatar, context_rotate_percent, runtime_json,
                     report_policy_json, heartbeat_json, auto_merge_pr)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)
                 ON CONFLICT(id) DO UPDATE SET
                     name=excluded.name, folder=excluded.folder, harness=excluded.harness,
                     model=excluded.model, home_chat_id=excluded.home_chat_id,
                     max_concurrent_tickets=excluded.max_concurrent_tickets,
                     access=excluded.access,
                     sandbox=excluded.sandbox, paused=excluded.paused,
                     updated_at=excluded.updated_at, avatar=excluded.avatar,
                     context_rotate_percent=excluded.context_rotate_percent,
                     runtime_json=excluded.runtime_json,
                     report_policy_json=excluded.report_policy_json,
                     heartbeat_json=excluded.heartbeat_json,
                     auto_merge_pr=excluded.auto_merge_pr",
                params![
                    bot.id,
                    bot.name,
                    bot.folder,
                    enum_text(&bot.harness),
                    bot.model,
                    bot.home_chat_id,
                    bot.policy.max_concurrent_tickets,
                    enum_text(&bot.policy.access),
                    enum_text(&bot.policy.sandbox),
                    bot.paused as i64,
                    bot.created_at.timestamp(),
                    bot.updated_at.timestamp(),
                    bot.avatar,
                    bot.policy.context_rotate_percent,
                    serde_json::to_string(&bot.policy.runtime)
                        .map_err(|error| StoreError::Invalid(error.to_string()))?,
                    serde_json::to_string(&bot.policy.report_policy)
                        .map_err(|error| StoreError::Invalid(error.to_string()))?,
                    serde_json::to_string(&bot.policy.heartbeat)
                        .map_err(|error| StoreError::Invalid(error.to_string()))?,
                    bot.policy.auto_merge_pr as i64,
                ],
            )?;
            for previous in read_bindings(&transaction, &bot.id)? {
                if !bot.projects.iter().any(|binding| binding.space_id == previous.space_id) {
                    transaction.execute(
                        "DELETE FROM project_bindings WHERE bot_id = ?1 AND space_id = ?2",
                        params![bot.id, previous.space_id],
                    )?;
                }
            }
            for binding in &bot.projects {
                transaction.execute(
                    "INSERT INTO project_bindings
                        (bot_id, space_id, alias, base_branch, checkout, instructions)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                     ON CONFLICT(bot_id, space_id) DO UPDATE SET alias = excluded.alias,
                        base_branch = excluded.base_branch, checkout = excluded.checkout,
                        instructions = excluded.instructions",
                    params![
                        bot.id,
                        binding.space_id,
                        binding.alias,
                        binding.base_branch,
                        enum_text(&binding.checkout),
                        binding.instructions,
                    ],
                )?;
                // A binding sent back is the Bot being configured for that
                // project again: lift any earlier removal.
                transaction.execute(
                    "DELETE FROM project_exclusions WHERE bot_id = ?1 AND space_id = ?2",
                    params![bot.id, binding.space_id],
                )?;
            }
            transaction.commit()?;
            Ok(())
        })
    }

    /// Spaces the person took out of this Bot's project list. They stay
    /// hidden from its pool until it is bound to them again.
    pub fn project_exclusions(&self, bot_id: &str) -> Result<Vec<String>> {
        self.with(|conn| {
            let mut statement = conn.prepare(
                "SELECT space_id FROM project_exclusions WHERE bot_id = ?1 ORDER BY space_id",
            )?;
            let rows = statement
                .query_map([bot_id], |row| row.get::<_, String>(0))?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            Ok(rows)
        })
    }

    /// Manually remove a project from a Bot: drop its binding (the alias and
    /// base branch mapping) and remember the space as hidden, so the device's
    /// project scan does not put it back in the Bot's list. Returns whether
    /// there was a binding to drop.
    pub fn remove_project(&self, bot_id: &str, space_id: &str) -> Result<bool> {
        self.with(|conn| {
            let transaction = conn.transaction()?;
            let removed = transaction.execute(
                "DELETE FROM project_bindings WHERE bot_id = ?1 AND space_id = ?2",
                params![bot_id, space_id],
            )?;
            transaction.execute(
                "INSERT OR IGNORE INTO project_exclusions (bot_id, space_id) VALUES (?1, ?2)",
                params![bot_id, space_id],
            )?;
            transaction.commit()?;
            Ok(removed > 0)
        })
    }

    /// Forget every project the Nia workspace no longer knows: bindings that
    /// point at deleted spaces, and exclusions left behind for them. Returns
    /// how many bindings were dropped. Tickets keep their project snapshot.
    pub fn forget_missing_projects(
        &self,
        known_spaces: &std::collections::HashSet<String>,
    ) -> Result<usize> {
        self.with(|conn| {
            let transaction = conn.transaction()?;
            let mut stale = Vec::new();
            {
                let mut statement = transaction.prepare(
                    "SELECT space_id FROM project_bindings
                     UNION SELECT space_id FROM project_exclusions",
                )?;
                let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
                for row in rows {
                    let space_id = row?;
                    if !known_spaces.contains(&space_id) {
                        stale.push(space_id);
                    }
                }
            }
            let mut removed = 0;
            for space_id in &stale {
                removed += transaction.execute(
                    "DELETE FROM project_bindings WHERE space_id = ?1",
                    [space_id],
                )?;
                transaction.execute(
                    "DELETE FROM project_exclusions WHERE space_id = ?1",
                    [space_id],
                )?;
            }
            transaction.commit()?;
            Ok(removed)
        })
    }

    pub fn bot(&self, bot_id: &str) -> Result<Option<Bot>> {
        self.with(|conn| {
            let row = conn
                .query_row("SELECT * FROM bots WHERE id = ?1", [bot_id], read_bot_row)
                .optional()?;
            match row {
                Some(mut bot) => {
                    bot.projects = read_bindings(conn, &bot.id)?;
                    Ok(Some(bot))
                }
                None => Ok(None),
            }
        })
    }

    /// The Bot whose home chat this is, if any.
    pub fn bot_for_home_chat(&self, chat_id: &str) -> Result<Option<Bot>> {
        self.with(|conn| {
            let id: Option<String> = conn
                .query_row(
                    "SELECT id FROM bots WHERE home_chat_id = ?1",
                    [chat_id],
                    |row| row.get(0),
                )
                .optional()?;
            Ok(id)
        })
        .and_then(|id| match id {
            Some(id) => self.bot(&id),
            None => Ok(None),
        })
    }

    /// The Bot that owns this chat: its main chat, its dedicated Channel
    /// session or its dedicated heartbeat session. Those sessions share the
    /// Bot's memory and process without mixing their history into the main
    /// chat.
    pub fn bot_for_chat(&self, chat_id: &str) -> Result<Option<Bot>> {
        let id: Option<String> = self.with(|conn| {
            Ok(conn
                .query_row(
                    "SELECT id FROM bots WHERE home_chat_id = ?1
                     UNION ALL
                     SELECT bot_id FROM channel_sessions WHERE chat_id = ?1
                     UNION ALL
                     SELECT bot_id FROM heartbeat_sessions WHERE chat_id = ?1
                     LIMIT 1",
                    [chat_id],
                    |row| row.get(0),
                )
                .optional()?)
        })?;
        match id {
            Some(id) => self.bot(&id),
            None => Ok(None),
        }
    }

    pub fn bots(&self) -> Result<Vec<Bot>> {
        self.with(|conn| {
            let mut statement = conn.prepare("SELECT * FROM bots ORDER BY created_at, id")?;
            let rows = statement
                .query_map([], read_bot_row)?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            let mut bots = Vec::with_capacity(rows.len());
            for mut bot in rows {
                bot.projects = read_bindings(conn, &bot.id)?;
                bots.push(bot);
            }
            Ok(bots)
        })
    }

    /// Delete the Bot row (and its bindings). Tickets stay: they are history.
    pub fn delete_bot(&self, bot_id: &str) -> Result<bool> {
        self.with(|conn| {
            let transaction = conn.transaction()?;
            transaction.execute("DELETE FROM project_bindings WHERE bot_id = ?1", [bot_id])?;
            transaction.execute(
                "DELETE FROM topic_aliases WHERE topic_binding_id IN
                   (SELECT id FROM topic_bindings WHERE bot_id = ?1)",
                [bot_id],
            )?;
            transaction.execute("DELETE FROM topic_bindings WHERE bot_id = ?1", [bot_id])?;
            transaction.execute("DELETE FROM channel_turns WHERE bot_id = ?1", [bot_id])?;
            transaction.execute("DELETE FROM channel_sessions WHERE bot_id = ?1", [bot_id])?;
            transaction.execute("DELETE FROM heartbeat_sessions WHERE bot_id = ?1", [bot_id])?;
            let removed = transaction.execute("DELETE FROM bots WHERE id = ?1", [bot_id])?;
            transaction.commit()?;
            Ok(removed > 0)
        })
    }

    pub fn set_home_chat(&self, bot_id: &str, chat_id: &str) -> Result<()> {
        self.with(|conn| {
            conn.execute(
                "UPDATE bots SET home_chat_id = ?2, updated_at = ?3 WHERE id = ?1",
                params![bot_id, chat_id, Utc::now().timestamp()],
            )?;
            Ok(())
        })
    }

    /// How many tickets are running and how many are queued — the two numbers
    /// the Bots list shows next to a name.
    pub fn ticket_counts(&self, bot_id: &str) -> Result<(u32, u32)> {
        self.with(|conn| {
            let running: i64 = conn.query_row(
                "SELECT COUNT(*) FROM tickets WHERE bot_id = ?1 AND status = 'running'",
                [bot_id],
                |row| row.get(0),
            )?;
            let todo: i64 = conn.query_row(
                "SELECT COUNT(*) FROM tickets WHERE bot_id = ?1 AND status = 'todo'",
                [bot_id],
                |row| row.get(0),
            )?;
            Ok((running as u32, todo as u32))
        })
    }

    // ---- Background tasks -------------------------------------------------

    /// Start a background task: assign the next `bg-N` id and record it as
    /// running together with the chat its agent works in.
    pub fn create_task(&self, new: &NewBotTask) -> Result<BotTask> {
        self.with(|conn| {
            let transaction = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let number: i64 = transaction.query_row(
                "SELECT COALESCE(MAX(number), 0) + 1 FROM bot_tasks",
                [],
                |row| row.get(0),
            )?;
            let id = crate::ids::task_id(number as u32);
            let now = Utc::now();
            transaction.execute(
                "INSERT INTO bot_tasks (id, number, bot_id, title, prompt, request, project,
                     space_id, cwd, status, chat_id, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 'running', ?10, ?11, ?11)",
                params![
                    id,
                    number,
                    new.bot_id,
                    new.title,
                    new.prompt,
                    new.request,
                    new.project,
                    new.space_id,
                    new.cwd,
                    new.chat_id,
                    now.timestamp(),
                ],
            )?;
            transaction.commit()?;
            conn.query_row("SELECT * FROM bot_tasks WHERE id = ?1", [&id], read_task_row)
                .map_err(StoreError::from)
        })
    }

    pub fn task(&self, task_id: &str) -> Result<Option<BotTask>> {
        self.with(|conn| {
            conn.query_row(
                "SELECT * FROM bot_tasks WHERE id = ?1",
                [task_id],
                read_task_row,
            )
            .optional()
            .map_err(StoreError::from)
        })
    }

    /// The background task a chat belongs to, if any.
    pub fn task_for_chat(&self, chat_id: &str) -> Result<Option<BotTask>> {
        self.with(|conn| {
            conn.query_row(
                "SELECT * FROM bot_tasks WHERE chat_id = ?1 ORDER BY updated_at DESC LIMIT 1",
                [chat_id],
                read_task_row,
            )
            .optional()
            .map_err(StoreError::from)
        })
    }

    /// Background tasks, newest first; one Bot's or every Bot's when `None`.
    pub fn tasks(&self, bot_id: Option<&str>) -> Result<Vec<BotTask>> {
        self.with(|conn| match bot_id {
            Some(bot_id) => {
                let mut statement = conn.prepare(
                    "SELECT * FROM bot_tasks WHERE bot_id = ?1 ORDER BY number DESC",
                )?;
                let rows = statement
                    .query_map([bot_id], read_task_row)?
                    .collect::<std::result::Result<Vec<_>, _>>()?;
                Ok(rows)
            }
            None => {
                let mut statement = conn.prepare("SELECT * FROM bot_tasks ORDER BY number DESC")?;
                let rows = statement
                    .query_map([], read_task_row)?
                    .collect::<std::result::Result<Vec<_>, _>>()?;
                Ok(rows)
            }
        })
    }

    /// The short rows the UI watch stream and the Bot board read.
    pub fn task_summaries(&self, bot_id: Option<&str>) -> Result<Vec<BotTaskSummary>> {
        Ok(self.tasks(bot_id)?.into_iter().map(task_summary).collect())
    }

    /// Finish a running task with its result or failure reason. A task that
    /// already ended (cancelled, or finished by another watcher) is returned
    /// unchanged.
    pub fn finish_task(
        &self,
        task_id: &str,
        status: BotTaskStatus,
        result: Option<&str>,
        error: Option<&str>,
    ) -> Result<BotTask> {
        if status.is_running() {
            return Err(StoreError::Invalid("a finished task needs a terminal status".into()));
        }
        self.with(|conn| {
            let transaction = conn.transaction()?;
            let now = Utc::now();
            let changed = transaction.execute(
                "UPDATE bot_tasks SET status = ?2, result = COALESCE(?3, result),
                     error = COALESCE(?4, error), updated_at = ?5, finished_at = ?5
                 WHERE id = ?1 AND status = 'running'",
                params![task_id, status.as_str(), result, error, now.timestamp()],
            )?;
            if changed == 1 && matches!(status, BotTaskStatus::Done | BotTaskStatus::Failed) {
                transaction.execute(
                    "INSERT INTO bot_task_notices (task_id, chat_id)
                     SELECT t.id, b.home_chat_id FROM bot_tasks t JOIN bots b ON b.id = t.bot_id
                     WHERE t.id = ?1 AND b.home_chat_id IS NOT NULL AND b.home_chat_id != ''",
                    [task_id],
                )?;
            }
            let task = transaction.query_row("SELECT * FROM bot_tasks WHERE id = ?1", [task_id], read_task_row)
                .optional()
                .map_err(StoreError::from)?
                .ok_or_else(|| StoreError::NoSuchTicket(task_id.to_owned()))?;
            transaction.commit()?;
            Ok(task)
        })
    }

    pub fn due_task_notices(&self) -> Result<Vec<(BotTask, String)>> {
        self.with(|conn| {
            let mut query = conn.prepare(
                "SELECT t.*, n.chat_id AS notice_chat_id FROM bot_task_notices n
                 JOIN bot_tasks t ON t.id = n.task_id
                 WHERE n.retry_at <= ?1 ORDER BY n.retry_at, t.number LIMIT 50",
            )?;
            Ok(query.query_map([Utc::now().timestamp()], |row| {
                Ok((read_task_row(row)?, row.get("notice_chat_id")?))
            })?.collect::<rusqlite::Result<_>>()?)
        })
    }

    pub fn finish_task_notice(&self, task_id: &str, retry: bool) -> Result<()> {
        self.with(|conn| {
            if retry {
                conn.execute(
                    "UPDATE bot_task_notices SET retry_at = ?2 WHERE task_id = ?1",
                    params![task_id, (Utc::now() + chrono::Duration::minutes(1)).timestamp()],
                )?;
            } else {
                conn.execute("DELETE FROM bot_task_notices WHERE task_id = ?1", [task_id])?;
            }
            Ok(())
        })
    }

    /// Mark a running task cancelled. Idempotent.
    pub fn cancel_task(&self, task_id: &str) -> Result<BotTask> {
        self.with(|conn| {
            let now = Utc::now();
            conn.execute(
                "UPDATE bot_tasks SET status = 'cancelled', updated_at = ?2, finished_at = ?2
                 WHERE id = ?1 AND status = 'running'",
                params![task_id, now.timestamp()],
            )?;
            conn.query_row("SELECT * FROM bot_tasks WHERE id = ?1", [task_id], read_task_row)
                .optional()
                .map_err(StoreError::from)?
                .ok_or_else(|| StoreError::NoSuchTicket(task_id.to_owned()))
        })
    }

    // ---- Tickets --------------------------------------------------------

    /// Open a queued ticket. The public NIA-N id is unique across this ledger.
    pub fn create_ticket(&self, new: &NewTicket) -> Result<Ticket> {
        self.with(|conn| {
            let transaction = conn.transaction()?;
            let ticket = insert_ticket(&transaction, new)?;
            transaction.commit()?;
            Ok(ticket)
        })
    }

    /// Open a ticket and, when the Bot has capacity right now, claim its
    /// dispatch in the same transaction. A Bot with no free slot (or one that
    /// is paused, or whose shared project is busy) gets a queued ticket as
    /// before; the scheduler starts it once a slot frees up.
    pub fn create_ticket_and_claim(
        &self,
        new: &NewTicket,
        owner: &str,
        lease: std::time::Duration,
    ) -> Result<TicketReceipt> {
        self.with(|conn| {
            let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let ticket = insert_ticket(&tx, new)?;
            let event_id = format!("create:{}", ticket.id);
            let claimed = claim_queued_in_tx(&tx, &ticket.id, &event_id, owner, lease, false)?;
            let ticket = if claimed.is_some() {
                tx.query_row("SELECT * FROM tickets WHERE id = ?1", [&ticket.id], read_ticket_row)?
            } else {
                ticket
            };
            tx.commit()?;
            Ok(TicketReceipt {
                ticket,
                reused: false,
                lease: claimed,
            })
        })
    }

    /// Open a ticket for a trigger, at most once per `(bot_id, event_id)`.
    ///
    /// The same external event delivered twice opens one ticket: the second
    /// delivery finds the trigger in the ledger and returns the ticket the
    /// first one opened. The trigger table is its own (`bot_triggers`), so
    /// nothing on `tickets` changes.
    pub fn create_ticket_with_trigger(&self, event_id: &str, new: &NewTicket) -> Result<Ticket> {
        Ok(self.open_once(event_id, new, None, None)?.ticket)
    }

    /// Like [`Self::create_ticket_with_trigger`], claiming the new ticket's
    /// dispatch in the same transaction when there is capacity. A replayed
    /// trigger returns the existing receipt without a new claim.
    pub fn create_ticket_with_trigger_and_claim(
        &self,
        event_id: &str,
        new: &NewTicket,
        owner: &str,
        lease: std::time::Duration,
    ) -> Result<TicketReceipt> {
        self.open_once(event_id, new, None, Some((owner, lease)))
    }

    /// Fast path for a retried tool call. Recheck under the writer lock
    /// in open_once, since another request can race this read.
    ///
    /// Only the same ask is a retry: the same quote and the same intent
    /// (title, brief and acceptance). One user message may carry several
    /// distinct asks, and each opens its own ticket even when both quote the
    /// same user words.
    pub fn ticket_for_turn(
        &self,
        bot_id: &str,
        source: &str,
        message_id: &str,
        quote: &str,
        intent: &str,
    ) -> Result<Option<Ticket>> {
        if let Some(ticket) =
            self.ticket_for_trigger(bot_id, &home_event_id(source, message_id, quote, intent))?
        {
            return Ok(Some(ticket));
        }
        // Rows written before triggers were intent-scoped carry the bare
        // message id or only the quote. Reuse them only for the same ask.
        for legacy in [
            home_quote_event_id(source, message_id, quote),
            format!("home:{source}:{message_id}"),
        ] {
            if let Some(ticket) = self
                .ticket_for_trigger(bot_id, &legacy)?
                .filter(|ticket| ticket_row_intent(ticket) == intent)
            {
                return Ok(Some(ticket));
            }
        }
        Ok(None)
    }

    /// One authoritative request from a home message opens one ticket: a
    /// retry of the same quote and ask (same title, brief and acceptance)
    /// returns the original receipt; another quote or another ask from the
    /// same message opens its own ticket. A second message from the same
    /// source within the short window is a double-send only when the ask
    /// matches too.
    pub fn create_ticket_for_turn(
        &self,
        source: &str,
        message_id: &str,
        quote: &str,
        new: &NewTicket,
    ) -> Result<TicketReceipt> {
        let prefix = format!("home:{source}:");
        let message_event_id = format!("{prefix}{message_id}");
        let intent = new_ticket_intent(new);
        let home = HomeTurn {
            prefix: &prefix,
            message_event_id: &message_event_id,
            legacy_ids: vec![
                home_quote_event_id(source, message_id, quote),
                message_event_id.clone(),
            ],
            intent,
        };
        let event_id = home_event_id(source, message_id, quote, &home.intent);
        self.open_once(&event_id, new, Some(&home), None)
    }

    /// Like [`Self::create_ticket_for_turn`], claiming the new ticket's
    /// dispatch in the same transaction when there is capacity.
    pub fn create_ticket_for_turn_and_claim(
        &self,
        source: &str,
        message_id: &str,
        quote: &str,
        new: &NewTicket,
        owner: &str,
        lease: std::time::Duration,
    ) -> Result<TicketReceipt> {
        let prefix = format!("home:{source}:");
        let message_event_id = format!("{prefix}{message_id}");
        let intent = new_ticket_intent(new);
        let home = HomeTurn {
            prefix: &prefix,
            message_event_id: &message_event_id,
            legacy_ids: vec![
                home_quote_event_id(source, message_id, quote),
                message_event_id.clone(),
            ],
            intent,
        };
        let event_id = home_event_id(source, message_id, quote, &home.intent);
        self.open_once(&event_id, new, Some(&home), Some((owner, lease)))
    }

    fn open_once(
        &self,
        event_id: &str,
        new: &NewTicket,
        home: Option<&HomeTurn>,
        claim: Option<(&str, std::time::Duration)>,
    ) -> Result<TicketReceipt> {
        let intent = home
            .map(|turn| turn.intent.clone())
            .unwrap_or_else(|| new_ticket_intent(new));
        self.with(|conn| {
            let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let existing = tx
                .query_row(
                    "SELECT t.* FROM bot_triggers g JOIN tickets t ON t.id = g.ticket_id
                 WHERE g.bot_id = ?1 AND g.event_id = ?2 AND t.bot_id = g.bot_id",
                    params![new.bot_id, event_id],
                    read_ticket_row,
                )
                .optional()?;
            if let Some(ticket) = existing {
                return Ok(TicketReceipt {
                    ticket,
                    reused: true,
                    lease: None,
                });
            }
            if let Some(turn) = home {
                // Rows from before triggers were intent-scoped: only the same
                // ask is a retry of them.
                for legacy_id in &turn.legacy_ids {
                    let legacy = tx
                        .query_row(
                            "SELECT t.* FROM bot_triggers g JOIN tickets t ON t.id = g.ticket_id
                         WHERE g.bot_id = ?1 AND g.event_id = ?2 AND t.bot_id = g.bot_id",
                            params![new.bot_id, legacy_id],
                            read_ticket_row,
                        )
                        .optional()?;
                    if let Some(ticket) =
                        legacy.filter(|ticket| ticket_row_intent(ticket) == intent)
                    {
                        return Ok(TicketReceipt {
                            ticket,
                            reused: true,
                            lease: None,
                        });
                    }
                }
            }

            let now = Utc::now().timestamp();
            let duplicate = if let Some(turn) = home {
                // Only another delivery may deduplicate against the short
                // window; tickets already opened from this same message are
                // separate requests and must not swallow the next one. The
                // ask itself must match as well.
                let own_events = format!("{}:", turn.message_event_id);
                let mut statement = tx.prepare(
                    "SELECT t.* FROM tickets t
                     WHERE t.bot_id = ?1 AND t.space_id = ?2 AND t.request = ?3
                       AND t.status IN ('todo','running','waiting') AND t.created_at >= ?4
                       AND EXISTS (SELECT 1 FROM bot_triggers g WHERE g.ticket_id = t.id
                                   AND g.bot_id = t.bot_id AND instr(g.event_id, ?5) = 1
                                   AND g.event_id != ?6 AND instr(g.event_id, ?7) != 1)
                     ORDER BY t.number DESC",
                )?;
                let candidates = statement
                    .query_map(
                        params![
                            new.bot_id,
                            new.project.space_id,
                            new.request,
                            now - 30,
                            turn.prefix,
                            turn.message_event_id,
                            own_events
                        ],
                        read_ticket_row,
                    )?
                    .collect::<std::result::Result<Vec<_>, _>>()?;
                candidates
                    .into_iter()
                    .find(|ticket| ticket_row_intent(ticket) == intent)
            } else {
                None
            };
            let reused = duplicate.is_some();
            let mut lease = None;
            let ticket = match duplicate {
                Some(ticket) => ticket,
                None => {
                    let inserted = insert_ticket(&tx, new)?;
                    if let Some((owner, lease_for)) = claim {
                        lease = claim_queued_in_tx(
                            &tx,
                            &inserted.id,
                            event_id,
                            owner,
                            lease_for,
                            false,
                        )?;
                    }
                    inserted
                }
            };
            tx.execute(
                "INSERT INTO bot_triggers (bot_id, event_id, ticket_id, created_at)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(bot_id, event_id) DO UPDATE SET
                    ticket_id = excluded.ticket_id, created_at = excluded.created_at",
                params![new.bot_id, event_id, ticket.id, now],
            )?;
            let ticket = if lease.is_some() {
                tx.query_row("SELECT * FROM tickets WHERE id = ?1", [&ticket.id], read_ticket_row)?
            } else {
                ticket
            };
            tx.commit()?;
            Ok(TicketReceipt { ticket, reused, lease })
        })
    }

    /// Use the status index. Avoid loading an entire Bot's history (including
    /// every full result) for a two-line conversational reply.
    pub fn task_board(&self, bot_id: &str) -> Result<TaskBoard> {
        self.with(|conn| {
            let mut board = TaskBoard::default();
            let mut recent = Vec::new();
            let mut rows = conn.prepare(
                "SELECT * FROM tickets WHERE bot_id = ?1 AND status = ?2
                 ORDER BY updated_at DESC, number DESC LIMIT ?3",
            )?;
            for status in [
                TicketStatus::Waiting,
                TicketStatus::Running,
                TicketStatus::Todo,
                TicketStatus::Done,
                TicketStatus::Cancelled,
            ] {
                let count: usize = conn.query_row(
                    "SELECT count(*) FROM tickets WHERE bot_id = ?1 AND status = ?2",
                    params![bot_id, status.as_str()],
                    |row| row.get(0),
                )?;
                board.counts.push((status, count));
                let (dest, limit) = match status {
                    TicketStatus::Done | TicketStatus::Cancelled => (&mut recent, 2),
                    _ => {
                        let left = 8 - board.tickets.len();
                        (&mut board.tickets, left)
                    }
                };
                if limit > 0 && count > 0 {
                    for row in
                        rows.query_map(params![bot_id, status.as_str(), limit], read_ticket_row)?
                    {
                        dest.push(row?);
                    }
                }
            }
            recent.sort_by_key(|t| std::cmp::Reverse((t.updated_at, t.number)));
            board.tickets.extend(recent.into_iter().take(2));
            Ok(board)
        })
    }

    /// The ticket a trigger already opened, if it fired before.
    pub fn ticket_for_trigger(&self, bot_id: &str, event_id: &str) -> Result<Option<Ticket>> {
        self.with(|conn| {
            conn.query_row(
                "SELECT t.* FROM tickets t
                 JOIN bot_triggers g ON g.ticket_id = t.id
                 WHERE g.bot_id = ?1 AND g.event_id = ?2",
                params![bot_id, event_id],
                read_ticket_row,
            )
            .optional()
            .map_err(StoreError::from)
        })
    }

    pub fn ticket(&self, ticket_id: &str) -> Result<Option<Ticket>> {
        self.with(|conn| {
            conn.query_row(
                "SELECT * FROM tickets WHERE id = ?1",
                [ticket_id],
                read_ticket_row,
            )
            .optional()
            .map_err(StoreError::from)
        })
    }

    /// A Bot's tickets, newest first, optionally only those in one status.
    pub fn tickets(&self, bot_id: &str, status: Option<TicketStatus>) -> Result<Vec<Ticket>> {
        self.with(|conn| match status {
            Some(status) => {
                let mut statement = conn.prepare(
                    "SELECT * FROM tickets WHERE bot_id = ?1 AND status = ?2
                     ORDER BY number DESC",
                )?;
                let rows = statement
                    .query_map(params![bot_id, status.as_str()], read_ticket_row)?
                    .collect::<std::result::Result<Vec<_>, _>>()?;
                Ok(rows)
            }
            None => {
                let mut statement = conn
                    .prepare("SELECT * FROM tickets WHERE bot_id = ?1 ORDER BY number DESC")?;
                let rows = statement
                    .query_map([bot_id], read_ticket_row)?
                    .collect::<std::result::Result<Vec<_>, _>>()?;
                Ok(rows)
            }
        })
    }

    /// Every Bot's tickets, for the board and the inbox.
    pub fn all_tickets(&self) -> Result<Vec<Ticket>> {
        self.with(|conn| {
            let mut statement = conn.prepare("SELECT * FROM tickets ORDER BY number DESC")?;
            Ok(statement
                .query_map([], read_ticket_row)?
                .collect::<std::result::Result<Vec<_>, _>>()?)
        })
    }

    pub fn queued_tickets(&self) -> Result<Vec<Ticket>> {
        self.with(|conn| {
            let mut statement = conn.prepare(
                "SELECT t.* FROM tickets t JOIN bots b ON t.bot_id = b.id
                 WHERE t.status = 'todo' AND t.control_stage = 'queued'
                   AND t.paused = 0 AND t.archived = 0 AND b.paused = 0
                 ORDER BY t.created_at, t.number, t.bot_id",
            )?;
            Ok(statement.query_map([], read_ticket_row)?
                .collect::<std::result::Result<Vec<_>, _>>()?)
        })
    }

    /// How many of the Bot's tickets occupy a concurrency slot.
    pub fn running_count(&self, bot_id: &str) -> Result<u32> {
        self.with(|conn| {
            let count: i64 = conn.query_row(
                "SELECT COUNT(*) FROM tickets WHERE bot_id = ?1 AND status = 'running'",
                [bot_id],
                |row| row.get(0),
            )?;
            Ok(count as u32)
        })
    }

    /// The Bot's oldest queued ticket, if any.
    pub fn next_todo(&self, bot_id: &str) -> Result<Option<Ticket>> {
        self.with(|conn| {
            conn.query_row(
                "SELECT * FROM tickets WHERE bot_id = ?1 AND status = 'todo'
                 ORDER BY number ASC LIMIT 1",
                [bot_id],
                read_ticket_row,
            )
            .optional()
            .map_err(StoreError::from)
        })
    }

    pub fn set_ticket_status(
        &self,
        ticket_id: &str,
        status: TicketStatus,
        need: Option<Need>,
        actor: &str,
    ) -> Result<Ticket> {
        self.set_ticket_status_inner(ticket_id, None, status, need, actor)
    }

    /// Move a non-verified ticket without overwriting a newer snapshot.
    pub fn set_current_ticket_status(
        &self,
        expected: &Ticket,
        status: TicketStatus,
        need: Option<Need>,
        actor: &str,
    ) -> Result<Ticket> {
        self.set_ticket_status_inner(&expected.id, Some(expected), status, need, actor)
    }

    fn set_ticket_status_inner(
        &self,
        ticket_id: &str,
        expected: Option<&Ticket>,
        status: TicketStatus,
        need: Option<Need>,
        actor: &str,
    ) -> Result<Ticket> {
        self.with(|conn| {
            let transaction = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let current = transaction
                .query_row("SELECT * FROM tickets WHERE id = ?1", [ticket_id], read_ticket_row)
                .optional()?
                .ok_or_else(|| StoreError::NoSuchTicket(ticket_id.to_string()))?;
            require_current_state(&current, expected)?;
            if current.completion_policy == TicketCompletionPolicy::VerifiedPullRequest {
                return Err(StoreError::Invalid("use a versioned outcome command or worker projection".into()));
            }
            if current.status == status {
                return Ok(current);
            }
            if current.status == TicketStatus::Cancelled && !crate::completion::is_human_actor(actor)
            {
                return Err(StoreError::Invalid("closed tickets cannot be moved by an agent or worker".into()));
            }
            if status == TicketStatus::Waiting
                && need.as_ref().is_none_or(|need| need.note.trim().is_empty())
            {
                return Err(StoreError::Invalid("waiting tickets require a non-empty reason".into()));
            }
            if current.status == TicketStatus::Waiting
                && status == TicketStatus::Running
                && current.need.as_ref().is_some_and(|need| need.kind == NeedKind::Approval)
                && !crate::completion::is_human_actor(actor)
                && actor != "bot"
            {
                return Err(StoreError::Invalid("approval needs a human decision before the worker resumes".into()));
            }
            // `done` is auditable: it may only be reached once the ticket
            // carries a result, and the result has to satisfy the ticket's
            // completion policy. A worker or a person records one first, or
            // closes through `complete_ticket` which writes the two together.
            if status == TicketStatus::Done {
                crate::completion::check_completion(
                    current.completion_policy,
                    current.result.as_ref(),
                    actor,
                )
                .map_err(StoreError::Invalid)?;
            }
            let need = need.map(|mut need| {
                if need.responsible.trim().is_empty() {
                    need.responsible = "owner".into();
                }
                if need.wake_condition.trim().is_empty() {
                    need.wake_condition = "supervisor patrol".into();
                }
                need
            });
            let action = crate::state::TicketAction::Block(
                need.clone().unwrap_or(Need {
                    kind: NeedKind::Input,
                    source: NeedSource::Session,
                    note: String::new(),
                    question: None,
                    options: Vec::new(),
                    responsible: "owner".into(),
                    wake_condition: "supervisor patrol".into(),
                    expires_at: None,
                }),
            );
            let action = if status == TicketStatus::Waiting {
                action
            } else if matches!(status, TicketStatus::Running) && current.status == TicketStatus::Waiting
            {
                crate::state::TicketAction::Resume
            } else if status == TicketStatus::Done {
                crate::state::TicketAction::Finish
            } else if status == TicketStatus::Cancelled {
                crate::state::TicketAction::Cancel
            } else if status == TicketStatus::Todo {
                crate::state::TicketAction::Retry
            } else {
                crate::state::TicketAction::Dispatch
            };
            crate::state::transition(current.status, &action).map_err(|error: TransitionError| {
                StoreError::Invalid(error.to_string())
            })?;
            let now = Utc::now();
            let closed_at = if status.is_closed() {
                Some(now.timestamp())
            } else {
                None
            };
            let control_stage = control_stage_for(status);
            let paused = if matches!(status, TicketStatus::Todo | TicketStatus::Running) {
                0
            } else {
                current.paused as i64
            };
            transaction.execute(
                "UPDATE tickets SET status = ?2, control_stage = ?12, need_kind = ?3,
                     need_source = ?13, need_note = ?4,
                     need_question = ?5, need_options = ?6, need_responsible = ?7,
                     need_wake_condition = ?8, need_expires_at = ?9, updated_at = ?10,
                     closed_at = ?11, paused = ?14, review_pending = 0
                 WHERE id = ?1",
                params![
                    ticket_id,
                    status.as_str(),
                    need.as_ref().map(|need| need.kind.as_str()),
                    need.as_ref().map(|need| need.note.clone()),
                    need.as_ref().and_then(|need| need.question.clone()),
                    need
                        .as_ref()
                        .map(|need| serde_json::to_string(&need.options).unwrap_or_default()),
                    need.as_ref().map(|need| need.responsible.clone()).unwrap_or_else(|| "owner".into()),
                    need.as_ref().map(|need| need.wake_condition.clone()).unwrap_or_else(|| "supervisor patrol".into()),
                    need.as_ref().and_then(|need| need.expires_at.map(|at| at.timestamp())),
                    now.timestamp(),
                    closed_at,
                    control_stage.as_str(),
                    need.as_ref().map(|need| need.source).unwrap_or(NeedSource::Session).as_str(),
                    paused,
                ],
            )?;
            insert_event(
                &transaction,
                &TicketEvent {
                    id: 0,
                    ticket_id: ticket_id.to_string(),
                    at: now,
                    kind: "status".into(),
                    actor: actor.to_string(),
                    data: serde_json::json!({
                        "from": current.status.as_str(),
                        "to": status.as_str(),
                        "need": need,
                    }),
                },
            )?;
            let updated = transaction.query_row(
                "SELECT * FROM tickets WHERE id = ?1",
                [ticket_id],
                read_ticket_row,
            )?;
            transaction.commit()?;
            Ok(updated)
        })
    }

    /// Move a ticket by hand: a person overriding its status from the UI.
    ///
    /// [`Self::set_ticket_status`] follows the Bot state machine (`done`
    /// wants a result under the ticket's policy, any state may reopen). A
    /// person holds the ticket, so by hand it may go to `todo`, `done` or
    /// `cancelled` — the states a person has the say over. `running` and
    /// `waiting` belong to a worker (a dispatch claim and a worker's need),
    /// so a hand cannot put a ticket there. `done` without a recorded result
    /// writes a result saying a person marked it so, keeping the audit rule
    /// that a done ticket always has one. `todo` clears `closed_at`; `done`
    /// and `cancelled` set it; any move clears the need.
    pub fn set_ticket_status_by_hand(
        &self,
        ticket_id: &str,
        status: TicketStatus,
    ) -> Result<Ticket> {
        if !matches!(
            status,
            TicketStatus::Todo | TicketStatus::Done | TicketStatus::Cancelled
        ) {
            return Err(StoreError::Invalid(format!(
                "{} is a worker's state; a person moves a ticket among todo, done and cancelled",
                status.as_str()
            )));
        }
        self.with(|conn| {
            let transaction = conn.transaction()?;
            let current = transaction
                .query_row("SELECT * FROM tickets WHERE id = ?1", [ticket_id], read_ticket_row)
                .optional()?
                .ok_or_else(|| StoreError::NoSuchTicket(ticket_id.to_string()))?;
            if current.status == status {
                return Ok(current);
            }
            let now = Utc::now();
            let result = (status == TicketStatus::Done
                && current.result.as_ref().is_none_or(TicketResult::is_empty))
                .then(|| TicketResult {
                    summary: "由用户手动标记为已完成".into(),
                    ..Default::default()
                });
            if current.completion_policy == TicketCompletionPolicy::VerifiedPullRequest {
                return Err(StoreError::Invalid("use verified delivery, Retry, or Cancel for this ticket".into()));
            }
            if let Some(result) = &result {
                write_result(&transaction, ticket_id, result)?;
            }
            let closed_at = status.is_closed().then_some(now.timestamp());
            transaction.execute(
                "UPDATE tickets SET status = ?2,
                     control_stage = CASE ?2 WHEN 'todo' THEN 'queued' ELSE 'closed' END,
                     paused = 0, review_pending = 0, need_kind = NULL, need_note = NULL,
                     need_question = NULL, need_options = NULL,
                     need_responsible = 'owner', need_wake_condition = 'supervisor patrol',
                     need_expires_at = NULL, updated_at = ?3, closed_at = ?4
                 WHERE id = ?1",
                params![ticket_id, status.as_str(), now.timestamp(), closed_at],
            )?;
            insert_event(
                &transaction,
                &TicketEvent {
                    id: 0,
                    ticket_id: ticket_id.to_string(),
                    at: now,
                    kind: "status".into(),
                    actor: "owner".into(),
                    data: serde_json::json!({
                        "from": current.status.as_str(),
                        "to": status.as_str(),
                        "manual": true,
                        "result": result,
                    }),
                },
            )?;
            transaction.commit()?;
            conn.query_row("SELECT * FROM tickets WHERE id = ?1", [ticket_id], read_ticket_row)
                .map_err(StoreError::from)
        })
    }

    /// Replace the need on a ticket that is already waiting, without moving
    /// it. Used when new delivery evidence changes what the ticket waits on
    /// (for example a PR that was closed or merged while awaiting review).
    pub fn update_waiting_need(
        &self,
        ticket_id: &str,
        need: Need,
        actor: &str,
    ) -> Result<Ticket> {
        self.with(|conn| {
            let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let current = tx
                .query_row("SELECT * FROM tickets WHERE id = ?1", [ticket_id], read_ticket_row)
                .optional()?
                .ok_or_else(|| StoreError::NoSuchTicket(ticket_id.to_string()))?;
            require_current_state(&current, None)?;
            if current.completion_policy == TicketCompletionPolicy::VerifiedPullRequest {
                return Err(StoreError::Invalid(
                    "use a versioned outcome command or worker projection".into(),
                ));
            }
            if current.status != TicketStatus::Waiting {
                return Err(StoreError::Invalid(format!(
                    "can't update the need of a {} ticket: it is not waiting",
                    current.status.as_str()
                )));
            }
            if need.note.trim().is_empty() {
                return Err(StoreError::Invalid(
                    "waiting tickets require a non-empty reason".into(),
                ));
            }
            let mut need = need;
            if need.responsible.trim().is_empty() {
                need.responsible = "owner".into();
            }
            if need.wake_condition.trim().is_empty() {
                need.wake_condition = "supervisor patrol".into();
            }
            let now = Utc::now();
            tx.execute(
                "UPDATE tickets SET need_kind = ?2, need_note = ?3, need_question = ?4,
                     need_options = ?5, need_responsible = ?6, need_wake_condition = ?7,
                     need_expires_at = ?8, updated_at = ?9, need_source = ?10
                 WHERE id = ?1",
                params![
                    ticket_id,
                    need.kind.as_str(),
                    need.note.clone(),
                    need.question.clone(),
                    serde_json::to_string(&need.options).unwrap_or_default(),
                    need.responsible.clone(),
                    need.wake_condition.clone(),
                    need.expires_at.map(|at| at.timestamp()),
                    now.timestamp(),
                    need.source.as_str(),
                ],
            )?;
            insert_event(
                &tx,
                &TicketEvent {
                    id: 0,
                    ticket_id: ticket_id.to_string(),
                    at: now,
                    kind: "status".into(),
                    actor: actor.to_string(),
                    data: serde_json::json!({
                        "from": current.status.as_str(),
                        "to": current.status.as_str(),
                        "need": need,
                    }),
                },
            )?;
            let updated = tx.query_row("SELECT * FROM tickets WHERE id = ?1", [ticket_id], read_ticket_row)?;
            tx.commit()?;
            Ok(updated)
        })
    }

    /// Put a ticket away (or bring it back). Archiving is the person's
    /// bookkeeping: it changes no status and stops no worker.
    pub fn set_ticket_archived(&self, expected: &Ticket, archived: bool) -> Result<Ticket> {
        self.with(|conn| {
            let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let ticket_id = &expected.id;
            let current = tx
                .query_row("SELECT * FROM tickets WHERE id = ?1", [ticket_id], read_ticket_row)
                .optional()?
                .ok_or_else(|| StoreError::NoSuchTicket(ticket_id.to_string()))?;
            require_current_state(&current, Some(expected))?;
            if current.archived == archived {
                return Ok(current);
            }
            tx.execute(
                "UPDATE tickets SET archived = ?2 WHERE id = ?1",
                params![ticket_id, i64::from(archived)],
            )?;
            if archived {
                tx.execute(
                    "UPDATE bot_suggestions SET status = 'expired', updated_at = ?2
                     WHERE ticket_id = ?1 AND status = 'pending'",
                    params![ticket_id, Utc::now().timestamp()],
                )?;
            }
            insert_event(
                &tx,
                &TicketEvent {
                    id: 0,
                    ticket_id: ticket_id.to_string(),
                    at: Utc::now(),
                    kind: "archived".into(),
                    actor: "owner".into(),
                    data: serde_json::json!({ "archived": archived }),
                },
            )?;
            let updated = tx.query_row("SELECT * FROM tickets WHERE id = ?1", [ticket_id], read_ticket_row)?;
            tx.commit()?;
            Ok(updated)
        })
    }

    /// Record the auditable result a worker left, without moving the ticket.
    /// The Bot reads this back before deciding whether to close.
    pub fn record_result(
        &self,
        ticket_id: &str,
        result: &TicketResult,
        actor: &str,
    ) -> Result<Ticket> {
        self.record_result_inner(ticket_id, result, actor, None)
    }

    pub fn record_outcome_worker_result(
        &self, expected: &Ticket, attempt_key: &str, result: &TicketResult,
    ) -> Result<Ticket> {
        self.record_result_inner(
            &expected.id,
            result,
            "worker",
            Some((expected, ResultFence::Attempt(attempt_key))),
        )
    }

    /// Record the result a resident binder observed for a verified ticket.
    ///
    /// The binder keeps following the worker chat after its dispatch lease is
    /// gone — the attempt may have been released while the session was still
    /// running. The lease-fenced write above is a silent no-op then, which
    /// used to drop the worker's report together with its PR evidence. This
    /// variant writes only while the snapshot is still the one the binder
    /// read and no attempt holds the ticket, so a concurrent dispatch is
    /// never overwritten.
    pub fn record_resident_worker_result(
        &self, expected: &Ticket, result: &TicketResult,
    ) -> Result<Ticket> {
        self.record_result_inner(
            &expected.id,
            result,
            "worker",
            Some((expected, ResultFence::Resident)),
        )
    }

    fn record_result_inner(
        &self,
        ticket_id: &str,
        result: &TicketResult,
        actor: &str,
        fence: Option<(&Ticket, ResultFence<'_>)>,
    ) -> Result<Ticket> {
        let result = result.sanitized();
        let result = &result;
        self.with(|conn| {
            let transaction = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let current = transaction.query_row(
                "SELECT * FROM tickets WHERE id = ?1", [ticket_id], read_ticket_row,
            )?;
            if current.completion_policy == TicketCompletionPolicy::VerifiedPullRequest && fence.is_none() {
                return Err(StoreError::Invalid("verified results require an attempt or worker snapshot".into()));
            }
            if current.status == TicketStatus::Cancelled
                || current.completion_policy == TicketCompletionPolicy::VerifiedPullRequest
                && (current.status.is_closed() || current.paused)
            {
                return Ok(current);
            }
            let mut attempt_key = None;
            match fence {
                None => {}
                Some((expected, ResultFence::Attempt(key))) => {
                    let active = transaction.query_row(
                        "SELECT EXISTS(SELECT 1 FROM ticket_dispatches WHERE ticket_id = ?1
                         AND attempt_key = ?2 AND worker_chat_id = ?3 AND state = 'dispatched')",
                        params![ticket_id, key, expected.worker_chat_id],
                        |row| row.get::<_, bool>(0),
                    )?;
                    if !active || !verified_target_matches(&current, expected) {
                        return Ok(current);
                    }
                    attempt_key = Some(key);
                }
                Some((expected, ResultFence::Resident)) => {
                    if !verified_target_matches(&current, expected)
                        || has_unsettled_dispatch(&transaction, ticket_id)?
                    {
                        return Ok(current);
                    }
                }
            }
            write_result(&transaction, ticket_id, result)?;
            transaction.execute(
                "UPDATE tickets SET result_revision = result_revision + 1 WHERE id = ?1",
                [ticket_id],
            )?;
            insert_event(
                &transaction,
                &TicketEvent {
                    id: 0,
                    ticket_id: ticket_id.to_string(),
                    at: Utc::now(),
                    kind: "artifact".into(),
                    actor: actor.to_string(),
                    data: serde_json::json!({ "result": result, "goalRevision": current.goal_revision,
                        "attemptKey": attempt_key }),
                },
            )?;
            transaction.commit()?;
            conn.query_row("SELECT * FROM tickets WHERE id = ?1", [ticket_id], read_ticket_row)
                .map_err(StoreError::from)
        })
    }

    /// Record a result and close the ticket as `done` in the same transaction.
    /// Either both land or neither does — the audit trail must never show a
    /// `done` without its result, nor a result half-written on a closed ticket.
    pub fn complete_ticket(
        &self,
        ticket_id: &str,
        result: &TicketResult,
        actor: &str,
    ) -> Result<Ticket> {
        if actor == "verified-delivery" {
            return Err(StoreError::Invalid("use the verified delivery command".into()));
        }
        self.complete_ticket_if_current(ticket_id, result, actor, None, None)
    }

    pub fn complete_manual_verified(
        &self,
        expected: &Ticket,
        result: &TicketResult,
    ) -> Result<Ticket> {
        if !result.manual_confirmation || result.ci_passed || result.merged {
            return Err(StoreError::Invalid("risk acceptance is not technical evidence".into()));
        }
        self.complete_ticket_if_current(&expected.id, result, "owner", None, Some(expected))
    }

    pub fn complete_verified_pull_request(
        &self,
        expected: &Ticket,
        result: &TicketResult,
        revisions: (&str, &str),
    ) -> Result<Ticket> {
        use nia_proto::change_request_assessment::valid_head_oid;
        if !valid_head_oid(revisions.0) || !valid_head_oid(revisions.1)
            || result.merged
            || result.manual_confirmation
            || expected.result.as_ref().and_then(|result| result.pull_request.as_ref())
                != result.pull_request.as_ref()
        {
            return Err(StoreError::Invalid("invalid verified delivery evidence".into()));
        }
        self.complete_ticket_if_current(
            &expected.id,
            result,
            "verified-delivery",
            Some((expected, revisions)),
            None,
        )
    }

    /// Complete a verified ticket after the engine itself merged its pull
    /// request (`gh pr merge --merge` succeeded on the same head/base).
    pub fn complete_verified_merged_pull_request(
        &self,
        expected: &Ticket,
        result: &TicketResult,
        revisions: (&str, &str),
    ) -> Result<Ticket> {
        use nia_proto::change_request_assessment::valid_head_oid;
        if !valid_head_oid(revisions.0) || !valid_head_oid(revisions.1)
            || !result.merged
            || !result.ci_passed
            || result.manual_confirmation
            || expected.result.as_ref().and_then(|result| result.pull_request.as_ref())
                != result.pull_request.as_ref()
        {
            return Err(StoreError::Invalid("invalid merged delivery evidence".into()));
        }
        self.complete_ticket_if_current(
            &expected.id,
            result,
            "verified-delivery",
            Some((expected, revisions)),
            None,
        )
    }

    fn complete_ticket_if_current(
        &self,
        ticket_id: &str,
        result: &TicketResult,
        actor: &str,
        verified: Option<(&Ticket, (&str, &str))>,
        manual: Option<&Ticket>,
    ) -> Result<Ticket> {
        let result = result.sanitized();
        let result = &result;
        self.with(|conn| {
            let transaction = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let current = transaction
                .query_row("SELECT * FROM tickets WHERE id = ?1", [ticket_id], read_ticket_row)
                .optional()?
                .ok_or_else(|| StoreError::NoSuchTicket(ticket_id.to_string()))?;
            if current.status == TicketStatus::Cancelled {
                return Err(StoreError::Invalid("cancelled tickets cannot be completed".into()));
            }
            if current.completion_policy == TicketCompletionPolicy::VerifiedPullRequest
                && verified.is_none() && manual.is_none()
            {
                return Err(StoreError::Invalid("use a versioned outcome completion command".into()));
            }
            if let Some((expected, _)) = verified {
                if !verified_target_matches(&current, expected)
                    || has_unsettled_dispatch(&transaction, ticket_id)?
                    || outcome::unresolved_action(&transaction, ticket_id)?.is_some()
                {
                    return Err(StoreError::Invalid("delivery target changed or is active".into()));
                }
            }
            if let Some(expected) = manual
                && (current.completion_policy != TicketCompletionPolicy::VerifiedPullRequest
                    || current.goal_revision != expected.goal_revision
                    || current.control_revision != expected.control_revision
                    || current.result_revision != expected.result_revision
                    || current.worker_chat_id != expected.worker_chat_id
                    || current.archived || current.status.is_closed()
                    || has_unsettled_dispatch(&transaction, ticket_id)?
                    || outcome::unresolved_action(&transaction, ticket_id)?.is_some())
            {
                return Err(StoreError::Invalid("outcome changed or the worker has not settled".into()));
            }
            crate::completion::check_completion(
                current.completion_policy,
                Some(result),
                actor,
            )
            .map_err(StoreError::Invalid)?;
            crate::state::transition(current.status, &crate::state::TicketAction::Finish)
                .map_err(|error: TransitionError| StoreError::Invalid(error.to_string()))?;
            write_result(&transaction, ticket_id, result)?;
            let now = Utc::now();
            transaction.execute(
                "UPDATE tickets SET status = 'done', control_stage = 'closed',
                     result_revision = result_revision + 1, paused = 0, review_pending = 0,
                     need_kind = NULL, need_note = NULL,
                     need_question = NULL, need_options = NULL, updated_at = ?2,
                     closed_at = COALESCE(closed_at, ?3)
                 WHERE id = ?1",
                params![ticket_id, now.timestamp(), now.timestamp()],
            )?;
            let mut event_data = serde_json::json!({
                "from": current.status.as_str(),
                "to": "done",
                "result": result,
                "verifiedRevision": verified.map(|(_, (head, base))| serde_json::json!({
                    "head": head, "base": base, "provider": "github", "checkedAt": now,
                    "goalRevision": current.goal_revision, "controlRevision": current.control_revision,
                    "resultRevision": current.result_revision
                })),
            });
            if result.manual_confirmation {
                event_data["manual"] = serde_json::json!(true);
                event_data["goalRevision"] = serde_json::json!(current.goal_revision);
                event_data["controlRevision"] = serde_json::json!(current.control_revision);
                event_data["resultRevision"] = serde_json::json!(current.result_revision);
            }
            insert_event(
                &transaction,
                &TicketEvent {
                    id: 0,
                    ticket_id: ticket_id.to_string(),
                    at: now,
                    kind: "status".into(),
                    actor: actor.to_string(),
                    data: event_data,
                },
            )?;
            if verified.is_some() {
                let completed = transaction.query_row(
                    "SELECT * FROM tickets WHERE id = ?1", [ticket_id], read_ticket_row,
                )?;
                notices::insert_verified_notice(&transaction, &completed)?;
            }
            transaction.commit()?;
            conn.query_row("SELECT * FROM tickets WHERE id = ?1", [ticket_id], read_ticket_row)
                .map_err(StoreError::from)
        })
    }

    /// Record that a ticket was dispatched: its worker chat and worktree.
    pub fn set_ticket_dispatch(
        &self,
        ticket_id: &str,
        worker_chat_id: &str,
        worktree: Option<&WorktreeRef>,
        attempt: u8,
    ) -> Result<()> {
        self.with(|conn| {
            let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let current = tx
                .query_row("SELECT * FROM tickets WHERE id = ?1", [ticket_id], read_ticket_row)
                .optional()?
                .ok_or_else(|| StoreError::NoSuchTicket(ticket_id.to_string()))?;
            require_current_state(&current, None)?;
            tx.execute(
                "UPDATE tickets SET worker_chat_id = NULLIF(?2, ''), worktree_path = ?3,
                     worktree_branch = ?4, attempt = ?5, updated_at = ?6,
                     last_seq = CASE WHEN COALESCE(worker_chat_id, '') = COALESCE(?2, '') THEN last_seq ELSE 0 END,
                     control_stage = CASE WHEN status IN ('done','cancelled') THEN 'closed'
                                          WHEN status = 'todo' THEN 'queued' ELSE 'open' END
                 WHERE id = ?1",
                params![
                    ticket_id,
                    worker_chat_id,
                    worktree.map(|worktree| worktree.path.clone()),
                    worktree.map(|worktree| worktree.branch.clone()),
                    attempt,
                    Utc::now().timestamp(),
                ],
            )?;
            tx.commit()?;
            Ok(())
        })
    }

    /// Remember the branch a ticket starts from. Used when the ticket was
    /// opened without one (a project binding not yet chosen): the engine
    /// fills in the repository's default before the first dispatch.
    pub fn set_dispatch_base_branch(&self, claim: &DispatchLease, base_branch: &str) -> Result<bool> {
        self.with(|conn| {
            let updated = conn.execute(
                "UPDATE tickets SET base_branch = ?2, updated_at = ?3
                 WHERE id = ?1 AND trim(base_branch) = '' AND status = 'running'
                   AND control_stage = 'open' AND paused = 0 AND archived = 0
                   AND EXISTS (SELECT 1 FROM ticket_dispatches
                     WHERE ticket_id = ?1 AND attempt_key = ?4 AND owner = ?5
                       AND state = 'claimed' AND lease_expires_at > ?3)",
                params![claim.ticket_id, base_branch, Utc::now().timestamp(), claim.attempt_key, claim.owner],
            )?;
            Ok(updated == 1)
        })
    }

    /// Apply one derived projection to the ticket row (the single write
    /// point for runtime state), optionally advancing the journal cursor.
    ///
    /// A closed ticket stays frozen: a late event can advance the cursor but
    /// never reopens the status. `done` is validated against the completion
    /// policy like every other close.
    pub fn apply_projection(
        &self,
        ticket_id: &str,
        projection: &crate::projection::TicketProjection,
        last_seq: Option<u64>,
        actor: &str,
        trigger: &str,
    ) -> Result<Ticket> {
        self.apply_projection_inner(ticket_id, None, projection, last_seq, actor, trigger, false)
    }

    pub fn apply_current_projection(
        &self,
        expected: &Ticket,
        projection: &crate::projection::TicketProjection,
        last_seq: Option<u64>,
        actor: &str,
        trigger: &str,
    ) -> Result<Ticket> {
        self.apply_projection_inner(&expected.id, Some(expected), projection, last_seq, actor, trigger, false)
    }

    pub fn retry_current_ticket(&self, expected: &Ticket) -> Result<Ticket> {
        use crate::projection::TicketProjection;
        self.apply_projection_inner(&expected.id, Some(expected), &TicketProjection {
            status: TicketStatus::Todo,
            control_stage: ControlStage::Queued,
            need: None,
            paused: false,
            review_pending: false,
        }, None, "owner", "retry", true)
    }

    fn apply_projection_inner(
        &self,
        ticket_id: &str,
        expected: Option<&Ticket>,
        projection: &crate::projection::TicketProjection,
        last_seq: Option<u64>,
        actor: &str,
        trigger: &str,
        retry: bool,
    ) -> Result<Ticket> {
        self.with(|conn| {
            let transaction = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let current = transaction
                .query_row("SELECT * FROM tickets WHERE id = ?1", [ticket_id], read_ticket_row)
                .optional()?
                .ok_or_else(|| StoreError::NoSuchTicket(ticket_id.to_string()))?;
            require_current_state(&current, expected)?;
            let verified = current.completion_policy == TicketCompletionPolicy::VerifiedPullRequest;
            if retry && (current.status.is_closed() || current.archived) {
                return Err(StoreError::Invalid("closed or archived tickets cannot be retried".into()));
            }
            let seq = last_seq
                .map(|seq| seq.max(current.last_seq))
                .unwrap_or(current.last_seq);
            if current.status.is_closed()
                || (verified && (current.archived || (current.paused && !retry)))
            {
                if seq != current.last_seq {
                    transaction.execute(
                        "UPDATE tickets SET last_seq = ?2 WHERE id = ?1",
                        params![ticket_id, seq as i64],
                    )?;
                    let mut updated = current;
                    updated.last_seq = seq;
                    transaction.commit()?;
                    return Ok(updated);
                }
                return Ok(current);
            }
            let status = projection.status;
            if retry && verified {
                if outcome::unresolved_action(&transaction, ticket_id)?.is_some() {
                    return Err(StoreError::Invalid("先核对上一条自动续作的结果，再重试".into()));
                }
                if has_unsettled_dispatch(&transaction, ticket_id)? {
                    return Err(StoreError::Invalid("等原 worker 结算后再重试".into()));
                }
            }
            if verified && (status.is_closed() || (status == TicketStatus::Todo && !retry && current.status != TicketStatus::Todo)) {
                return Err(StoreError::Invalid("use a versioned outcome command to close or requeue".into()));
            }
            if status == TicketStatus::Done {
                crate::completion::check_completion(
                    current.completion_policy,
                    current.result.as_ref(),
                    actor,
                )
                .map_err(StoreError::Invalid)?;
            }
            let stage = control_stage_for(status);
            let mut need = if status == TicketStatus::Waiting {
                projection
                    .need
                    .clone()
                    .or_else(|| current.need.clone())
            } else {
                None
            };
            if status == TicketStatus::Waiting
                && need.as_ref().is_none_or(|need| need.note.trim().is_empty())
            {
                if current
                    .need
                    .as_ref()
                    .is_some_and(|need| !need.note.trim().is_empty())
                {
                    need = current.need.clone();
                } else {
                    return Err(StoreError::Invalid(
                        "waiting tickets require a non-empty reason".into(),
                    ));
                }
            }
            if let Some(need) = need.as_mut() {
                if need.responsible.trim().is_empty() {
                    need.responsible = "owner".into();
                }
                if need.wake_condition.trim().is_empty() {
                    need.wake_condition = "supervisor patrol".into();
                }
            }
            let paused = projection.paused;
            let review_pending = projection.review_pending;
            let changed = current.status != status
                || current.control_stage != stage
                || current.need != need
                || current.paused != paused
                || current.review_pending != review_pending;
            if !changed && seq == current.last_seq && !retry {
                return Ok(current);
            }
            let now = Utc::now();
            let closed_at = if status.is_closed() {
                Some(now.timestamp())
            } else {
                None
            };
            transaction.execute(
                "UPDATE tickets SET status = ?2, control_stage = ?3,
                     need_kind = ?4, need_source = ?5, need_note = ?6,
                     need_question = ?7, need_options = ?8, need_responsible = ?9,
                     need_wake_condition = ?10, need_expires_at = ?11,
                     paused = ?12, last_seq = ?13, review_pending = ?17,
                     updated_at = CASE WHEN ?14 THEN ?15 ELSE updated_at END,
                     closed_at = COALESCE(?16, closed_at),
                    attempt = CASE WHEN ?18 THEN 0 ELSE attempt END,
                     control_revision = control_revision + CASE WHEN goal_revision > 0 AND ?18 THEN 1 ELSE 0 END
                 WHERE id = ?1",
                params![
                    ticket_id,
                    status.as_str(),
                    stage.as_str(),
                    need.as_ref().map(|need| need.kind.as_str()),
                    need.as_ref()
                        .map(|need| need.source.as_str())
                        .unwrap_or("session"),
                    need.as_ref().map(|need| need.note.clone()),
                    need.as_ref().and_then(|need| need.question.clone()),
                    need
                        .as_ref()
                        .map(|need| serde_json::to_string(&need.options).unwrap_or_default()),
                    need
                        .as_ref()
                        .map(|need| need.responsible.clone())
                        .unwrap_or_else(|| "owner".into()),
                    need
                        .as_ref()
                        .map(|need| need.wake_condition.clone())
                        .unwrap_or_else(|| "supervisor patrol".into()),
                    need
                        .as_ref()
                        .and_then(|need| need.expires_at.map(|at| at.timestamp())),
                    paused as i64,
                    seq as i64,
                    changed as i64,
                    now.timestamp(),
                    closed_at,
                    review_pending as i64,
                    retry,
                ],
            )?;
            if changed {
                insert_event(
                    &transaction,
                    &TicketEvent {
                        id: 0,
                        ticket_id: ticket_id.to_string(),
                        at: now,
                        kind: "projection".into(),
                        actor: actor.to_string(),
                        data: serde_json::json!({
                            "trigger": trigger,
                            "from": current.status.as_str(),
                            "to": status.as_str(),
                            "fromStage": current.control_stage.as_str(),
                            "toStage": stage.as_str(),
                            "need": need,
                            "paused": paused,
                            "reviewPending": projection.review_pending,
                            "seq": seq,
                        }),
                    },
                )?;
            }
            transaction.commit()?;
            conn.query_row("SELECT * FROM tickets WHERE id = ?1", [ticket_id], read_ticket_row)
                .map_err(StoreError::from)
        })
    }

    /// Advance the applied journal cursor without touching display state.
    pub fn advance_worker_cursor(&self, ticket_id: &str, chat_id: &str, seq: u64) -> Result<()> {
        self.with(|conn| {
            conn.execute(
                "UPDATE tickets SET last_seq = MAX(last_seq, ?2)
                 WHERE id = ?1 AND worker_chat_id = ?3",
                params![ticket_id, seq as i64, chat_id],
            )?;
            Ok(())
        })
    }

    /// Mark a report event as sent. Returns `true` the first time an event
    /// key is claimed, `false` for a duplicate delivery.
    pub fn claim_report(&self, ticket_id: &str, kind: &str, event_key: &str) -> Result<bool> {
        self.with(|conn| {
            let changed = conn.execute(
                "INSERT OR IGNORE INTO bot_reports (ticket_id, kind, event_key, sent_at)
                 VALUES (?1, ?2, ?3, ?4)",
                params![ticket_id, kind, event_key, Utc::now().timestamp()],
            )?;
            Ok(changed > 0)
        })
    }

    /// When this kind of report last went out for a ticket.
    pub fn last_report_at(&self, ticket_id: &str, kind: &str) -> Result<Option<DateTime<Utc>>> {
        self.with(|conn| {
            let at: Option<i64> = conn.query_row(
                "SELECT MAX(sent_at) FROM bot_reports WHERE ticket_id = ?1 AND kind = ?2",
                params![ticket_id, kind],
                |row| row.get(0),
            )?;
            Ok(at.map(timestamp))
        })
    }

    // ---- heartbeat suggestions and runs ------------------------------------

    /// Insert a heartbeat suggestion, enforcing the pending cap and dedupe
    /// window. Returns `None` when capped or when the key was already seen.
    #[allow(clippy::too_many_arguments)]
    pub fn insert_suggestion(
        &self,
        bot_id: &str,
        ticket_id: Option<&str>,
        title: &str,
        reason: &str,
        action: &SuggestionAction,
        dedupe_key: &str,
        expires_at: DateTime<Utc>,
        max_pending: usize,
        dedupe_since: DateTime<Utc>,
    ) -> Result<Option<crate::model::StoredSuggestion>> {
        self.with(|conn| {
            let transaction = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let now = Utc::now();
            for target in [ticket_id, action.ticket_id.as_deref()].into_iter().flatten() {
                let owned: bool = transaction.query_row(
                    "SELECT EXISTS(SELECT 1 FROM tickets WHERE id = ?1 AND bot_id = ?2 AND archived = 0)",
                    params![target, bot_id],
                    |row| row.get(0),
                )?;
                if !owned {
                    return Ok(None);
                }
            }
            if !dedupe_key.is_empty() {
                let seen: i64 = transaction.query_row(
                    "SELECT COUNT(*) FROM bot_suggestions
                     WHERE bot_id = ?1 AND dedupe_key = ?2
                       AND (status = 'pending' OR created_at >= ?3)",
                    params![bot_id, dedupe_key, dedupe_since.timestamp()],
                    |row| row.get(0),
                )?;
                if seen > 0 {
                    return Ok(None);
                }
            }
            let pending: i64 = transaction.query_row(
                "SELECT COUNT(*) FROM bot_suggestions WHERE bot_id = ?1 AND status = 'pending'",
                [bot_id],
                |row| row.get(0),
            )?;
            if pending as usize >= max_pending {
                return Ok(None);
            }
            let id = format!("sug_{}", uuid::Uuid::new_v4());
            transaction.execute(
                "INSERT INTO bot_suggestions (id, bot_id, ticket_id, title, reason,
                     action_json, dedupe_key, status, created_at, expires_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'pending', ?8, ?9, ?8)",
                params![
                    id,
                    bot_id,
                    ticket_id,
                    title,
                    reason,
                    serde_json::to_string(action).unwrap_or_else(|_| "{}".into()),
                    dedupe_key,
                    now.timestamp(),
                    expires_at.timestamp(),
                ],
            )?;
            transaction.commit()?;
            Ok(Some(crate::model::StoredSuggestion {
                id,
                bot_id: bot_id.to_string(),
                ticket_id: ticket_id.map(str::to_owned),
                title: title.to_string(),
                reason: reason.to_string(),
                action: action.clone(),
                dedupe_key: dedupe_key.to_string(),
                status: "pending".into(),
                created_at: now,
                expires_at,
            }))
        })
    }

    pub fn suggestions(&self, bot_id: &str) -> Result<Vec<crate::model::StoredSuggestion>> {
        self.with(|conn| {
            let mut statement = conn.prepare(
                "SELECT id, bot_id, ticket_id, title, reason, action_json, dedupe_key,
                        status, created_at, expires_at
                 FROM bot_suggestions WHERE bot_id = ?1
                 ORDER BY CASE status WHEN 'pending' THEN 0 ELSE 1 END, created_at DESC",
            )?;
            let rows = statement
                .query_map([bot_id], |row| {
                    Ok(crate::model::StoredSuggestion {
                        id: row.get(0)?,
                        bot_id: row.get(1)?,
                        ticket_id: row.get(2)?,
                        title: row.get(3)?,
                        reason: row.get(4)?,
                        action: serde_json::from_str(&row.get::<_, String>(5)?)
                            .unwrap_or(SuggestionAction::default()),
                        dedupe_key: row.get(6)?,
                        status: row.get(7)?,
                        created_at: timestamp(row.get(8)?),
                        expires_at: timestamp(row.get(9)?),
                    })
                })?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            Ok(rows)
        })
    }

    pub fn set_suggestion_status(&self, id: &str, status: &str) -> Result<bool> {
        self.with(|conn| {
            let changed = conn.execute(
                "UPDATE bot_suggestions SET status = ?2, updated_at = ?3 WHERE id = ?1",
                params![id, status, Utc::now().timestamp()],
            )?;
            Ok(changed > 0)
        })
    }

    pub fn expire_suggestions(&self, now: DateTime<Utc>) -> Result<usize> {
        self.with(|conn| {
            let changed = conn.execute(
                "UPDATE bot_suggestions SET status = 'expired', updated_at = ?2
                 WHERE status = 'pending' AND expires_at <= ?1",
                params![now.timestamp(), now.timestamp()],
            )?;
            Ok(changed)
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record_heartbeat_run(
        &self,
        bot_id: &str,
        trigger: &str,
        fingerprint: &str,
        silent: bool,
        summary: &str,
        suggestions_json: &str,
        sent: bool,
        tokens: u32,
        at: DateTime<Utc>,
    ) -> Result<i64> {
        self.with(|conn| {
            conn.execute(
                "INSERT INTO bot_heartbeat_runs (bot_id, trigger, fingerprint, silent,
                     summary, suggestions_json, sent, tokens, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    bot_id,
                    trigger,
                    fingerprint,
                    silent as i64,
                    summary,
                    suggestions_json,
                    sent as i64,
                    tokens as i64,
                    at.timestamp(),
                ],
            )?;
            Ok(conn.last_insert_rowid())
        })
    }

    /// Finish a placeholder run with the submitted heartbeat result.
    pub fn update_heartbeat_run(
        &self,
        id: i64,
        silent: bool,
        summary: &str,
        suggestions_json: &str,
        sent: bool,
        tokens: u32,
    ) -> Result<()> {
        self.with(|conn| {
            conn.execute(
                "UPDATE bot_heartbeat_runs
                 SET silent = ?2, summary = ?3, suggestions_json = ?4, sent = ?5, tokens = ?6
                 WHERE id = ?1",
                params![
                    id,
                    silent as i64,
                    summary,
                    suggestions_json,
                    sent as i64,
                    tokens as i64,
                ],
            )?;
            Ok(())
        })
    }

    pub fn heartbeat_runs_since(
        &self,
        bot_id: &str,
        since: DateTime<Utc>,
    ) -> Result<Vec<crate::model::HeartbeatRun>> {
        self.with(|conn| {
            let mut statement = conn.prepare(
                "SELECT id, bot_id, trigger, fingerprint, silent, summary,
                        suggestions_json, sent, tokens, created_at
                 FROM bot_heartbeat_runs WHERE bot_id = ?1 AND created_at >= ?2
                 ORDER BY created_at ASC, id ASC",
            )?;
            let rows = statement
                .query_map(params![bot_id, since.timestamp()], read_heartbeat_run)?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            Ok(rows)
        })
    }

    pub fn last_heartbeat_run(&self, bot_id: &str) -> Result<Option<crate::model::HeartbeatRun>> {
        self.with(|conn| {
            conn.query_row(
                "SELECT id, bot_id, trigger, fingerprint, silent, summary,
                        suggestions_json, sent, tokens, created_at
                 FROM bot_heartbeat_runs WHERE bot_id = ?1
                 ORDER BY created_at DESC, id DESC LIMIT 1",
                [bot_id],
                read_heartbeat_run,
            )
            .optional()
            .map_err(StoreError::from)
        })
    }

    // ---- dispatch leases ---------------------------------------------------

    /// Claim a queued ticket for one dispatch attempt.
    ///
    /// The claim is one transaction and one conditional write: the ticket
    /// moves from `todo` to `running` only when nobody else moved it first,
    /// so two schedulers racing for the same ticket produce one worker
    /// between them.
    ///
    /// `event_id` names the trigger that asked for the dispatch. The same
    /// trigger twice is the same dispatch: while the first attempt is alive,
    /// the second one is refused — a repeated trigger never makes a second
    /// worker.
    ///
    /// A ticket that still carries a live lease is refused too, even if it
    /// is back in `todo`: the worker that lease keeps heartbeating may still
    /// be running (an interrupted turn puts the ticket back in the queue
    /// while the worker carries on), and a second claim would put a second
    /// worker on it. Only a lease that ran out — or was released when its
    /// dispatch ended — lets the ticket be taken again.
    ///
    /// `owner` is the engine process taking the lease; `lease` is how long
    /// the attempt may stay silent before it counts as stale.
    pub fn claim_ticket(
        &self,
        ticket_id: &str,
        event_id: &str,
        owner: &str,
        lease: std::time::Duration,
    ) -> Result<Option<DispatchLease>> {
        self.with(|conn| {
            let transaction =
                conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let claimed = claim_queued_in_tx(
                &transaction,
                ticket_id,
                event_id,
                owner,
                lease,
                true,
            )?;
            transaction.commit()?;
            Ok(claimed)
        })
    }

    /// Resume a ticket's existing worker: take a fresh lease and mark the
    /// ticket `running` again, even if it was `waiting` or closed.
    ///
    /// Used when a Bot steers a ticket whose worker went idle (waiting for
    /// review) or reopens a finished ticket. A ticket already holding a live
    /// lease keeps it — the watcher for that lease is still running. Returns
    /// `None` when there is no worker chat or a live lease already exists.
    pub fn resume_dispatch(
        &self,
        ticket_id: &str,
        event_id: &str,
        owner: &str,
        lease: std::time::Duration,
    ) -> Result<Option<DispatchLease>> {
        self.resume_dispatch_inner(ticket_id, event_id, owner, lease, None)
    }

    pub fn claim_delivery_continuation(
        &self,
        expected: &Ticket,
        head: &str,
        base: &str,
        owner: &str,
        lease: std::time::Duration,
    ) -> Result<Option<DispatchLease>> {
        self.claim_outcome_continuation(expected, head, base, owner, lease, outcome::ActionKind::Conflict)
    }

    fn claim_outcome_continuation(
        &self, expected: &Ticket, head: &str, base: &str, owner: &str,
        lease: std::time::Duration, kind: outcome::ActionKind,
    ) -> Result<Option<DispatchLease>> {
        use nia_proto::change_request_assessment::valid_head_oid;
        if !valid_head_oid(head) || !valid_head_oid(base) {
            return Err(StoreError::Invalid("invalid continuation revision".into()));
        }
        self.resume_dispatch_inner(
            &expected.id,
            &format!("{}{head}:{base}", kind.prefix()),
            owner,
            lease,
            Some((expected, kind)),
        )
    }

    fn resume_dispatch_inner(
        &self,
        ticket_id: &str,
        event_id: &str,
        owner: &str,
        lease: std::time::Duration,
        verified: Option<(&Ticket, outcome::ActionKind)>,
    ) -> Result<Option<DispatchLease>> {
        self.with(|conn| {
            let transaction = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let current = transaction
                .query_row("SELECT * FROM tickets WHERE id = ?1", [ticket_id], read_ticket_row)
                .optional()?
                .ok_or_else(|| StoreError::NoSuchTicket(ticket_id.to_string()))?;
            let Some(worker_chat_id) = current
                .worker_chat_id
                .clone()
                .filter(|chat| !chat.trim().is_empty())
            else {
                return Ok(None);
            };
            if current.paused || current.status.is_closed() || current.archived
                || (current.completion_policy == TicketCompletionPolicy::VerifiedPullRequest
                    && current.control_stage != ControlStage::Open)
                || (verified.is_none() && outcome::unresolved_action(&transaction, ticket_id)?.is_some())
            {
                return Ok(None);
            }
            let kind = if let Some((expected, kind)) = verified {
                if !verified_target_matches(&current, expected)
                    || !outcome::auto_merge_enabled(&transaction, &current.bot_id)?
                {
                    return Ok(None);
                }
                let (seen, uncertain): (bool, bool) = transaction.query_row(
                    "SELECT COALESCE(MAX(d.event_id = ?2 AND COALESCE(a.goal_revision, 1) = ?3), 0),
                            COALESCE(MAX(a.phase IN ('outcome-unknown', 'delivered-unsettled') OR
                                (a.phase IS NULL AND d.state IN ('lost', 'failed', 'released'))), 0)
                     FROM ticket_dispatches d LEFT JOIN bot_outcome_actions a USING (attempt_key)
                     WHERE d.ticket_id = ?1 AND d.event_id LIKE 'delivery-conflict:%'",
                    params![ticket_id, event_id, current.goal_revision],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )?;
                let used = outcome::count_repairs(&transaction, ticket_id, current.goal_revision)?;
                if seen || used >= crate::MAX_REPAIR_ATTEMPTS_PER_GOAL || uncertain
                    || candidate_bot_is_paused(&transaction, &current.bot_id)?
                {
                    return Ok(None);
                }
                if !dispatch_has_room(&transaction, &current)? {
                    return Err(StoreError::DispatchAtCapacity);
                }
                Some(kind)
            } else {
                None
            };
            if has_unsettled_dispatch(&transaction, ticket_id)? {
                return Ok(None);
            }
            let now = Utc::now();
            let attempt_key = format!("dp_{}", uuid::Uuid::new_v4());
            let expires_at = now + lease_delta(lease);
            transaction.execute(
                "UPDATE tickets SET status = 'running', control_stage = 'open',
                     need_kind = NULL, need_note = NULL,
                     need_question = NULL, need_options = NULL, need_responsible = 'owner',
                     need_wake_condition = 'supervisor patrol', need_expires_at = NULL,
                     updated_at = ?2, closed_at = NULL
                 WHERE id = ?1",
                params![ticket_id, now.timestamp()],
            )?;
            transaction.execute(
                "INSERT INTO ticket_dispatches (attempt_key, ticket_id, bot_id, event_id,
                     attempt, owner, state, worker_chat_id, lease_expires_at, heartbeat_at,
                     created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?10, ?10)",
                params![
                    attempt_key,
                    ticket_id,
                    current.bot_id,
                    event_id,
                    current.attempt,
                    owner,
                    DISPATCH_DISPATCHED,
                    worker_chat_id,
                    expires_at.timestamp(),
                    now.timestamp(),
                ],
            )?;
            if let Some(kind) = kind {
                transaction.execute(
                    "INSERT INTO bot_outcome_actions (
                         attempt_key, ticket_id, goal_revision, control_revision,
                         kind, target, downstream_id, phase)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'claimed')",
                    params![attempt_key, ticket_id, current.goal_revision, current.control_revision,
                        kind.label(), event_id, format!("bot-delivery-action-{attempt_key}")],
                )?;
            }
            if current.status != TicketStatus::Running {
                insert_event(
                    &transaction,
                    &TicketEvent {
                        id: 0,
                        ticket_id: ticket_id.to_string(),
                        at: now,
                        kind: "status".into(),
                        actor: "bot".into(),
                        data: serde_json::json!({
                            "from": current.status.as_str(),
                            "to": TicketStatus::Running.as_str(),
                            "resumed": true,
                            "attemptKey": attempt_key,
                            "eventId": event_id,
                        }),
                    },
                )?;
            }
            transaction.commit()?;
            Ok(Some(DispatchLease {
                attempt_key,
                ticket_id: ticket_id.to_string(),
                bot_id: current.bot_id,
                event_id: event_id.to_string(),
                attempt: current.attempt,
                owner: owner.to_string(),
                state: DISPATCH_DISPATCHED.to_string(),
                worker_chat_id: Some(worker_chat_id),
                lease_expires_at: expires_at,
                heartbeat_at: now,
            }))
        })
    }

    pub fn delivery_continuation_is_current(
        &self,
        expected: &Ticket,
        attempt_key: &str,
    ) -> Result<bool> {
        self.with(|conn| outcome::action_allowed(conn, expected, attempt_key))
    }

    pub fn pause_verified_worker(&self, chat_id: &str) -> Result<bool> {
        self.with(|conn| {
            Ok(conn.execute(
                "UPDATE tickets SET paused = 1, status = 'waiting', need_kind = 'unblock',
                     need_source = 'policy', need_note = 'worker 已被你停止，等待你重试',
                     need_question = NULL, need_options = NULL, need_expires_at = NULL,
                     control_revision = control_revision + 1, updated_at = ?2
                 WHERE worker_chat_id = ?1 AND completion_policy = 'verified-pull-request'
                    AND control_stage = 'open' AND status IN ('running', 'waiting') AND paused = 0",
                params![chat_id, Utc::now().timestamp()],
            )? > 0)
        })
    }

    pub fn pause_verified_for_worktree(&self, expected: &Ticket, note: &str) -> Result<bool> {
        self.with(|conn| {
            let transaction = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let current = transaction.query_row(
                "SELECT * FROM tickets WHERE id = ?1", [&expected.id], read_ticket_row,
            ).optional()?;
            if !current.as_ref().is_some_and(|current| verified_target_matches(current, expected))
                || has_unsettled_dispatch(&transaction, &expected.id)?
            {
                return Ok(false);
            }
            let now = Utc::now();
            transaction.execute(
                "UPDATE tickets SET paused = 1, status = 'waiting', need_kind = 'unblock',
                     need_source = 'delivery', need_note = ?2,
                     need_question = NULL, need_options = NULL, need_expires_at = NULL,
                     control_revision = control_revision + 1, updated_at = ?3 WHERE id = ?1",
                params![expected.id, note, now.timestamp()],
            )?;
            insert_event(&transaction, &TicketEvent {
                id: 0, ticket_id: expected.id.clone(), at: now, kind: "outcome-control".into(),
                actor: "engine".into(), data: serde_json::json!({
                    "reason": "worktree-changed", "status": TicketStatus::Waiting,
                    "goalRevision": expected.goal_revision, "controlRevision": expected.control_revision + 1,
                    "note": note,
                }),
            })?;
            let paused = transaction.query_row(
                "SELECT * FROM tickets WHERE id = ?1", [&expected.id], read_ticket_row,
            )?;
            notices::insert_verified_notice(&transaction, &paused)?;
            transaction.commit()?;
            Ok(true)
        })
    }

    pub fn record_verified_wait(
        &self,
        expected: &Ticket,
        note: &str,
        decision_needed: bool,
    ) -> Result<bool> {
        self.record_verified_gate(expected, note, decision_needed, "owner", "supervisor patrol")
    }

    /// Like [`Self::record_verified_wait`], with an explicit owner and wake
    /// condition for the wait. Used when the reason decides who must act
    /// (the engine while retrying, a person once escalated or blocked).
    pub fn record_verified_gate(
        &self,
        expected: &Ticket,
        note: &str,
        decision_needed: bool,
        responsible: &str,
        wake_condition: &str,
    ) -> Result<bool> {
        let responsible = if responsible.trim().is_empty() { "owner" } else { responsible };
        let wake_condition = if wake_condition.trim().is_empty() { "supervisor patrol" } else { wake_condition };
        self.with(|conn| {
            let transaction = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let current = transaction.query_row(
                "SELECT * FROM tickets WHERE id = ?1", [&expected.id], read_ticket_row,
            ).optional()?;
            let Some(current) = current.filter(|ticket| verified_target_matches(ticket, expected)) else {
                return Ok(false);
            };
            if note.trim().is_empty() || has_unsettled_dispatch(&transaction, &current.id)? {
                return Ok(false);
            }
            let kind = if decision_needed { NeedKind::Review } else { NeedKind::External };
            if current.status == TicketStatus::Waiting
                && current.control_stage == ControlStage::Open
                && current.need.as_ref().is_some_and(|need| {
                    need.source == NeedSource::Delivery
                        && need.kind == kind
                        && need.note == note
                        && need.responsible == responsible
                        && need.wake_condition == wake_condition
                        && need.question.is_none()
                        && need.options.is_empty()
                        && need.expires_at.is_none()
                })
            {
                return Ok(false);
            }
            transaction.execute(
                "UPDATE tickets SET status = 'waiting', control_stage = 'open',
                     need_kind = ?2, need_source = 'delivery',
                     need_note = ?3, need_question = NULL, need_options = NULL,
                     need_responsible = ?4, need_wake_condition = ?5, need_expires_at = NULL,
                     updated_at = ?6 WHERE id = ?1",
                params![current.id, kind.as_str(), note, responsible, wake_condition, Utc::now().timestamp()],
            )?;
            if decision_needed {
                let waiting = transaction.query_row(
                    "SELECT * FROM tickets WHERE id = ?1", [&current.id], read_ticket_row,
                )?;
                notices::insert_verified_notice(&transaction, &waiting)?;
            }
            transaction.commit()?;
            Ok(true)
        })
    }

    pub fn verify_retry_state(&self, ticket_id: &str) -> Result<Option<VerifyRetryState>> {
        self.with(|conn| read_verify_retry(conn, ticket_id))
    }

    /// Record one retryable probe result for a verified ticket in a single
    /// transaction: the durable streak and next retry, the ticket's wait note
    /// (external while retrying, review once escalated), and an audit event in
    /// the ticket's event stream. `None` when the ticket moved on under us.
    pub fn record_verify_retry(
        &self,
        expected: &Ticket,
        update: &VerifyRetryUpdate,
    ) -> Result<Option<VerifyRetryState>> {
        self.with(|conn| {
            let transaction = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let current = transaction.query_row(
                "SELECT * FROM tickets WHERE id = ?1", [&expected.id], read_ticket_row,
            ).optional()?;
            let Some(current) = current.filter(|ticket| verified_target_matches(ticket, expected)) else {
                return Ok(None);
            };
            if update.note.trim().is_empty() || has_unsettled_dispatch(&transaction, &current.id)? {
                return Ok(None);
            }
            let now = Utc::now();
            let previous = read_verify_retry(&transaction, &current.id)?;
            let escalated_at = if update.escalated {
                previous.as_ref().and_then(|state| state.escalated_at).or(Some(now))
            } else {
                None
            };
            transaction.execute(
                "INSERT INTO bot_verify_retries
                     (ticket_id, goal_revision, streak, escalated, last_reason, last_detail,
                      next_retry_at, escalated_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                 ON CONFLICT(ticket_id) DO UPDATE SET
                     goal_revision = excluded.goal_revision,
                     streak = excluded.streak,
                     escalated = excluded.escalated,
                     last_reason = excluded.last_reason,
                     last_detail = excluded.last_detail,
                     next_retry_at = excluded.next_retry_at,
                     escalated_at = excluded.escalated_at,
                     updated_at = excluded.updated_at",
                params![
                    current.id,
                    update.goal_revision as i64,
                    update.streak as i64,
                    update.escalated as i64,
                    update.reason,
                    update.detail,
                    update.next_retry_at.map(|at| at.timestamp()),
                    escalated_at.map(|at| at.timestamp()),
                    now.timestamp(),
                ],
            )?;
            let kind = if update.decision_needed { NeedKind::Review } else { NeedKind::External };
            let need_changed = current.status != TicketStatus::Waiting
                || current.control_stage != ControlStage::Open
                || current.need.as_ref().is_none_or(|need| {
                    need.kind != kind
                        || need.source != NeedSource::Delivery
                        || need.note != update.note
                        || need.responsible != update.responsible
                        || need.wake_condition != update.wake_condition
                        || need.question.is_some()
                        || !need.options.is_empty()
                        || need.expires_at.is_some()
                });
            if need_changed {
                transaction.execute(
                    "UPDATE tickets SET status = 'waiting', control_stage = 'open',
                         need_kind = ?2, need_source = 'delivery',
                         need_note = ?3, need_question = NULL, need_options = NULL,
                         need_responsible = ?4, need_wake_condition = ?5, need_expires_at = NULL,
                         updated_at = ?6 WHERE id = ?1",
                    params![
                        current.id,
                        kind.as_str(),
                        update.note,
                        update.responsible,
                        update.wake_condition,
                        now.timestamp(),
                    ],
                )?;
            }
            insert_event(&transaction, &TicketEvent {
                id: 0,
                ticket_id: current.id.clone(),
                at: now,
                kind: "verified-retry".into(),
                actor: "engine".into(),
                data: serde_json::json!({
                    "outcome": update.event_outcome,
                    "attempt": update.streak,
                    "reason": update.reason,
                    "detail": update.detail,
                    "escalated": update.escalated,
                    "nextRetryAt": update.next_retry_at.map(nia_proto::local_time::local_rfc3339),
                    "responsible": update.responsible,
                    "wakeCondition": update.wake_condition,
                    "note": update.note,
                    "goalRevision": update.goal_revision,
                }),
            })?;
            if update.decision_needed {
                let waiting = transaction.query_row(
                    "SELECT * FROM tickets WHERE id = ?1", [&current.id], read_ticket_row,
                )?;
                notices::insert_verified_notice(&transaction, &waiting)?;
            }
            let state = read_verify_retry(&transaction, &current.id)?;
            transaction.commit()?;
            Ok(state)
        })
    }

    /// Drop the durable retry state (the ticket recovered, closed, was
    /// retried by its owner, or left waiting) and leave a closing event so the
    /// streak's end is visible in the ticket stream too.
    pub fn clear_verify_retry(&self, ticket_id: &str, reason: &str) -> Result<bool> {
        self.with(|conn| {
            let transaction = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let Some(previous) = read_verify_retry(&transaction, ticket_id)? else {
                return Ok(false);
            };
            transaction.execute("DELETE FROM bot_verify_retries WHERE ticket_id = ?1", [ticket_id])?;
            insert_event(&transaction, &TicketEvent {
                id: 0,
                ticket_id: ticket_id.to_string(),
                at: Utc::now(),
                kind: "verified-retry".into(),
                actor: "engine".into(),
                data: serde_json::json!({
                    "outcome": if reason == "recovered" { "recovered" } else { "reset" },
                    "reason": reason,
                    "previousStreak": previous.streak,
                    "previousEscalated": previous.escalated,
                    "lastReason": previous.last_reason,
                    "lastDetail": previous.last_detail,
                    "goalRevision": previous.goal_revision,
                }),
            })?;
            transaction.commit()?;
            Ok(true)
        })
    }

    /// The worker a claim produced: its chat, and the lease that keeps it.
    pub fn attach_worker(
        &self,
        attempt_key: &str,
        worker_chat_id: &str,
        lease: std::time::Duration,
    ) -> Result<()> {
        self.with(|conn| {
            let now = Utc::now();
            let expires_at = now + lease_delta(lease);
            conn.execute(
                "UPDATE ticket_dispatches SET state = ?2, worker_chat_id = ?3,
                     heartbeat_at = ?4, lease_expires_at = ?5, updated_at = ?4
                 WHERE attempt_key = ?1 AND state = 'claimed'
                   AND EXISTS (SELECT 1 FROM tickets t WHERE t.id = ticket_dispatches.ticket_id
                       AND t.completion_policy != 'verified-pull-request'
                       AND t.status = 'running' AND t.paused = 0 AND t.archived = 0)",
                params![
                    attempt_key,
                    DISPATCH_DISPATCHED,
                    worker_chat_id,
                    now.timestamp(),
                    expires_at.timestamp(),
                ],
            )?;
            Ok(())
        })
    }

    /// A heartbeat: the worker is still there.
    ///
    /// `false` when the lease is not ours any more — the ticket was
    /// recovered, finished or cancelled, and this attempt has nothing left
    /// to say.
    pub fn heartbeat(&self, attempt_key: &str, lease: std::time::Duration) -> Result<bool> {
        self.with(|conn| {
            let now = Utc::now();
            let expires_at = now + lease_delta(lease);
            let updated = conn.execute(
                "UPDATE ticket_dispatches SET heartbeat_at = ?2, lease_expires_at = ?3,
                     updated_at = ?2
                 WHERE attempt_key = ?1 AND state IN (?4, ?5)",
                params![
                    attempt_key,
                    now.timestamp(),
                    expires_at.timestamp(),
                    DISPATCH_CLAIMED,
                    DISPATCH_DISPATCHED,
                ],
            )?;
            Ok(updated > 0)
        })
    }

    pub fn dispatch_packet_is_current(&self, attempt_key: &str, chat_id: &str) -> Result<bool> {
        self.with(|conn| {
            Ok(conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM ticket_dispatches d
                 JOIN tickets t ON t.id = d.ticket_id JOIN bots b ON b.id = t.bot_id
                 WHERE d.attempt_key = ?1 AND d.state = 'dispatched'
                   AND d.worker_chat_id = ?2 AND t.worker_chat_id = ?2
                   AND t.control_stage = 'open' AND t.status NOT IN ('done', 'cancelled')
                   AND t.paused = 0 AND t.archived = 0 AND b.paused = 0)",
                params![attempt_key, chat_id], |row| row.get(0),
            )?)
        })
    }

    /// The attempt ends: the worker finished, failed or is gone.
    pub fn end_dispatch(&self, attempt_key: &str, state: &str) -> Result<()> {
        self.with(|conn| {
            let transaction = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            transaction.execute(
                "UPDATE ticket_dispatches SET state = ?2, updated_at = ?3 WHERE attempt_key = ?1 AND (
                    NOT EXISTS(SELECT 1 FROM bot_outcome_actions WHERE attempt_key = ?1)
                    OR state IN ('claimed', 'dispatched'))",
                params![attempt_key, state, Utc::now().timestamp()],
            )?;
            outcome::settle_action_for_dispatch(&transaction, attempt_key, state)?;
            transaction.commit()?;
            Ok(())
        })
    }

    /// The attempt a ticket is running under, if it has one.
    pub fn live_dispatch(&self, ticket_id: &str) -> Result<Option<DispatchLease>> {
        self.with(|conn| {
            conn.query_row(
                "SELECT attempt_key, ticket_id, bot_id, event_id, attempt, owner, state,
                        worker_chat_id, lease_expires_at, heartbeat_at
                 FROM ticket_dispatches
                 WHERE ticket_id = ?1 AND state IN (?2, ?3)
                 ORDER BY updated_at DESC LIMIT 1",
                params![ticket_id, DISPATCH_CLAIMED, DISPATCH_DISPATCHED],
                read_dispatch_row,
            )
            .optional()
            .map_err(StoreError::from)
        })
    }

    /// One attempt, by its key — whatever state it is in.
    pub fn dispatch_by_key(&self, attempt_key: &str) -> Result<Option<DispatchLease>> {
        self.with(|conn| {
            conn.query_row(
                "SELECT attempt_key, ticket_id, bot_id, event_id, attempt, owner, state,
                        worker_chat_id, lease_expires_at, heartbeat_at
                 FROM ticket_dispatches WHERE attempt_key = ?1",
                [attempt_key],
                read_dispatch_row,
            )
            .optional()
            .map_err(StoreError::from)
        })
    }

    /// Every attempt a ticket went through, newest first.
    pub fn dispatches_for_ticket(&self, ticket_id: &str) -> Result<Vec<DispatchLease>> {
        self.with(|conn| {
            let mut statement = conn.prepare(
                "SELECT attempt_key, ticket_id, bot_id, event_id, attempt, owner, state,
                        worker_chat_id, lease_expires_at, heartbeat_at
                 FROM ticket_dispatches WHERE ticket_id = ?1 ORDER BY updated_at DESC",
            )?;
            Ok(statement
                .query_map([ticket_id], read_dispatch_row)?
                .collect::<std::result::Result<Vec<_>, _>>()?)
        })
    }

    /// All live dispatches.  The supervisor uses this to rebuild watcher
    /// registration after a runtime restart without creating a new worker.
    pub fn live_dispatches(&self) -> Result<Vec<DispatchLease>> {
        self.with(|conn| {
            let mut statement = conn.prepare(
                "SELECT attempt_key, ticket_id, bot_id, event_id, attempt, owner, state,
                        worker_chat_id, lease_expires_at, heartbeat_at
                 FROM ticket_dispatches WHERE state IN (?1, ?2) ORDER BY updated_at",
            )?;
            Ok(statement
                .query_map(params![DISPATCH_CLAIMED, DISPATCH_DISPATCHED], read_dispatch_row)?
                .collect::<std::result::Result<Vec<_>, _>>()?)
        })
    }

    pub fn upsert_worker_snapshot(&self, snapshot: &crate::model::WorkerSnapshot) -> Result<()> {
        let payload = serde_json::to_string(snapshot)
            .map_err(|error| StoreError::Invalid(error.to_string()))?;
        self.with(|conn| {
            conn.execute(
                "INSERT INTO bot_worker_snapshots (ticket_id, worker_chat_id, payload, updated_at)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(ticket_id) DO UPDATE SET worker_chat_id=excluded.worker_chat_id,
                   payload=excluded.payload, updated_at=excluded.updated_at",
                params![snapshot.ticket_id, snapshot.worker_chat_id, payload, Utc::now().timestamp()],
            )?;
            Ok(())
        })
    }

    pub fn worker_snapshot(&self, ticket_id: &str) -> Result<Option<crate::model::WorkerSnapshot>> {
        self.with(|conn| {
            let payload: Option<String> = conn
                .query_row("SELECT payload FROM bot_worker_snapshots WHERE ticket_id = ?1", [ticket_id], |row| row.get(0))
                .optional()?;
            payload
                .map(|value| serde_json::from_str(&value).map_err(|error| StoreError::Invalid(error.to_string())))
                .transpose()
        })
    }

    /// Attempts whose lease ran out: the worker stopped saying it was there.
    pub fn expired_leases(&self, now: DateTime<Utc>) -> Result<Vec<DispatchLease>> {
        self.with(|conn| {
            let mut statement = conn.prepare(
                "SELECT attempt_key, ticket_id, bot_id, event_id, attempt, owner, state,
                        worker_chat_id, lease_expires_at, heartbeat_at
                 FROM ticket_dispatches
                 WHERE state IN (?1, ?2) AND lease_expires_at < ?3",
            )?;
            Ok(statement
                .query_map(
                    params![DISPATCH_CLAIMED, DISPATCH_DISPATCHED, now.timestamp()],
                    read_dispatch_row,
                )?
                .collect::<std::result::Result<Vec<_>, _>>()?)
        })
    }

    /// Attempts another engine process left behind. That process is gone,
    /// and with it the watcher that renewed them.
    pub fn foreign_leases(&self, owner: &str) -> Result<Vec<DispatchLease>> {
        self.with(|conn| {
            let mut statement = conn.prepare(
                "SELECT attempt_key, ticket_id, bot_id, event_id, attempt, owner, state,
                        worker_chat_id, lease_expires_at, heartbeat_at
                 FROM ticket_dispatches
                 WHERE state IN (?1, ?2) AND owner <> ?3",
            )?;
            Ok(statement
                .query_map(
                    params![DISPATCH_CLAIMED, DISPATCH_DISPATCHED, owner],
                    read_dispatch_row,
                )?
                .collect::<std::result::Result<Vec<_>, _>>()?)
        })
    }

    /// Note that an engine process is holding this ledger.
    ///
    /// The process id is what makes a lease from a dead engine recognisable:
    /// the ledger outlives the process that wrote it, so "who held this" is
    /// only answerable with a liveness check.
    pub fn register_owner(&self, owner: &str, pid: i64) -> Result<()> {
        self.with(|conn| {
            let now = Utc::now().timestamp();
            conn.execute(
                "INSERT INTO engine_boots (owner, pid, started_at, last_seen)
                 VALUES (?1, ?2, ?3, ?3)
                 ON CONFLICT(owner) DO UPDATE SET pid = excluded.pid, last_seen = excluded.last_seen",
                params![owner, pid, now],
            )?;
            Ok(())
        })
    }

    /// The process each known engine owner runs in.
    pub fn owner_pids(&self) -> Result<std::collections::HashMap<String, i64>> {
        self.with(|conn| {
            let mut statement = conn.prepare("SELECT owner, pid FROM engine_boots")?;
            let rows = statement.query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })?;
            let mut pids = std::collections::HashMap::new();
            for row in rows {
                let (owner, pid) = row?;
                pids.insert(owner, pid);
            }
            Ok(pids)
        })
    }

    /// Recover stale attempts.
    ///
    /// The policy, in one place:
    ///
    /// * **No worker was ever created** — the dispatch died before the chat
    ///   existed — so the ticket goes back to the queue and is dispatched
    ///   again.
    /// * **A worker may still be running** — the dispatch died after the
    ///   chat was created — so the ticket waits for a person, with a note
    ///   saying which chat to look at. Re-dispatching it here would be the
    ///   one thing that could produce a second worker.
    ///
    /// A ticket the Bot (or the person) already moved on is left alone; only
    /// its stale lease is released.
    pub fn recover_leases(&self, leases: &[DispatchLease]) -> Result<Vec<Recovery>> {
        let mut recovered = Vec::new();
        for stale in leases {
            // Read the attempt again: the caller's copy may predate the
            // worker being attached, and whether a worker exists is the
            // whole question here.
            let lease = match self.dispatch_by_key(&stale.attempt_key)? {
                Some(fresh) => fresh,
                None => stale.clone(),
            };
            if !matches!(lease.state.as_str(), DISPATCH_CLAIMED | DISPATCH_DISPATCHED)
                || lease.owner != stale.owner || lease.heartbeat_at > stale.heartbeat_at
                || lease.lease_expires_at > stale.lease_expires_at
            {
                continue;
            }
            let Some(ticket) = self.ticket(&lease.ticket_id)? else {
                self.end_stale_dispatch(&lease, DISPATCH_RELEASED)?;
                continue;
            };
            if ticket.paused || ticket.archived || ticket.status.is_closed() {
                self.end_stale_dispatch(&lease, DISPATCH_LOST)?;
                continue;
            }
            if ticket.completion_policy == TicketCompletionPolicy::VerifiedPullRequest
                && lease.is_outcome_action()
            {
                let phase = self.with(|conn| outcome::action_phase(conn, &lease.attempt_key))?
                    .unwrap_or_default();
                if !self.end_stale_dispatch(&lease, DISPATCH_LOST)? {
                    continue;
                }
                let note = match phase.as_str() {
                    "claimed" => "自动续作尚未发给 worker，可查看原工单后决定下一步",
                    "sent" => "自动续作已发给 worker，执行结果不明；确认前不重发",
                    _ => "自动续作的送达结果不明；请核对 worker 是否收到，确认前不重发",
                };
                self.record_verified_wait(&ticket, note, true)?;
                recovered.push(Recovery::Waiting {
                    ticket_id: lease.ticket_id.clone(),
                    attempt: ticket.attempt,
                    chat_id: lease.worker_chat_id.clone(),
                });
                continue;
            }
            if ticket.status != TicketStatus::Running {
                self.end_stale_dispatch(&lease, DISPATCH_RELEASED)?;
                continue;
            }
            let attempt = ticket.attempt.saturating_add(1);
            let reason = "引擎重启或派发租约已失效";
            let need = if let Some(chat_id) = &lease.worker_chat_id {
                Some(Need {
                    kind: NeedKind::Unblock,
                    source: NeedSource::Policy,
                    note: format!(
                        "worker 会话 {chat_id} 的派发租约已过期，无法确认它是否还在运行；确认它停了再重试"
                    ),
                    question: Some(format!("检查会话 {chat_id} 是否还在运行")),
                    options: Vec::new(),
                    responsible: "owner".into(),
                    wake_condition: "worker stopped, then retry or cancel".into(),
                    expires_at: None,
                })
            } else if crate::state::after_failure(attempt) == TicketStatus::Waiting {
                Some(crate::state::unblock_need(attempt, reason))
            } else {
                None
            };
            let worker = if lease.worker_chat_id.is_some() {
                ticket_state::FailedWorker::Keep
            } else {
                ticket_state::FailedWorker::Detach(None)
            };
            let Some(updated) = self.record_ticket_failure(&ticket, need, worker, reason, Some((&lease, DISPATCH_RELEASED)))? else {
                continue;
            };
            let outcome = if updated.status == TicketStatus::Todo {
                Recovery::Requeued { ticket_id: lease.ticket_id, attempt }
            } else {
                Recovery::Waiting { ticket_id: lease.ticket_id, attempt, chat_id: lease.worker_chat_id }
            };
            recovered.push(outcome);
        }
        Ok(recovered)
    }

    /// Count the attempts a ticket went through.
    pub fn dispatch_count(&self, ticket_id: &str) -> Result<u32> {
        self.with(|conn| {
            let count: i64 = conn.query_row(
                "SELECT COUNT(*) FROM ticket_dispatches WHERE ticket_id = ?1",
                [ticket_id],
                |row| row.get(0),
            )?;
            Ok(count as u32)
        })
    }

    // ---- worktrees ---------------------------------------------------------

    /// Write down a worktree a dispatch made.
    ///
    /// The ledger learns about a worktree before anything else uses it, so a
    /// crash from here on leaves a checkout the cleanup can still find.
    pub fn record_worktree(
        &self,
        ticket_id: &str,
        attempt_key: Option<&str>,
        repo_path: &str,
        worktree: &WorktreeRef,
        base_branch: &str,
        base_sha: Option<&str>,
    ) -> Result<()> {
        self.with(|conn| {
            let now = Utc::now().timestamp();
            conn.execute(
                "INSERT INTO bot_worktrees (ticket_id, attempt_key, repo_path, path, branch,
                     base_branch, base_sha, state, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9)
                 ON CONFLICT(path) DO UPDATE SET
                     base_sha = COALESCE(excluded.base_sha, bot_worktrees.base_sha),
                     state = excluded.state,
                     attempt_key = excluded.attempt_key,
                     updated_at = excluded.updated_at",
                params![
                    ticket_id,
                    attempt_key,
                    repo_path,
                    worktree.path,
                    worktree.branch,
                    base_branch,
                    base_sha,
                    WORKTREE_ACTIVE,
                    now,
                ],
            )?;
            Ok(())
        })
    }

    /// The worktrees a Bot's dispatches made.
    pub fn worktrees(&self, state: Option<&str>) -> Result<Vec<BotWorktree>> {
        self.with(|conn| {
            let mut statement = conn.prepare(
                "SELECT id, ticket_id, attempt_key, repo_path, path, branch, base_branch, base_sha, state,
                        created_at, updated_at
                 FROM bot_worktrees
                 WHERE (?1 IS NULL OR state = ?1)
                 ORDER BY path",
            )?;
            Ok(statement
                .query_map([state], read_worktree_row)?
                .collect::<std::result::Result<Vec<_>, _>>()?)
        })
    }

    /// One worktree, by path.
    pub fn worktree(&self, path: &str) -> Result<Option<BotWorktree>> {
        self.with(|conn| {
            conn.query_row(
                "SELECT id, ticket_id, attempt_key, repo_path, path, branch, base_branch, base_sha, state,
                        created_at, updated_at
                 FROM bot_worktrees WHERE path = ?1",
                [path],
                read_worktree_row,
            )
            .optional()
            .map_err(StoreError::from)
        })
    }

    /// The worktrees no live ticket owns: the ticket is gone or closed.
    pub fn orphan_worktrees(&self) -> Result<Vec<BotWorktree>> {
        self.with(|conn| {
            let mut statement = conn.prepare(
                "SELECT w.id, w.ticket_id, w.attempt_key, w.repo_path, w.path, w.branch,
                        w.base_branch, w.base_sha, w.state, w.created_at, w.updated_at
                 FROM bot_worktrees w
                 LEFT JOIN tickets t ON t.id = w.ticket_id
                 WHERE w.state IN (?1, ?2)
                   AND (t.id IS NULL OR t.status IN ('done', 'cancelled'))
                 ORDER BY w.path",
            )?;
            Ok(statement
                .query_map(params![WORKTREE_ACTIVE, WORKTREE_PENDING_CLEANUP], read_worktree_row)?
                .collect::<std::result::Result<Vec<_>, _>>()?)
        })
    }

    /// Move a worktree to another state (`pending_cleanup`, `cleaned`).
    pub fn set_worktree_state(&self, path: &str, state: &str) -> Result<()> {
        self.with(|conn| {
            conn.execute(
                "UPDATE bot_worktrees SET state = ?2, updated_at = ?3 WHERE path = ?1",
                params![path, state, Utc::now().timestamp()],
            )?;
            Ok(())
        })
    }

    /// Rewrite a ticket's words — what the Bot learned after talking to the
    /// person, or a title it sharpened. Status is not touched.
    pub fn update_ticket_text(
        &self,
        ticket_id: &str,
        title: Option<&str>,
        brief: Option<&str>,
        done_means: Option<&str>,
    ) -> Result<Ticket> {
        self.with(|conn| {
            let transaction = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let current = transaction.query_row("SELECT * FROM tickets WHERE id = ?1", [ticket_id], read_ticket_row)
                .optional()?.ok_or_else(|| StoreError::NoSuchTicket(ticket_id.into()))?;
            if current.goal_revision > 0 && (brief.is_some_and(|brief| brief != current.brief)
                || done_means.is_some_and(|acceptance| acceptance != current.done_means))
            {
                return Err(StoreError::Invalid("use AmendGoal to change a verified goal".into()));
            }
            transaction.execute(
                "UPDATE tickets SET title = COALESCE(?2, title),
                     brief = COALESCE(?3, brief),
                     done_means = COALESCE(?4, done_means),
                     updated_at = ?5
                 WHERE id = ?1",
                params![
                    ticket_id,
                    title,
                    brief,
                    done_means,
                    Utc::now().timestamp()
                ],
            )?;
            let ticket = transaction.query_row("SELECT * FROM tickets WHERE id = ?1", [ticket_id], read_ticket_row)?;
            transaction.commit()?;
            Ok(ticket)
        })
    }

    /// Find the ticket a worker chat is running, if it is running one.
    pub fn ticket_for_worker_chat(&self, chat_id: &str) -> Result<Option<Ticket>> {
        self.with(|conn| {
            conn.query_row(
                "SELECT * FROM tickets WHERE worker_chat_id = ?1
                 ORDER BY updated_at DESC LIMIT 1",
                [chat_id],
                read_ticket_row,
            )
            .optional()
            .map_err(StoreError::from)
        })
    }

    pub fn append_event(&self, event: &TicketEvent) -> Result<i64> {
        self.with(|conn| insert_event(conn, event))
    }

    pub fn events(&self, ticket_id: &str) -> Result<Vec<TicketEvent>> {
        self.with(|conn| {
            let mut statement = conn.prepare(
                "SELECT id, ticket_id, at, kind, actor, data FROM ticket_events
                 WHERE ticket_id = ?1 ORDER BY id",
            )?;
            let events = statement
                .query_map([ticket_id], |row| {
                    Ok(TicketEvent {
                        id: row.get(0)?,
                        ticket_id: row.get(1)?,
                        at: timestamp(row.get::<_, i64>(2)?),
                        kind: row.get(3)?,
                        actor: row.get(4)?,
                        data: serde_json::from_str(&row.get::<_, String>(5)?)
                            .unwrap_or(serde_json::Value::Null),
                    })
                })?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            Ok(events)
        })
    }

    /// Everything waiting on a person, across Bots, oldest first.
    pub fn inbox(&self) -> Result<Vec<Ticket>> {
        self.with(|conn| {
            let mut statement = conn.prepare(
                "SELECT * FROM tickets WHERE status = 'waiting'
                 AND NOT (completion_policy = 'verified-pull-request'
                    AND COALESCE(need_kind, '') = 'external' AND need_source = 'delivery')
                 ORDER BY updated_at ASC",
            )?;
            Ok(statement
                .query_map([], read_ticket_row)?
                .collect::<std::result::Result<Vec<_>, _>>()?)
        })
    }

    /// The board's short rows for one Bot, or every Bot when `bot_id` is None.
    pub fn ticket_summaries(&self, bot_id: Option<&str>) -> Result<Vec<TicketSummary>> {
        let tickets = match bot_id {
            Some(bot_id) => self.tickets(bot_id, None)?,
            None => self.all_tickets()?,
        };
        let deliveries: std::collections::HashMap<String, String> = self.with(|conn| {
            let mut statement = conn.prepare(
                "SELECT ticket_id, pull_request FROM bot_delivery WHERE pull_request IS NOT NULL AND pull_request <> ''",
            )?;
            let rows = statement
                .query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))?;
            let mut map = std::collections::HashMap::new();
            for row in rows {
                let (id, url) = row?;
                map.insert(id, url);
            }
            Ok(map)
        })?;
        Ok(tickets
            .into_iter()
            .map(|ticket| {
                let pull_request = ticket
                    .result
                    .as_ref()
                    .and_then(|result| result.pull_request.as_deref())
                    .and_then(nia_proto::bot::real_pull_request_url)
                    .or_else(|| {
                        deliveries
                            .get(&ticket.id)
                            .and_then(|url| nia_proto::bot::real_pull_request_url(url))
                    });
                TicketSummary {
                    id: ticket.id,
                    bot_id: ticket.bot_id,
                    number: ticket.number,
                    title: ticket.title,
                    status: ticket.status,
                    alias: ticket.project.alias,
                    need_kind: ticket.need.as_ref().map(|need| need.kind),
                    need_note: ticket
                        .need
                        .as_ref()
                        .map(|need| need.note.clone())
                        .filter(|note| !note.trim().is_empty()),
                    pull_request,
                    worker_chat_id: ticket.worker_chat_id.clone(),
                    archived: ticket.archived,
                    updated_at: ticket.updated_at,
                    device_id: None,
                }
            })
            .collect())
    }

    /// The inbox's short rows.
    pub fn inbox_items(&self) -> Result<Vec<InboxItem>> {
        let bots = self.bots()?;
        let names: std::collections::HashMap<String, String> =
            bots.into_iter().map(|bot| (bot.id, bot.name)).collect();
        Ok(self
            .inbox()?
            .into_iter()
            .filter_map(|ticket| {
                Some(InboxItem {
                    ticket_id: ticket.id,
                    bot_id: ticket.bot_id.clone(),
                    bot_name: names.get(&ticket.bot_id)?.clone(),
                    number: ticket.number,
                    title: ticket.title,
                    need: ticket.need?,
                    updated_at: ticket.updated_at,
                })
            })
            .collect())
    }

    /// Insert or replace a Channel binding. The platform conversation is
    /// unique, so one conversation cannot silently route to two Bots.
    pub fn upsert_channel_binding(&self, binding: &crate::channel::ChannelBinding) -> Result<()> {
        let now = Utc::now().timestamp();
        let allowed = serde_json::to_string(&binding.allowed_users)
            .map_err(|error| StoreError::Invalid(error.to_string()))?;
        let admins = serde_json::to_string(&binding.admin_users)
            .map_err(|error| StoreError::Invalid(error.to_string()))?;
        self.with(|conn| {
            conn.execute(
                "INSERT INTO channel_bindings
                 (id, bot_id, channel, tenant_id, conversation_id, app_id, app_secret, credentials_configured, mode, enabled,
                  allowed_users, admin_users, default_project, default_branch,
                  notify_progress, notify_delivery, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?17)
                 ON CONFLICT(id) DO UPDATE SET
                   bot_id=excluded.bot_id, channel=excluded.channel,
                   tenant_id=excluded.tenant_id, conversation_id=excluded.conversation_id,
                   app_id=COALESCE(excluded.app_id, channel_bindings.app_id),
                   app_secret=COALESCE(excluded.app_secret, channel_bindings.app_secret),
                   credentials_configured=CASE WHEN excluded.app_secret IS NOT NULL THEN 1 ELSE channel_bindings.credentials_configured END,
                   mode=excluded.mode, enabled=excluded.enabled,
                   allowed_users=excluded.allowed_users, admin_users=excluded.admin_users,
                   default_project=excluded.default_project, default_branch=excluded.default_branch,
                   notify_progress=excluded.notify_progress, notify_delivery=excluded.notify_delivery,
                   updated_at=excluded.updated_at",
                params![
                    binding.id,
                    binding.bot_id,
                    binding.channel.as_str(),
                    binding.tenant_id,
                    binding.conversation_id,
                    binding.app_id,
                    binding.app_secret,
                    binding.credentials_configured,
                    binding.mode.as_str(),
                    binding.enabled,
                    allowed,
                    admins,
                    binding.default_project,
                    binding.default_branch,
                    binding.notify_progress,
                    binding.notify_delivery,
                    now,
                ],
            )?;
            Ok(())
        })
    }

    pub fn channel_bindings(&self, bot_id: &str) -> Result<Vec<crate::channel::ChannelBinding>> {
        self.with(|conn| {
            let mut statement = conn.prepare("SELECT id, bot_id, channel, tenant_id, conversation_id, app_id, app_secret, credentials_configured, mode, enabled, allowed_users, admin_users, default_project, default_branch, notify_progress, notify_delivery, created_at, updated_at FROM channel_bindings WHERE bot_id = ?1 ORDER BY id")?;
            let rows = statement.query_map([bot_id], |row| {
                let channel: String = row.get(2)?;
                let mode: String = row.get(8)?;
                let parse = |error: String| rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, error.into());
                let channel = match channel.as_str() { "feishu" => crate::channel::ChannelKind::Feishu, _ => return Err(parse("unknown channel".into())) };
                let mode = match mode.as_str() { "mention" => crate::channel::ChannelMode::Mention, "all" => crate::channel::ChannelMode::All, "direct" => crate::channel::ChannelMode::Direct, _ => return Err(parse("unknown mode".into())) };
                let allowed: String = row.get(10)?;
                let admins: String = row.get(11)?;
                Ok(crate::channel::ChannelBinding { id: row.get(0)?, bot_id: row.get(1)?, channel, tenant_id: row.get(3)?, conversation_id: row.get(4)?, app_id: row.get(5)?, app_secret: row.get(6)?, credentials_configured: row.get(7)?, mode, enabled: row.get(9)?, allowed_users: serde_json::from_str(&allowed).unwrap_or_default(), admin_users: serde_json::from_str(&admins).unwrap_or_default(), default_project: row.get(12)?, default_branch: row.get(13)?, notify_progress: row.get(14)?, notify_delivery: row.get(15)?, created_at: timestamp(row.get(16)?), updated_at: timestamp(row.get(17)?) })
            })?;
            Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
        })
    }

    pub fn all_channel_bindings(&self) -> Result<Vec<crate::channel::ChannelBinding>> {
        self.with(|conn| {
            let mut statement = conn.prepare("SELECT id, bot_id, channel, tenant_id, conversation_id, app_id, app_secret, credentials_configured, mode, enabled, allowed_users, admin_users, default_project, default_branch, notify_progress, notify_delivery, created_at, updated_at FROM channel_bindings ORDER BY id")?;
            let rows = statement.query_map([], |row| {
                let channel: String = row.get(2)?;
                let mode: String = row.get(8)?;
                let parse = |error: String| rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, error.into());
                let channel = match channel.as_str() { "feishu" => crate::channel::ChannelKind::Feishu, _ => return Err(parse("unknown channel".into())) };
                let mode = match mode.as_str() { "mention" => crate::channel::ChannelMode::Mention, "all" => crate::channel::ChannelMode::All, "direct" => crate::channel::ChannelMode::Direct, _ => return Err(parse("unknown mode".into())) };
                let allowed: String = row.get(10)?;
                let admins: String = row.get(11)?;
                Ok(crate::channel::ChannelBinding { id: row.get(0)?, bot_id: row.get(1)?, channel, tenant_id: row.get(3)?, conversation_id: row.get(4)?, app_id: row.get(5)?, app_secret: row.get(6)?, credentials_configured: row.get(7)?, mode, enabled: row.get(9)?, allowed_users: serde_json::from_str(&allowed).unwrap_or_default(), admin_users: serde_json::from_str(&admins).unwrap_or_default(), default_project: row.get(12)?, default_branch: row.get(13)?, notify_progress: row.get(14)?, notify_delivery: row.get(15)?, created_at: timestamp(row.get(16)?), updated_at: timestamp(row.get(17)?) })
            })?;
            Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
        })
    }

    pub fn set_channel_binding_enabled(&self, binding_id: &str, enabled: bool) -> Result<bool> {
        self.with(|conn| Ok(conn.execute(
            "UPDATE channel_bindings SET enabled = ?2, updated_at = ?3 WHERE id = ?1",
            params![binding_id, enabled, Utc::now().timestamp()],
        )? > 0))
    }

    /// Delete a Channel binding and drop the messages / events still tied to
    /// it. Removing the row alone would leave the outbox retrying delivery
    /// for a conversation that no longer exists.
    pub fn delete_channel_binding(&self, binding_id: &str, bot_id: &str) -> Result<bool> {
        self.with(|conn| {
            let tx = conn.unchecked_transaction()?;
            tx.execute(
                "DELETE FROM bot_outbox WHERE binding_id = ?1 AND delivered_at IS NULL",
                [binding_id],
            )?;
            tx.execute("DELETE FROM inbound_events WHERE binding_id = ?1", [binding_id])?;
            let deleted = tx.execute(
                "DELETE FROM channel_bindings WHERE id = ?1 AND bot_id = ?2",
                params![binding_id, bot_id],
            )? > 0;
            tx.commit()?;
            Ok(deleted)
        })
    }

    pub fn bot_id_for_channel_binding(&self, binding_id: &str) -> Result<Option<String>> {
        self.with(|conn| Ok(conn.query_row(
            "SELECT bot_id FROM channel_bindings WHERE id = ?1 AND enabled = 1",
            [binding_id], |row| row.get(0),
        ).optional()?))
    }

    // ---- Channel sessions, turns and topic bindings ---------------------

    pub fn channel_session_for_bot(&self, bot_id: &str) -> Result<Option<crate::channel::ChannelSession>> {
        self.with(|conn| {
            Ok(conn
                .query_row(
                    "SELECT chat_id, bot_id, channel, created_at, updated_at
                     FROM channel_sessions WHERE bot_id = ?1",
                    [bot_id],
                    read_channel_session_row,
                )
                .optional()?)
        })
    }

    pub fn channel_session(&self, chat_id: &str) -> Result<Option<crate::channel::ChannelSession>> {
        self.with(|conn| {
            Ok(conn
                .query_row(
                    "SELECT chat_id, bot_id, channel, created_at, updated_at
                     FROM channel_sessions WHERE chat_id = ?1",
                    [chat_id],
                    read_channel_session_row,
                )
                .optional()?)
        })
    }

    /// Register a Bot's dedicated Channel session. Idempotent per Bot: the
    /// first chat wins so a retry can never split one Bot's Channel history.
    pub fn insert_channel_session(
        &self,
        bot_id: &str,
        channel: crate::channel::ChannelKind,
        chat_id: &str,
    ) -> Result<crate::channel::ChannelSession> {
        let now = Utc::now().timestamp();
        self.with(|conn| {
            conn.execute(
                "INSERT OR IGNORE INTO channel_sessions (chat_id, bot_id, channel, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?4)",
                params![chat_id, bot_id, channel.as_str(), now],
            )?;
            Ok(conn.query_row(
                "SELECT chat_id, bot_id, channel, created_at, updated_at
                 FROM channel_sessions WHERE bot_id = ?1",
                [bot_id],
                read_channel_session_row,
            )?)
        })
    }

    // ---- Heartbeat session -----------------------------------------------

    pub fn heartbeat_session_for_bot(&self, bot_id: &str) -> Result<Option<String>> {
        self.with(|conn| {
            Ok(conn
                .query_row(
                    "SELECT chat_id FROM heartbeat_sessions WHERE bot_id = ?1",
                    [bot_id],
                    |row| row.get(0),
                )
                .optional()?)
        })
    }

    /// Every registered heartbeat session and the Bot that owns it.
    pub fn all_heartbeat_sessions(&self) -> Result<Vec<(String, String)>> {
        self.with(|conn| {
            let mut statement = conn.prepare(
                "SELECT chat_id, bot_id FROM heartbeat_sessions ORDER BY created_at, chat_id",
            )?;
            let rows = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()
                .map_err(Into::into)
        })
    }

    pub fn heartbeat_session(&self, chat_id: &str) -> Result<Option<String>> {
        self.with(|conn| {
            Ok(conn
                .query_row(
                    "SELECT bot_id FROM heartbeat_sessions WHERE chat_id = ?1",
                    [chat_id],
                    |row| row.get(0),
                )
                .optional()?)
        })
    }

    /// Register a Bot's dedicated heartbeat session. Idempotent per Bot: the
    /// first chat wins so a retry can never split one Bot's heartbeat history.
    pub fn insert_heartbeat_session(&self, bot_id: &str, chat_id: &str) -> Result<String> {
        let now = Utc::now().timestamp();
        self.with(|conn| {
            conn.execute(
                "INSERT OR IGNORE INTO heartbeat_sessions (chat_id, bot_id, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?3)",
                params![chat_id, bot_id, now],
            )?;
            Ok(conn.query_row(
                "SELECT chat_id FROM heartbeat_sessions WHERE bot_id = ?1",
                [bot_id],
                |row| row.get(0),
            )?)
        })
    }

    pub fn record_channel_turn(&self, turn: &crate::channel::ChannelTurn) -> Result<()> {
        self.with(|conn| {
            conn.execute(
                "INSERT OR REPLACE INTO channel_turns
                 (queued_id, chat_id, bot_id, binding_id, conversation_id, thread_id,
                  topic_id, external_message_id, sender_id, created_at, replied_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                params![
                    turn.queued_id,
                    turn.chat_id,
                    turn.bot_id,
                    turn.binding_id,
                    turn.conversation_id,
                    turn.thread_id,
                    turn.topic_id,
                    turn.external_message_id,
                    turn.sender_id,
                    turn.created_at.timestamp(),
                    turn.replied_at.map(|at| at.timestamp()),
                ],
            )?;
            Ok(())
        })
    }

    pub fn channel_turn(&self, queued_id: &str) -> Result<Option<crate::channel::ChannelTurn>> {
        self.with(|conn| {
            Ok(conn
                .query_row(
                    "SELECT queued_id, chat_id, bot_id, binding_id, conversation_id,
                            thread_id, topic_id, external_message_id, sender_id,
                            created_at, replied_at
                     FROM channel_turns WHERE queued_id = ?1",
                    [queued_id],
                    read_channel_turn_row,
                )
                .optional()?)
        })
    }

    /// The newest Channel message recorded for a binding. Used to recover a
    /// delivery conversation for direct bindings (which have no fixed group
    /// chat id) when the reporter sends a ticket notice.
    pub fn last_channel_turn_for_binding(&self, binding_id: &str) -> Result<Option<crate::channel::ChannelTurn>> {
        self.with(|conn| {
            Ok(conn
                .query_row(
                    "SELECT queued_id, chat_id, bot_id, binding_id, conversation_id,
                            thread_id, topic_id, external_message_id, sender_id,
                            created_at, replied_at
                     FROM channel_turns WHERE binding_id = ?1
                     ORDER BY created_at DESC, rowid DESC LIMIT 1",
                    [binding_id],
                    read_channel_turn_row,
                )
                .optional()?)
        })
    }

    pub fn mark_channel_turn_replied(&self, queued_id: &str) -> Result<()> {
        self.with(|conn| {
            conn.execute(
                "UPDATE channel_turns SET replied_at = ?2
                 WHERE queued_id = ?1 AND replied_at IS NULL",
                params![queued_id, Utc::now().timestamp()],
            )?;
            Ok(())
        })
    }

    /// Bind one Feishu topic to a ticket once. Every topic key (thread id,
    /// root id, origin message id) resolves to the same row; repeated calls
    /// for the same ticket are idempotent.
    pub fn bind_topic(
        &self,
        binding_id: &str,
        bot_id: &str,
        conversation_id: &str,
        topic_id: Option<&str>,
        root_id: Option<&str>,
        origin_message_id: &str,
        ticket_id: &str,
    ) -> Result<crate::channel::TopicBinding> {
        let now = Utc::now().timestamp();
        let keys: Vec<&str> = [topic_id, root_id, Some(origin_message_id)]
            .into_iter()
            .flatten()
            .map(str::trim)
            .filter(|key| !key.is_empty())
            .collect();
        self.with(|conn| {
            let transaction = conn.transaction()?;
            let existing: Option<String> = transaction
                .query_row(
                    "SELECT id FROM topic_bindings WHERE ticket_id = ?1",
                    [ticket_id],
                    |row| row.get(0),
                )
                .optional()?;
            let id = match existing {
                Some(id) => id,
                None => {
                    let id = format!("tb_{}", uuid::Uuid::new_v4());
                    transaction.execute(
                        "INSERT INTO topic_bindings
                         (id, bot_id, binding_id, conversation_id, topic_id, root_id,
                          origin_message_id, ticket_id, created_at, updated_at)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9)",
                        params![
                            id,
                            bot_id,
                            binding_id,
                            conversation_id,
                            topic_id,
                            root_id,
                            origin_message_id,
                            ticket_id,
                            now,
                        ],
                    )?;
                    id
                }
            };
            for key in keys {
                // A topic whose previous ticket closed can be rebound to the
                // new ticket opened from it; the newest binding owns the alias.
                transaction.execute(
                    "INSERT INTO topic_aliases
                     (binding_id, conversation_id, alias, topic_binding_id, created_at)
                     VALUES (?1, ?2, ?3, ?4, ?5)
                     ON CONFLICT(binding_id, conversation_id, alias)
                     DO UPDATE SET topic_binding_id = excluded.topic_binding_id,
                                   created_at = excluded.created_at",
                    params![binding_id, conversation_id, key, id, now],
                )?;
            }
            transaction.commit()?;
            Ok(conn.query_row(
                "SELECT id, bot_id, binding_id, conversation_id, topic_id, root_id,
                        origin_message_id, ticket_id, created_at, updated_at
                 FROM topic_bindings WHERE id = ?1",
                [id],
                read_topic_binding_row,
            )?)
        })
    }

    pub fn topic_binding_for_ticket(&self, ticket_id: &str) -> Result<Option<crate::channel::TopicBinding>> {
        self.with(|conn| {
            Ok(conn
                .query_row(
                    "SELECT id, bot_id, binding_id, conversation_id, topic_id, root_id,
                            origin_message_id, ticket_id, created_at, updated_at
                     FROM topic_bindings WHERE ticket_id = ?1",
                    [ticket_id],
                    read_topic_binding_row,
                )
                .optional()?)
        })
    }

    /// Resolve a Feishu topic by any of its keys, in caller priority order
    /// (topic id, root message, message id). Aliases are scoped to one
    /// binding + conversation so two chats can never collide.
    pub fn topic_binding_for_keys(
        &self,
        binding_id: &str,
        conversation_id: &str,
        keys: &[Option<&str>],
    ) -> Result<Option<crate::channel::TopicBinding>> {
        self.with(|conn| {
            let mut statement = conn.prepare(
                "SELECT t.id, t.bot_id, t.binding_id, t.conversation_id, t.topic_id,
                        t.root_id, t.origin_message_id, t.ticket_id, t.created_at, t.updated_at
                 FROM topic_aliases a JOIN topic_bindings t ON t.id = a.topic_binding_id
                 WHERE a.binding_id = ?1 AND a.conversation_id = ?2 AND a.alias = ?3",
            )?;
            for key in keys.iter().flatten() {
                let key = key.trim();
                if key.is_empty() {
                    continue;
                }
                if let Some(binding) = statement
                    .query_row(params![binding_id, conversation_id, key], read_topic_binding_row)
                    .optional()?
                {
                    return Ok(Some(binding));
                }
            }
            Ok(None)
        })
    }

    pub fn channel_binding(&self, binding_id: &str) -> Result<Option<crate::channel::ChannelBinding>> {
        self.with(|conn| {
            let mut statement = conn.prepare("SELECT id, bot_id, channel, tenant_id, conversation_id, app_id, app_secret, credentials_configured, mode, enabled, allowed_users, admin_users, default_project, default_branch, notify_progress, notify_delivery, created_at, updated_at FROM channel_bindings WHERE id = ?1")?;
            Ok(statement.query_row([binding_id], |row| {
                let channel: String = row.get(2)?;
                let mode: String = row.get(8)?;
                let parse = |error: String| rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, error.into());
                let channel = match channel.as_str() { "feishu" => crate::channel::ChannelKind::Feishu, _ => return Err(parse("unknown channel".into())) };
                let mode = match mode.as_str() { "mention" => crate::channel::ChannelMode::Mention, "all" => crate::channel::ChannelMode::All, "direct" => crate::channel::ChannelMode::Direct, _ => return Err(parse("unknown mode".into())) };
                let allowed: String = row.get(10)?;
                let admins: String = row.get(11)?;
                Ok(crate::channel::ChannelBinding { id: row.get(0)?, bot_id: row.get(1)?, channel, tenant_id: row.get(3)?, conversation_id: row.get(4)?, app_id: row.get(5)?, app_secret: row.get(6)?, credentials_configured: row.get(7)?, mode, enabled: row.get(9)?, allowed_users: serde_json::from_str(&allowed).unwrap_or_default(), admin_users: serde_json::from_str(&admins).unwrap_or_default(), default_project: row.get(12)?, default_branch: row.get(13)?, notify_progress: row.get(14)?, notify_delivery: row.get(15)?, created_at: timestamp(row.get(16)?), updated_at: timestamp(row.get(17)?) })
            }).optional()?)
        })
    }

    pub fn binding_belongs_to_bot(&self, binding_id: &str, bot_id: &str) -> Result<bool> {
        self.with(|conn| Ok(conn.query_row(
            "SELECT 1 FROM channel_bindings WHERE id = ?1 AND bot_id = ?2",
            params![binding_id, bot_id], |row| row.get::<_, i64>(0),
        ).optional()?.is_some()))
    }

    /// Queue an outbound message exactly once by its idempotency key.
    pub fn enqueue_outbox(&self, message: &crate::channel::OutboundMessage) -> Result<bool> {
        self.enqueue_traced_outbox(message, None, None)
    }

    pub fn enqueue_traced_outbox(
        &self,
        message: &crate::channel::OutboundMessage,
        trace: Option<&str>,
        ticket: Option<&str>,
    ) -> Result<bool> {
        let payload = serde_json::to_string(message)
            .map_err(|error| StoreError::Invalid(error.to_string()))?;
        let changed = self.with(|conn| {
            Ok(conn.execute(
                "INSERT OR IGNORE INTO bot_outbox
                 (binding_id, idempotency_key, kind, payload, created_at, next_attempt_at, activity_trace, activity_ticket)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?5, ?6, ?7)",
                params![
                    message.binding_id,
                    message.idempotency_key,
                    message.kind,
                    payload,
                    Utc::now().timestamp(),
                    trace,
                    ticket,
                ],
            )?)
        })?;
        Ok(changed == 1)
    }

    /// Record an inbound event once. `true` means the caller owns processing
    /// this event; `false` means it was already seen.
    pub fn claim_inbound_event(
        &self,
        event: &crate::channel::InboundEvent,
    ) -> Result<bool> {
        let inserted = self.with(|conn| {
            Ok(conn.execute(
                "INSERT INTO inbound_events (event_id, binding_id, received_at)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT(event_id) DO UPDATE SET
                   binding_id=excluded.binding_id, received_at=excluded.received_at,
                   state='received', error=NULL
                 WHERE inbound_events.state = 'failed'",
                params![event.event_id, event.binding_id, event.received_at.timestamp()],
            )?)
        })?;
        Ok(inserted == 1)
    }

    /// Check binding admission without touching the LLM or creating a ticket.
    ///
    /// In addition to the binding's normal rules, an explicitly allow-listed
    /// user may continue a Feishu topic that is already bound to a live
    /// ticket without repeating @Bot (router-agent's allowUnaddressed rule).
    pub fn admits_inbound_event(&self, event: &crate::channel::InboundEvent) -> Result<bool> {
        let Some(binding) = self.channel_binding(&event.binding_id)? else {
            return Ok(false);
        };
        if !(binding.conversation_id.is_empty()
            || binding.conversation_id == event.reply_target.conversation_id)
            || !event
                .tenant_id
                .as_deref()
                .is_none_or(|tenant| tenant == binding.tenant_id)
        {
            return Ok(false);
        }
        if binding.admits(event) {
            return Ok(true);
        }
        // Only the mention requirement is relaxed, and only for an active
        // bound topic whose participants are already trusted by this binding.
        if binding.mode != crate::channel::ChannelMode::Mention
            || event.direct
            || !binding.enabled
        {
            return Ok(false);
        }
        let trusted = binding.admin_users.iter().any(|id| id == &event.sender.id)
            || binding.allowed_users.iter().any(|id| id == &event.sender.id);
        if !trusted {
            return Ok(false);
        }
        let keys = [
            event.reply_target.topic_id.as_deref(),
            event.reply_target.thread_id.as_deref(),
            event.reply_target.message_id.as_deref(),
        ];
        self.with(|conn| {
            for key in keys.into_iter().flatten().map(str::trim).filter(|key| !key.is_empty()) {
                let live: Option<i64> = conn
                    .query_row(
                        "SELECT 1 FROM topic_aliases a
                         JOIN topic_bindings t ON t.id = a.topic_binding_id
                         JOIN tickets k ON k.id = t.ticket_id
                         WHERE a.binding_id = ?1 AND a.conversation_id = ?2 AND a.alias = ?3
                           AND k.status NOT IN ('done','cancelled')
                         LIMIT 1",
                        params![event.binding_id, event.reply_target.conversation_id, key],
                        |row| row.get(0),
                    )
                    .optional()?;
                if live.is_some() {
                    return Ok(true);
                }
            }
            Ok(false)
        })
    }

    pub fn memory_candidate(&self, candidate_id: &str) -> Result<Option<crate::memory::MemoryCandidate>> {
        self.with(|conn| {
            Ok(conn.query_row(
                "SELECT id, bot_id, source_ticket, kind, fact, evidence, confidence, sensitive, review, created_at FROM bot_memory_candidates WHERE id = ?1",
                [candidate_id],
                |row| {
                    let kind: String = row.get(3)?;
                    let review: String = row.get(8)?;
                    let kind = serde_json::from_str(&format!("\"{kind}\"")).map_err(|error| rusqlite::Error::FromSqlConversionFailure(3, rusqlite::types::Type::Text, Box::new(error)))?;
                    let review = serde_json::from_str(&format!("\"{review}\"")).map_err(|error| rusqlite::Error::FromSqlConversionFailure(8, rusqlite::types::Type::Text, Box::new(error)))?;
                    let evidence: String = row.get(5)?;
                    Ok(crate::memory::MemoryCandidate {
                        id: row.get(0)?, bot_id: row.get(1)?, source_ticket: row.get(2)?, kind,
                        fact: row.get(4)?, evidence: serde_json::from_str(&evidence).unwrap_or_default(),
                        confidence: row.get(6)?, sensitive: row.get(7)?, review,
                        created_at: timestamp(row.get(9)?),
                    })
                },
            ).optional()?)
        })
    }

    /// Mark a claimed inbound event as processed or failed for inspection and
    /// later recovery.
    pub fn finish_inbound_event(&self, event_id: &str, state: &str, error: Option<&str>) -> Result<()> {
        self.with(|conn| {
            conn.execute(
                "UPDATE inbound_events SET state = ?2, error = ?3 WHERE event_id = ?1",
                params![event_id, state, error],
            )?;
            Ok(())
        })
    }

    pub fn due_outbox(&self, now: DateTime<Utc>, limit: u32) -> Result<Vec<crate::channel::OutboxItem>> {
        self.with(|conn| {
            let mut statement = conn.prepare(
                "SELECT id, payload, attempts, activity_trace, activity_ticket FROM bot_outbox
                 WHERE delivered_at IS NULL AND dead_lettered_at IS NULL AND next_attempt_at <= ?1
                   AND (claimed_until IS NULL OR claimed_until <= ?1)
                   AND NOT EXISTS (
                       SELECT 1 FROM bot_channel_health h JOIN channel_bindings b ON b.id = h.binding_id
                       WHERE h.binding_id = bot_outbox.binding_id AND h.state = 'configuration'
                         AND h.binding_updated_at = b.updated_at
                   )
                 ORDER BY id LIMIT ?2",
            )?;
            let rows = statement.query_map(params![now.timestamp(), limit], |row| {
                let payload: String = row.get(1)?;
                let message = serde_json::from_str(&payload)
                    .map_err(|error| rusqlite::Error::FromSqlConversionFailure(
                        payload.len(), rusqlite::types::Type::Text, Box::new(error)))?;
                Ok(crate::channel::OutboxItem {
                    id: row.get(0)?,
                    message,
                    attempts: row.get(2)?,
                    activity_trace: row.get(3)?,
                    activity_ticket: row.get(4)?,
                })
            })?;
            Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
        })
    }

    /// Claim one due message for a delivery worker.  The short lease prevents
    /// two supervisor tasks from sending the same platform message while the
    /// provider call is in flight.  The idempotency key remains the final
    /// protection at the platform boundary.
    pub fn claim_outbox(&self, id: i64, token: &str, until: DateTime<Utc>) -> Result<bool> {
        self.with(|conn| Ok(conn.execute(
            "UPDATE bot_outbox SET claim_token = ?2, claimed_until = ?3
             WHERE id = ?1 AND delivered_at IS NULL AND dead_lettered_at IS NULL
               AND next_attempt_at <= ?4 AND (claimed_until IS NULL OR claimed_until <= ?4)
               AND NOT EXISTS (
                   SELECT 1 FROM bot_channel_health h JOIN channel_bindings b ON b.id = h.binding_id
                   WHERE h.binding_id = bot_outbox.binding_id AND h.state = 'configuration'
                     AND h.binding_updated_at = b.updated_at
               )",
            params![id, token, until.timestamp(), Utc::now().timestamp()],
        )? > 0))
    }

    pub fn mark_outbox_delivered(&self, id: i64, at: DateTime<Utc>) -> Result<()> {
        self.with(|conn| {
            conn.execute("UPDATE bot_outbox SET delivered_at = ?2, claim_token = NULL, claimed_until = NULL WHERE id = ?1", params![id, at.timestamp()])?;
            Ok(())
        })
    }

    pub fn mark_outbox_failed(&self, id: i64, attempts: u32, next_attempt_at: DateTime<Utc>, error: &str, terminal: bool) -> Result<()> {
        self.with(|conn| {
            conn.execute(
                "UPDATE bot_outbox SET attempts = ?2, next_attempt_at = ?3, last_error = ?4,
                    claim_token = NULL, claimed_until = NULL,
                    dead_lettered_at = CASE WHEN ?5 THEN ?6 ELSE dead_lettered_at END
                 WHERE id = ?1",
                params![id, attempts, next_attempt_at.timestamp(), error, terminal, Utc::now().timestamp()],
            )?;
            Ok(())
        })
    }

    pub fn upsert_delivery(&self, record: &crate::delivery::DeliveryRecord) -> Result<()> {
        let record = sanitize_delivery(record.clone());
        let record = &record;
        let stage = serde_json::to_value(record.stage.clone())
            .map_err(|error| StoreError::Invalid(error.to_string()))?;
        self.with(|conn| {
            conn.execute(
                "INSERT INTO bot_delivery
                 (ticket_id, stage, pull_request, ci_passed, review_pending, merged, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT(ticket_id) DO UPDATE SET stage=excluded.stage,
                   pull_request=excluded.pull_request, ci_passed=excluded.ci_passed,
                   review_pending=excluded.review_pending, merged=excluded.merged,
                   updated_at=excluded.updated_at",
                params![record.ticket_id, stage.as_str().unwrap_or("before"), record.pull_request,
                    record.ci_passed, record.review_pending, record.merged, record.updated_at.timestamp()],
            )?;
            Ok(())
        })
    }

    pub fn delivery_record(&self, ticket_id: &str) -> Result<Option<crate::delivery::DeliveryRecord>> {
        self.with(|conn| {
            let row = conn.query_row(
                "SELECT ticket_id, stage, pull_request, ci_passed, review_pending, merged, updated_at FROM bot_delivery WHERE ticket_id = ?1",
                [ticket_id],
                |row| {
                    let stage: String = row.get(1)?;
                    let stage = match stage.as_str() {
                        "before" => crate::delivery::DeliveryStage::Before,
                        "delivery" => crate::delivery::DeliveryStage::Delivery,
                        "monitoring" => crate::delivery::DeliveryStage::Monitoring,
                        "completed" => crate::delivery::DeliveryStage::Completed,
                        "blocked" => crate::delivery::DeliveryStage::Blocked,
                        _ => return Err(rusqlite::Error::InvalidQuery),
                    };
                    Ok(crate::delivery::DeliveryRecord {
                        ticket_id: row.get(0)?, stage, pull_request: row.get(2)?, ci_passed: row.get(3)?,
                        review_pending: row.get(4)?, merged: row.get(5)?, updated_at: timestamp(row.get(6)?),
                    })
                },
            ).optional()?;
            Ok(row.map(sanitize_delivery))
        })
    }

    pub fn claim_delivery_event(&self, event: &crate::delivery::DeliveryEvent) -> Result<bool> {
        let inserted = self.with(|conn| Ok(conn.execute(
            "INSERT OR IGNORE INTO bot_delivery_events (event_id, ticket_id, kind, summary, received_at) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![event.event_id, event.ticket_id, event.kind, event.summary, event.received_at.timestamp()],
        )?))?;
        Ok(inserted == 1)
    }

    pub fn add_memory_candidate(&self, candidate: &crate::memory::MemoryCandidate) -> Result<bool> {
        let evidence = serde_json::to_string(&candidate.evidence)
            .map_err(|error| StoreError::Invalid(error.to_string()))?;
        let kind = serde_json::to_value(candidate.kind)
            .map_err(|error| StoreError::Invalid(error.to_string()))?;
        let review = serde_json::to_value(candidate.review)
            .map_err(|error| StoreError::Invalid(error.to_string()))?;
        let changed = self.with(|conn| {
            Ok(conn.execute(
                "INSERT OR IGNORE INTO bot_memory_candidates
                 (id, bot_id, source_ticket, kind, fact, evidence, confidence, sensitive, review, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![candidate.id, candidate.bot_id, candidate.source_ticket, kind.as_str().unwrap_or("workflow"),
                    candidate.fact, evidence, candidate.confidence, candidate.sensitive,
                    review.as_str().unwrap_or("pending"), candidate.created_at.timestamp()],
            )?)
        })?;
        Ok(changed == 1)
    }

    pub fn add_skill_candidate(&self, candidate: &crate::skill::SkillCandidate) -> Result<bool> {
        crate::skill::validate_candidate(&candidate.name, &candidate.text, &candidate.evidence)
            .map_err(|message| StoreError::Invalid(message.into()))?;
        let evidence = serde_json::to_string(&candidate.evidence)
            .map_err(|error| StoreError::Invalid(error.to_string()))?;
        let changed = self.with(|conn| {
            Ok(conn.execute(
                "INSERT OR IGNORE INTO bot_skill_candidates
                 (id, bot_id, name, text, evidence, source_ticket, review, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'pending', ?7)",
                params![candidate.id, candidate.bot_id, candidate.name, candidate.text,
                    evidence, candidate.source_ticket, candidate.created_at.timestamp()],
            )?)
        })?;
        Ok(changed == 1)
    }

    fn read_skill_candidate_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<crate::skill::SkillCandidate> {
        let review: String = row.get(6)?;
        let evidence: String = row.get(4)?;
        Ok(crate::skill::SkillCandidate {
            id: row.get(0)?, bot_id: row.get(1)?, name: row.get(2)?, text: row.get(3)?,
            evidence: serde_json::from_str(&evidence).unwrap_or_default(),
            source_ticket: row.get(5)?,
            review: crate::skill::SkillReview::parse(&review).unwrap_or(crate::skill::SkillReview::Pending),
            created_at: timestamp(row.get(7)?),
        })
    }

    pub fn skill_candidate(&self, id: &str) -> Result<Option<crate::skill::SkillCandidate>> {
        self.with(|conn| Ok(conn.query_row(
            "SELECT id, bot_id, name, text, evidence, source_ticket, review, created_at
             FROM bot_skill_candidates WHERE id = ?1", [id], Self::read_skill_candidate_row,
        ).optional()?))
    }

    pub fn skill_candidates(&self, bot_id: &str) -> Result<Vec<crate::skill::SkillCandidate>> {
        self.with(|conn| {
            let mut statement = conn.prepare(
                "SELECT id, bot_id, name, text, evidence, source_ticket, review, created_at
                 FROM bot_skill_candidates WHERE bot_id = ?1 ORDER BY created_at DESC, id DESC",
            )?;
            Ok(statement.query_map([bot_id], Self::read_skill_candidate_row)?
                .collect::<std::result::Result<Vec<_>, _>>()?)
        })
    }

    pub fn accept_skill_candidate(&self, id: &str) -> Result<Option<crate::skill::SkillRevision>> {
        self.with(|conn| {
            let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let candidate = tx.query_row(
                "SELECT id, bot_id, name, text, evidence, source_ticket, review, created_at
                 FROM bot_skill_candidates WHERE id = ?1", [id], Self::read_skill_candidate_row,
            ).optional()?;
            let Some(candidate) = candidate.filter(|c| c.review == crate::skill::SkillReview::Pending)
                else { return Ok(None); };
            crate::skill::validate_candidate(&candidate.name, &candidate.text, &candidate.evidence)
                .map_err(|message| StoreError::Invalid(message.into()))?;
            let revision: u32 = tx.query_row(
                "SELECT COALESCE(MAX(revision), 0) + 1 FROM bot_skill_revisions
                 WHERE bot_id = ?1 AND name = ?2",
                params![candidate.bot_id, candidate.name], |row| row.get(0),
            )?;
            let now = Utc::now();
            tx.execute(
                "INSERT INTO bot_skill_revisions
                 (bot_id, name, revision, text, candidate_id, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![candidate.bot_id, candidate.name, revision, candidate.text, candidate.id,
                    now.timestamp()],
            )?;
            let revision_id = tx.last_insert_rowid();
            tx.execute("UPDATE bot_skill_candidates SET review = 'accepted' WHERE id = ?1", [id])?;
            tx.commit()?;
            Ok(Some(crate::skill::SkillRevision {
                id: revision_id, bot_id: candidate.bot_id, name: candidate.name,
                revision, text: candidate.text, candidate_id: candidate.id, created_at: now,
            }))
        })
    }

    pub fn reject_skill_candidate(&self, id: &str) -> Result<bool> {
        self.with(|conn| Ok(conn.execute(
            "UPDATE bot_skill_candidates SET review = 'rejected'
             WHERE id = ?1 AND review = 'pending'", [id],
        )? == 1))
    }

    pub fn active_skill_revisions(&self, bot_id: &str) -> Result<Vec<crate::skill::SkillRevision>> {
        self.with(|conn| {
            let mut statement = conn.prepare(
                "SELECT r.id, r.bot_id, r.name, r.revision, r.text, r.candidate_id, r.created_at
                 FROM bot_skill_revisions r
                 WHERE r.bot_id = ?1
                   AND NOT EXISTS (
                       SELECT 1 FROM bot_skill_retired t
                       WHERE t.bot_id = r.bot_id AND t.name = r.name)
                   AND r.revision = (
                     SELECT MAX(x.revision) FROM bot_skill_revisions x
                     WHERE x.bot_id = r.bot_id AND x.name = r.name)
                 ORDER BY r.name",
            )?;
            Ok(statement.query_map([bot_id], |row| Ok(crate::skill::SkillRevision {
                id: row.get(0)?, bot_id: row.get(1)?, name: row.get(2)?, revision: row.get(3)?,
                text: row.get(4)?, candidate_id: row.get(5)?, created_at: timestamp(row.get(6)?),
            }))?.collect::<std::result::Result<Vec<_>, _>>()?)
        })
    }

    /// Stop a skill from reaching new attempts without deleting its history.
    /// A later accepted candidate or rollback brings the name back.
    pub fn set_skill_retired(&self, bot_id: &str, name: &str, retired: bool) -> Result<bool> {
        self.with(|conn| {
            let changed = if retired {
                conn.execute(
                    "INSERT OR IGNORE INTO bot_skill_retired (bot_id, name, retired_at)
                     VALUES (?1, ?2, ?3)",
                    params![bot_id, name, Utc::now().timestamp()],
                )?
            } else {
                conn.execute(
                    "DELETE FROM bot_skill_retired WHERE bot_id = ?1 AND name = ?2",
                    params![bot_id, name],
                )?
            };
            Ok(changed == 1)
        })
    }

    /// Put an older revision's text back into use as a new, immutable revision.
    /// The old row and every attempt that used it remain readable.
    pub fn rollback_skill_revision(
        &self,
        bot_id: &str,
        name: &str,
        to_revision: u32,
    ) -> Result<Option<crate::skill::SkillRevision>> {
        self.with(|conn| {
            let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let original = tx.query_row(
                "SELECT text, candidate_id FROM bot_skill_revisions
                 WHERE bot_id = ?1 AND name = ?2 AND revision = ?3",
                params![bot_id, name, to_revision],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
            ).optional()?;
            let Some((text, candidate_id)) = original else { return Ok(None); };
            let revision: u32 = tx.query_row(
                "SELECT COALESCE(MAX(revision), 0) + 1 FROM bot_skill_revisions
                 WHERE bot_id = ?1 AND name = ?2",
                params![bot_id, name], |row| row.get(0),
            )?;
            let now = Utc::now();
            tx.execute(
                "INSERT INTO bot_skill_revisions
                 (bot_id, name, revision, text, candidate_id, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![bot_id, name, revision, text, candidate_id, now.timestamp()],
            )?;
            let id = tx.last_insert_rowid();
            tx.execute(
                "DELETE FROM bot_skill_retired WHERE bot_id = ?1 AND name = ?2",
                params![bot_id, name],
            )?;
            tx.commit()?;
            Ok(Some(crate::skill::SkillRevision {
                id, bot_id: bot_id.to_string(), name: name.to_string(), revision,
                text, candidate_id, created_at: now,
            }))
        })
    }

    pub fn set_memory_review(&self, candidate_id: &str, review: crate::memory::MemoryReview) -> Result<bool> {
        let value = serde_json::to_value(review)
            .map_err(|error| StoreError::Invalid(error.to_string()))?;
        self.with(|conn| {
            Ok(conn.execute(
                "UPDATE bot_memory_candidates SET review = ?2 WHERE id = ?1",
                params![candidate_id, value.as_str().unwrap_or("pending")],
            )? > 0)
        })
    }

    pub fn memory_candidates(&self, bot_id: &str) -> Result<Vec<crate::memory::MemoryCandidate>> {
        self.with(|conn| {
            let mut statement = conn.prepare(
                "SELECT id, bot_id, source_ticket, kind, fact, evidence, confidence, sensitive, review, created_at
                 FROM bot_memory_candidates WHERE bot_id = ?1 ORDER BY created_at DESC, id DESC",
            )?;
            let rows = statement.query_map([bot_id], |row| {
                let kind: String = row.get(3)?;
                let review: String = row.get(8)?;
                let kind = crate::memory::MemoryKind::parse(&kind).unwrap_or(crate::memory::MemoryKind::Workflow);
                let review = crate::memory::MemoryReview::parse(&review).unwrap_or(crate::memory::MemoryReview::Pending);
                let evidence: String = row.get(5)?;
                Ok(crate::memory::MemoryCandidate {
                    id: row.get(0)?,
                    bot_id: row.get(1)?,
                    source_ticket: row.get(2)?,
                    kind,
                    fact: row.get(4)?,
                    evidence: serde_json::from_str(&evidence).unwrap_or_default(),
                    confidence: row.get(6)?,
                    sensitive: row.get(7)?,
                    review,
                    created_at: timestamp(row.get(9)?),
                })
            })?;
            Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
        })
    }

    pub fn memory_meta(&self, bot_id: &str, memory_id: &str) -> Result<Option<crate::memory::MemoryMeta>> {
        let rows = self.with(|conn| {
            let mut statement = conn.prepare(
                "SELECT bot_id, memory_id, kind, scope, confidence, pinned, status, evidence, source_ticket,
                        created_at, last_used_at, use_count, last_reason
                 FROM bot_memory_meta WHERE bot_id = ?1 AND memory_id = ?2",
            )?;
            let rows = statement.query_map(params![bot_id, memory_id], meta_row)?;
            Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
        })?;
        Ok(rows.into_iter().next())
    }

    pub fn memory_metas(&self, bot_id: &str) -> Result<Vec<crate::memory::MemoryMeta>> {
        self.with(|conn| {
            let mut statement = conn.prepare(
                "SELECT bot_id, memory_id, kind, scope, confidence, pinned, status, evidence, source_ticket,
                        created_at, last_used_at, use_count, last_reason
                 FROM bot_memory_meta WHERE bot_id = ?1",
            )?;
            let rows = statement.query_map([bot_id], meta_row)?;
            Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
        })
    }

    pub fn upsert_memory_meta(&self, meta: &crate::memory::MemoryMeta) -> Result<()> {
        let evidence = serde_json::to_string(&meta.evidence)
            .map_err(|error| StoreError::Invalid(error.to_string()))?;
        self.with(|conn| {
            conn.execute(
                "INSERT INTO bot_memory_meta
                 (bot_id, memory_id, kind, scope, confidence, pinned, status, evidence, source_ticket,
                  created_at, last_used_at, use_count, last_reason)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
                 ON CONFLICT(bot_id, memory_id) DO UPDATE SET
                   kind = excluded.kind,
                   scope = excluded.scope,
                   confidence = excluded.confidence,
                   pinned = excluded.pinned,
                   status = excluded.status,
                   evidence = excluded.evidence,
                   source_ticket = excluded.source_ticket,
                   created_at = COALESCE(excluded.created_at, bot_memory_meta.created_at),
                   last_used_at = COALESCE(excluded.last_used_at, bot_memory_meta.last_used_at),
                   use_count = MAX(excluded.use_count, bot_memory_meta.use_count),
                   last_reason = COALESCE(excluded.last_reason, bot_memory_meta.last_reason)",
                params![
                    meta.bot_id,
                    meta.memory_id,
                    meta.kind.map(|kind| kind.as_str()),
                    meta.scope,
                    meta.confidence,
                    meta.pinned,
                    meta.status,
                    evidence,
                    meta.source_ticket,
                    meta.created_at.map(|at| at.timestamp()),
                    meta.last_used_at.map(|at| at.timestamp()),
                    meta.use_count,
                    meta.last_reason,
                ],
            )?;
            Ok(())
        })
    }

    pub fn delete_memory_meta(&self, bot_id: &str, memory_id: &str) -> Result<bool> {
        self.with(|conn| {
            Ok(conn.execute(
                "DELETE FROM bot_memory_meta WHERE bot_id = ?1 AND memory_id = ?2",
                params![bot_id, memory_id],
            )? > 0)
        })
    }

    pub fn bump_memory_use(&self, bot_id: &str, memory_id: &str, at: DateTime<Utc>, reason: &str) -> Result<()> {
        self.with(|conn| {
            conn.execute(
                "INSERT INTO bot_memory_meta (bot_id, memory_id, last_used_at, use_count, last_reason, status)
                 VALUES (?1, ?2, ?3, 1, ?4, 'active')
                 ON CONFLICT(bot_id, memory_id) DO UPDATE SET
                   last_used_at = excluded.last_used_at,
                   use_count = bot_memory_meta.use_count + 1,
                   last_reason = excluded.last_reason",
                params![bot_id, memory_id, at.timestamp(), reason],
            )?;
            Ok(())
        })
    }

    pub fn memory_task_summaries(
        &self,
        bot_id: &str,
    ) -> Result<Vec<crate::memory::TaskSummaryRecord>> {
        self.with(|conn| {
            let mut statement = conn.prepare(
                "SELECT bot_id, ticket_id, project, title, summary, created_at
                 FROM bot_task_summaries WHERE bot_id = ?1 ORDER BY created_at DESC, ticket_id DESC",
            )?;
            let rows = statement.query_map([bot_id], |row| {
                Ok(crate::memory::TaskSummaryRecord {
                    bot_id: row.get(0)?,
                    ticket_id: row.get(1)?,
                    project: row.get(2)?,
                    title: row.get(3)?,
                    summary: row.get(4)?,
                    created_at: row.get(5)?,
                })
            })?;
            Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
        })
    }

    pub fn upsert_task_summary(&self, record: &crate::memory::TaskSummaryRecord) -> Result<()> {
        self.with(|conn| {
            conn.execute(
                "INSERT INTO bot_task_summaries (bot_id, ticket_id, project, title, summary, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(bot_id, ticket_id) DO UPDATE SET
                   project = excluded.project,
                   title = excluded.title,
                   summary = excluded.summary",
                params![
                    record.bot_id,
                    record.ticket_id,
                    record.project,
                    record.title,
                    record.summary,
                    record.created_at,
                ],
            )?;
            Ok(())
        })
    }

    pub fn record_channel_reply_route(&self, route: &crate::channel::ChannelReplyRoute) -> Result<()> {
        self.with(|conn| {
            conn.execute(
                "INSERT INTO bot_channel_reply_routes
                 (message_id, binding_id, conversation_id, reply_message_id, thread_id, direct, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT(message_id) DO UPDATE SET
                   binding_id = excluded.binding_id,
                   conversation_id = excluded.conversation_id,
                   reply_message_id = excluded.reply_message_id,
                   thread_id = excluded.thread_id,
                   direct = excluded.direct",
                params![
                    route.message_id,
                    route.binding_id,
                    route.conversation_id,
                    route.reply_message_id,
                    route.thread_id,
                    route.direct,
                    route.created_at,
                ],
            )?;
            Ok(())
        })
    }

    pub fn channel_reply_route(&self, message_id: &str) -> Result<Option<crate::channel::ChannelReplyRoute>> {
        self.with(|conn| {
            Ok(conn
                .query_row(
                    "SELECT message_id, binding_id, conversation_id, reply_message_id, thread_id, direct, created_at
                     FROM bot_channel_reply_routes WHERE message_id = ?1",
                    [message_id],
                    |row| {
                        Ok(crate::channel::ChannelReplyRoute {
                            message_id: row.get(0)?,
                            binding_id: row.get(1)?,
                            conversation_id: row.get(2)?,
                            reply_message_id: row.get(3)?,
                            thread_id: row.get(4)?,
                            direct: row.get::<_, i64>(5)? != 0,
                            created_at: row.get(6)?,
                        })
                    },
                )
                .optional()?)
        })
    }

    /// Where outbound messages for this binding should be sent. A group-scoped
    /// binding stores its chat id in `conversation_id`. A direct binding leaves
    /// it empty on purpose (it accepts messages from any DM), so fall back to
    /// the conversation of the latest inbound direct message for that binding.
    /// `None` means no target is known yet and callers must not send.
    pub fn channel_delivery_target(&self, binding: &crate::channel::ChannelBinding) -> Result<Option<String>> {
        let configured = binding.conversation_id.trim();
        if !configured.is_empty() {
            return Ok(Some(configured.to_owned()));
        }
        self.with(|conn| {
            let conversation: Option<String> = conn
                .query_row(
                    "SELECT conversation_id FROM bot_channel_reply_routes
                     WHERE binding_id = ?1 AND direct = 1 AND trim(conversation_id) <> ''
                     ORDER BY created_at DESC, rowid DESC LIMIT 1",
                    [&binding.id],
                    |row| row.get(0),
                )
                .optional()?;
            Ok(conversation
                .map(|id| id.trim().to_owned())
                .filter(|id| !id.is_empty()))
        })
    }
}

fn meta_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<crate::memory::MemoryMeta> {
    let kind: Option<String> = row.get(2)?;
    let evidence: String = row.get(7)?;
    Ok(crate::memory::MemoryMeta {
        bot_id: row.get(0)?,
        memory_id: row.get(1)?,
        kind: kind.as_deref().and_then(crate::memory::MemoryKind::parse),
        scope: row.get(3)?,
        confidence: row.get(4)?,
        pinned: row.get::<_, i64>(5)? != 0,
        status: row.get(6)?,
        evidence: serde_json::from_str(&evidence).unwrap_or_default(),
        source_ticket: row.get(8)?,
        created_at: row.get::<_, Option<i64>>(9)?.map(timestamp),
        last_used_at: row.get::<_, Option<i64>>(10)?.map(timestamp),
        use_count: row.get::<_, i64>(11)?.max(0) as u32,
        last_reason: row.get(12)?,
    })
}

fn prepare_legacy_schema(conn: &Connection) -> Result<()> {
    crate::intake::prepare(conn)?;
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS bots (
            id TEXT PRIMARY KEY,
            name TEXT NOT NULL,
            folder TEXT NOT NULL UNIQUE,
            harness TEXT NOT NULL,
            model TEXT,
            home_chat_id TEXT,
            max_concurrent_tickets INTEGER NOT NULL DEFAULT 10,
            access TEXT NOT NULL DEFAULT 'full-access',
            sandbox TEXT NOT NULL DEFAULT 'workspace-write',
            paused INTEGER NOT NULL DEFAULT 0,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL,
            avatar TEXT,
            context_rotate_percent INTEGER NOT NULL DEFAULT 80,
            runtime_json TEXT NOT NULL DEFAULT '{}',
            report_policy_json TEXT NOT NULL DEFAULT '{}',
            heartbeat_json TEXT NOT NULL DEFAULT '{}',
            auto_merge_pr INTEGER NOT NULL DEFAULT 0
        );
        CREATE TABLE IF NOT EXISTS project_bindings (
            bot_id TEXT NOT NULL,
            space_id TEXT NOT NULL,
            alias TEXT NOT NULL,
            base_branch TEXT NOT NULL DEFAULT 'main',
            checkout TEXT NOT NULL DEFAULT 'worktree',
            instructions TEXT NOT NULL DEFAULT '',
            PRIMARY KEY (bot_id, space_id)
        );
        CREATE TABLE IF NOT EXISTS project_exclusions (
            bot_id TEXT NOT NULL,
            space_id TEXT NOT NULL,
            PRIMARY KEY (bot_id, space_id)
        );
        CREATE TABLE IF NOT EXISTS tickets (
            id TEXT PRIMARY KEY,
            number INTEGER NOT NULL,
            bot_id TEXT NOT NULL,
            title TEXT NOT NULL,
            brief TEXT NOT NULL DEFAULT '',
            done_means TEXT NOT NULL DEFAULT '',
            request TEXT NOT NULL DEFAULT '',
            status TEXT NOT NULL CHECK (status IN ('todo','running','waiting','done','cancelled')),
            control_stage TEXT NOT NULL DEFAULT 'queued',
            last_seq INTEGER NOT NULL DEFAULT 0,
            result_revision INTEGER NOT NULL DEFAULT 0,
            paused INTEGER NOT NULL DEFAULT 0,
            review_pending INTEGER NOT NULL DEFAULT 0,
            need_kind TEXT,
            need_source TEXT NOT NULL DEFAULT 'session',
            need_note TEXT,
            need_question TEXT,
            need_options TEXT,
            need_responsible TEXT NOT NULL DEFAULT 'owner',
            need_wake_condition TEXT NOT NULL DEFAULT 'supervisor patrol',
            need_expires_at INTEGER,
            space_id TEXT NOT NULL,
            alias TEXT NOT NULL,
            base_branch TEXT NOT NULL,
            checkout TEXT NOT NULL DEFAULT 'worktree',
            instructions TEXT NOT NULL DEFAULT '',
            worker_chat_id TEXT,
            worktree_path TEXT,
            worktree_branch TEXT,
            attempt INTEGER NOT NULL DEFAULT 0,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL,
            closed_at INTEGER,
            result TEXT,
            completion_policy TEXT NOT NULL DEFAULT 'worker-report',
            branch_slug TEXT NOT NULL DEFAULT '',
            archived INTEGER NOT NULL DEFAULT 0,
            UNIQUE (bot_id, number)
        );
        CREATE INDEX IF NOT EXISTS idx_tickets_bot ON tickets(bot_id, status, updated_at DESC);
        CREATE INDEX IF NOT EXISTS idx_tickets_worker ON tickets(worker_chat_id);
        CREATE INDEX IF NOT EXISTS idx_tickets_number ON tickets(number);
        CREATE TABLE IF NOT EXISTS bot_verified_notices (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            ticket_id TEXT NOT NULL REFERENCES tickets(id) ON DELETE CASCADE,
            notice_key TEXT NOT NULL,
            message TEXT NOT NULL,
            delivered INTEGER NOT NULL DEFAULT 0,
            UNIQUE(ticket_id, notice_key)
        );
        CREATE TABLE IF NOT EXISTS bot_tasks (
            id TEXT PRIMARY KEY,
            number INTEGER NOT NULL UNIQUE,
            bot_id TEXT NOT NULL,
            title TEXT NOT NULL,
            prompt TEXT NOT NULL DEFAULT '',
            request TEXT NOT NULL DEFAULT '',
            project TEXT,
            space_id TEXT,
            cwd TEXT NOT NULL DEFAULT '',
            status TEXT NOT NULL CHECK (status IN ('running','done','failed','cancelled')),
            chat_id TEXT,
            result TEXT,
            error TEXT,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL,
            finished_at INTEGER
        );
        CREATE INDEX IF NOT EXISTS idx_bot_tasks_bot ON bot_tasks(bot_id, updated_at DESC);
        CREATE INDEX IF NOT EXISTS idx_bot_tasks_chat ON bot_tasks(chat_id);
        CREATE TABLE IF NOT EXISTS bot_task_notices (
            task_id TEXT PRIMARY KEY REFERENCES bot_tasks(id) ON DELETE CASCADE,
            chat_id TEXT NOT NULL,
            retry_at INTEGER NOT NULL DEFAULT 0
        );
        CREATE TABLE IF NOT EXISTS ticket_events (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            ticket_id TEXT NOT NULL,
            at INTEGER NOT NULL,
            kind TEXT NOT NULL,
            actor TEXT NOT NULL,
            data TEXT NOT NULL DEFAULT '{}'
        );
        CREATE INDEX IF NOT EXISTS idx_ticket_events ON ticket_events(ticket_id, id);
        CREATE TABLE IF NOT EXISTS ticket_dispatches (
            attempt_key TEXT PRIMARY KEY,
            ticket_id TEXT NOT NULL,
            bot_id TEXT NOT NULL,
            event_id TEXT NOT NULL,
            attempt INTEGER NOT NULL DEFAULT 0,
            owner TEXT NOT NULL DEFAULT '',
            state TEXT NOT NULL,
            worker_chat_id TEXT,
            lease_expires_at INTEGER NOT NULL DEFAULT 0,
            heartbeat_at INTEGER NOT NULL DEFAULT 0,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_ticket_dispatches_ticket
            ON ticket_dispatches(ticket_id, updated_at DESC);
        CREATE INDEX IF NOT EXISTS idx_ticket_dispatches_owner
            ON ticket_dispatches(owner, state, lease_expires_at);
        CREATE TABLE IF NOT EXISTS bot_worktrees (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            ticket_id TEXT NOT NULL,
            attempt_key TEXT,
            repo_path TEXT NOT NULL DEFAULT '',
            path TEXT NOT NULL,
            branch TEXT NOT NULL DEFAULT '',
            base_branch TEXT NOT NULL DEFAULT '',
            state TEXT NOT NULL,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        );
        CREATE UNIQUE INDEX IF NOT EXISTS idx_bot_worktrees_path ON bot_worktrees(path);
        CREATE TABLE IF NOT EXISTS engine_boots (
            owner TEXT PRIMARY KEY,
            pid INTEGER NOT NULL,
            started_at INTEGER NOT NULL,
            last_seen INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS bot_triggers (
            bot_id TEXT NOT NULL,
            event_id TEXT NOT NULL,
            ticket_id TEXT NOT NULL,
            created_at INTEGER NOT NULL,
            PRIMARY KEY (bot_id, event_id)
        );
        CREATE INDEX IF NOT EXISTS idx_bot_triggers_ticket ON bot_triggers(ticket_id);
        CREATE TABLE IF NOT EXISTS channel_bindings (
            id TEXT PRIMARY KEY,
            bot_id TEXT NOT NULL,
            channel TEXT NOT NULL,
            tenant_id TEXT NOT NULL,
            conversation_id TEXT NOT NULL,
            app_id TEXT,
            app_secret TEXT,
            credentials_configured INTEGER NOT NULL DEFAULT 0,
            mode TEXT NOT NULL DEFAULT 'mention',
            enabled INTEGER NOT NULL DEFAULT 1,
            allowed_users TEXT NOT NULL DEFAULT '[]',
            admin_users TEXT NOT NULL DEFAULT '[]',
            default_project TEXT,
            default_branch TEXT,
            notify_progress INTEGER NOT NULL DEFAULT 1,
            notify_delivery INTEGER NOT NULL DEFAULT 1,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL,
            UNIQUE (channel, tenant_id, conversation_id)
        );
        CREATE TABLE IF NOT EXISTS inbound_events (
            event_id TEXT PRIMARY KEY,
            binding_id TEXT NOT NULL,
            received_at INTEGER NOT NULL,
            state TEXT NOT NULL DEFAULT 'received',
            error TEXT
        );
        CREATE TABLE IF NOT EXISTS channel_sessions (
            chat_id TEXT PRIMARY KEY,
            bot_id TEXT NOT NULL UNIQUE,
            channel TEXT NOT NULL,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS heartbeat_sessions (
            chat_id TEXT PRIMARY KEY,
            bot_id TEXT NOT NULL UNIQUE,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS channel_turns (
            queued_id TEXT PRIMARY KEY,
            chat_id TEXT NOT NULL,
            bot_id TEXT NOT NULL,
            binding_id TEXT NOT NULL,
            conversation_id TEXT NOT NULL,
            thread_id TEXT,
            topic_id TEXT,
            external_message_id TEXT NOT NULL,
            sender_id TEXT NOT NULL,
            created_at INTEGER NOT NULL,
            replied_at INTEGER
        );
        CREATE INDEX IF NOT EXISTS idx_channel_turns_chat
            ON channel_turns(chat_id, created_at DESC);
        CREATE TABLE IF NOT EXISTS topic_bindings (
            id TEXT PRIMARY KEY,
            bot_id TEXT NOT NULL,
            binding_id TEXT NOT NULL,
            conversation_id TEXT NOT NULL,
            topic_id TEXT,
            root_id TEXT,
            origin_message_id TEXT NOT NULL,
            ticket_id TEXT NOT NULL UNIQUE,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_topic_bindings_bot ON topic_bindings(bot_id);
        CREATE TABLE IF NOT EXISTS topic_aliases (
            binding_id TEXT NOT NULL,
            conversation_id TEXT NOT NULL,
            alias TEXT NOT NULL,
            topic_binding_id TEXT NOT NULL,
            created_at INTEGER NOT NULL,
            PRIMARY KEY (binding_id, conversation_id, alias)
        );
        CREATE INDEX IF NOT EXISTS idx_topic_aliases_binding
            ON topic_aliases(topic_binding_id);
        CREATE TABLE IF NOT EXISTS bot_outbox (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            binding_id TEXT NOT NULL,
            idempotency_key TEXT NOT NULL UNIQUE,
            kind TEXT NOT NULL,
            payload TEXT NOT NULL,
            created_at INTEGER NOT NULL DEFAULT 0,
            attempts INTEGER NOT NULL DEFAULT 0,
            next_attempt_at INTEGER NOT NULL,
            last_error TEXT,
            claim_token TEXT,
            claimed_until INTEGER,
            delivered_at INTEGER,
            dead_lettered_at INTEGER
        );
        CREATE TABLE IF NOT EXISTS bot_delivery (
            ticket_id TEXT PRIMARY KEY,
            stage TEXT NOT NULL,
            pull_request TEXT,
            ci_passed INTEGER NOT NULL DEFAULT 0,
            review_pending INTEGER NOT NULL DEFAULT 0,
            merged INTEGER NOT NULL DEFAULT 0,
            updated_at INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS bot_delivery_events (
            event_id TEXT PRIMARY KEY,
            ticket_id TEXT NOT NULL,
            kind TEXT NOT NULL,
            summary TEXT NOT NULL,
            received_at INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS bot_worker_snapshots (
            ticket_id TEXT PRIMARY KEY,
            worker_chat_id TEXT NOT NULL,
            payload TEXT NOT NULL,
            updated_at INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS bot_memory_candidates (
            id TEXT PRIMARY KEY,
            bot_id TEXT NOT NULL,
            source_ticket TEXT,
            kind TEXT NOT NULL,
            fact TEXT NOT NULL,
            evidence TEXT NOT NULL,
            confidence REAL NOT NULL,
            sensitive INTEGER NOT NULL DEFAULT 0,
            review TEXT NOT NULL DEFAULT 'pending',
            created_at INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS bot_skill_candidates (
            id TEXT PRIMARY KEY,
            bot_id TEXT NOT NULL,
            name TEXT NOT NULL,
            text TEXT NOT NULL,
            evidence TEXT NOT NULL,
            source_ticket TEXT,
            review TEXT NOT NULL DEFAULT 'pending',
            created_at INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS bot_skill_revisions (
            id INTEGER PRIMARY KEY,
            bot_id TEXT NOT NULL,
            name TEXT NOT NULL,
            revision INTEGER NOT NULL,
            text TEXT NOT NULL,
            candidate_id TEXT NOT NULL,
            created_at INTEGER NOT NULL,
            UNIQUE (bot_id, name, revision)
        );
        CREATE TABLE IF NOT EXISTS bot_skill_retired (
            bot_id TEXT NOT NULL,
            name TEXT NOT NULL,
            retired_at INTEGER NOT NULL,
            PRIMARY KEY (bot_id, name)
        );
        CREATE TABLE IF NOT EXISTS bot_reports (
            ticket_id TEXT NOT NULL,
            kind TEXT NOT NULL,
            event_key TEXT NOT NULL,
            sent_at INTEGER NOT NULL,
            PRIMARY KEY (ticket_id, kind, event_key)
        );
        CREATE INDEX IF NOT EXISTS idx_bot_reports_ticket ON bot_reports(ticket_id, kind, sent_at DESC);
        CREATE TABLE IF NOT EXISTS bot_suggestions (
            id TEXT PRIMARY KEY,
            bot_id TEXT NOT NULL,
            ticket_id TEXT,
            title TEXT NOT NULL,
            reason TEXT NOT NULL,
            action_json TEXT NOT NULL DEFAULT '{}',
            dedupe_key TEXT NOT NULL,
            status TEXT NOT NULL DEFAULT 'pending',
            created_at INTEGER NOT NULL,
            expires_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_bot_suggestions_bot ON bot_suggestions(bot_id, status, created_at DESC);
        CREATE TABLE IF NOT EXISTS bot_heartbeat_runs (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            bot_id TEXT NOT NULL,
            trigger TEXT NOT NULL,
            fingerprint TEXT NOT NULL DEFAULT '',
            silent INTEGER NOT NULL DEFAULT 0,
            summary TEXT NOT NULL DEFAULT '',
            suggestions_json TEXT NOT NULL DEFAULT '[]',
            sent INTEGER NOT NULL DEFAULT 0,
            tokens INTEGER NOT NULL DEFAULT 0,
            created_at INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_bot_heartbeat_runs_bot ON bot_heartbeat_runs(bot_id, created_at DESC);
        CREATE TABLE IF NOT EXISTS bot_memory_meta (
            bot_id TEXT NOT NULL,
            memory_id TEXT NOT NULL,
            kind TEXT,
            scope TEXT,
            confidence REAL,
            pinned INTEGER NOT NULL DEFAULT 0,
            status TEXT NOT NULL DEFAULT 'active',
            evidence TEXT NOT NULL DEFAULT '[]',
            source_ticket TEXT,
            created_at INTEGER,
            last_used_at INTEGER,
            use_count INTEGER NOT NULL DEFAULT 0,
            last_reason TEXT,
            PRIMARY KEY (bot_id, memory_id)
        );
        CREATE TABLE IF NOT EXISTS bot_task_summaries (
            bot_id TEXT NOT NULL,
            ticket_id TEXT NOT NULL,
            project TEXT NOT NULL DEFAULT '',
            title TEXT NOT NULL DEFAULT '',
            summary TEXT NOT NULL DEFAULT '',
            created_at TEXT NOT NULL DEFAULT '',
            PRIMARY KEY (bot_id, ticket_id)
        );
        CREATE TABLE IF NOT EXISTS bot_channel_reply_routes (
            message_id TEXT PRIMARY KEY,
            binding_id TEXT NOT NULL,
            conversation_id TEXT NOT NULL,
            reply_message_id TEXT,
            thread_id TEXT,
            direct INTEGER NOT NULL DEFAULT 1,
            created_at TEXT NOT NULL
        );",
    )?;
    Ok(())
}

/// A ledger created before these columns existed still opens: add the
/// columns it is missing so reads never trip over an absent column. Runs on
/// every open, not only when the schema version changes — additive columns
/// do not bump `SCHEMA_VERSION`.
pub(super) fn ensure_additive_columns(conn: &Connection) -> Result<()> {
    ensure_ticket_result_columns(conn)?;
    ensure_ticket_need_columns(conn)?;
    ensure_ticket_branch_slug_column(conn)?;
    ensure_ticket_archived_column(conn)?;
    ensure_bot_avatar_column(conn)?;
    ensure_bot_policy_columns(conn)?;
    ensure_outbox_claim_columns(conn)?;
    ensure_channel_credential_columns(conn)?;
    ensure_ticket_control_columns(conn)?;
    ensure_bot_policy_extra_columns(conn)?;
    outcome::prepare(conn)?;
    notices::prepare_notices(conn)?;
    migrate_max_concurrency_default(conn)?;
    Ok(())
}

/// The schema default for `max_concurrent_tickets` moved from 5 to 10.
/// Existing Bots that still carry the old default are raised once, recorded
/// in `bot_migrations` so a later explicit choice of 5 is never overwritten
/// again. A Bot can only have been written with 5 before this migration ran
/// by an explicit setting or an old default; both are upgraded once.
const MAX_CONCURRENCY_DEFAULT_10: &str = "max_concurrent_tickets_default_10";

fn migrate_max_concurrency_default(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS bot_migrations (
            name TEXT PRIMARY KEY,
            applied_at INTEGER NOT NULL
        );",
    )?;
    let applied: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM bot_migrations WHERE name = ?1)",
        [MAX_CONCURRENCY_DEFAULT_10],
        |row| row.get(0),
    )?;
    if applied {
        return Ok(());
    }
    conn.execute(
        "UPDATE bots SET max_concurrent_tickets = 10 WHERE max_concurrent_tickets = 5",
        [],
    )?;
    conn.execute(
        "INSERT INTO bot_migrations (name, applied_at) VALUES (?1, ?2)",
        params![MAX_CONCURRENCY_DEFAULT_10, Utc::now().timestamp()],
    )?;
    Ok(())
}

/// Durable retry state for verified tickets whose PR cannot be checked right
/// now. Additive table created on every open so existing ledgers pick it up.
pub(super) fn prepare_verify_retries(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS bot_verify_retries (
            ticket_id TEXT PRIMARY KEY,
            goal_revision INTEGER NOT NULL DEFAULT 0,
            streak INTEGER NOT NULL DEFAULT 0,
            escalated INTEGER NOT NULL DEFAULT 0,
            last_reason TEXT NOT NULL DEFAULT '',
            last_detail TEXT NOT NULL DEFAULT '',
            next_retry_at INTEGER,
            escalated_at INTEGER,
            updated_at INTEGER NOT NULL DEFAULT 0
        );",
    )?;
    Ok(())
}

fn read_verify_retry(conn: &Connection, ticket_id: &str) -> Result<Option<VerifyRetryState>> {
    conn.query_row(
        "SELECT ticket_id, goal_revision, streak, escalated, last_reason, last_detail,
                next_retry_at, escalated_at
         FROM bot_verify_retries WHERE ticket_id = ?1",
        [ticket_id],
        |row| {
            Ok(VerifyRetryState {
                ticket_id: row.get(0)?,
                goal_revision: row.get::<_, i64>(1)?.max(0) as u64,
                streak: row.get::<_, i64>(2)?.max(0) as u32,
                escalated: row.get::<_, i64>(3)? != 0,
                last_reason: row.get(4)?,
                last_detail: row.get(5)?,
                next_retry_at: row.get::<_, Option<i64>>(6)?.map(timestamp),
                escalated_at: row.get::<_, Option<i64>>(7)?.map(timestamp),
            })
        },
    )
    .optional()
    .map_err(Into::into)
}

/// Add the control-plane columns (`control_stage`, cursor, result revision,
/// paused, need source) to a ledger created before them. Old rows are
/// backfilled from their display status so a finished ticket stays frozen,
/// a dispatched one stays bound to its worker, and a queued one stays queued.
fn ensure_ticket_control_columns(conn: &Connection) -> Result<()> {
    let columns: Vec<String> = {
        let mut statement = conn.prepare("PRAGMA table_info(tickets)")?;
        statement
            .query_map([], |row| row.get::<_, String>(1))?
            .collect::<std::result::Result<Vec<_>, _>>()?
    };
    if !columns.iter().any(|name| name == "control_stage") {
        conn.execute(
            "ALTER TABLE tickets ADD COLUMN control_stage TEXT NOT NULL DEFAULT 'queued'",
            [],
        )?;
        conn.execute(
            "UPDATE tickets SET control_stage = CASE
                 WHEN status IN ('done','cancelled') THEN 'closed'
                 WHEN status IN ('running','waiting')
                      OR (worker_chat_id IS NOT NULL AND worker_chat_id != '') THEN 'open'
                 ELSE 'queued' END",
            [],
        )?;
    }
    if !columns.iter().any(|name| name == "last_seq") {
        conn.execute(
            "ALTER TABLE tickets ADD COLUMN last_seq INTEGER NOT NULL DEFAULT 0",
            [],
        )?;
    }
    if !columns.iter().any(|name| name == "result_revision") {
        conn.execute(
            "ALTER TABLE tickets ADD COLUMN result_revision INTEGER NOT NULL DEFAULT 0",
            [],
        )?;
    }
    if !columns.iter().any(|name| name == "paused") {
        conn.execute(
            "ALTER TABLE tickets ADD COLUMN paused INTEGER NOT NULL DEFAULT 0",
            [],
        )?;
    }
    if !columns.iter().any(|name| name == "review_pending") {
        conn.execute(
            "ALTER TABLE tickets ADD COLUMN review_pending INTEGER NOT NULL DEFAULT 0",
            [],
        )?;
    }
    if !columns.iter().any(|name| name == "need_source") {
        conn.execute(
            "ALTER TABLE tickets ADD COLUMN need_source TEXT NOT NULL DEFAULT 'session'",
            [],
        )?;
    }
    Ok(())
}

fn ensure_bot_policy_extra_columns(conn: &Connection) -> Result<()> {
    let columns: Vec<String> = {
        let mut statement = conn.prepare("PRAGMA table_info(bots)")?;
        statement
            .query_map([], |row| row.get::<_, String>(1))?
            .collect::<std::result::Result<Vec<_>, _>>()?
    };
    if !columns.iter().any(|name| name == "heartbeat_json") {
        conn.execute(
            "ALTER TABLE bots ADD COLUMN heartbeat_json TEXT NOT NULL DEFAULT '{}'",
            [],
        )?;
    }
    if !columns.iter().any(|name| name == "auto_merge_pr") {
        conn.execute(
            "ALTER TABLE bots ADD COLUMN auto_merge_pr INTEGER NOT NULL DEFAULT 0",
            [],
        )?;
    }
    Ok(())
}

fn ensure_channel_credential_columns(conn: &Connection) -> Result<()> {
    let columns: Vec<String> = {
        let mut statement = conn.prepare("PRAGMA table_info(channel_bindings)")?;
        statement
            .query_map([], |row| row.get::<_, String>(1))?
            .collect::<std::result::Result<Vec<_>, _>>()?
    };
    if !columns.iter().any(|name| name == "app_id") {
        conn.execute("ALTER TABLE channel_bindings ADD COLUMN app_id TEXT", [])?;
    }
    if !columns.iter().any(|name| name == "app_secret") {
        conn.execute("ALTER TABLE channel_bindings ADD COLUMN app_secret TEXT", [])?;
    }
    if !columns.iter().any(|name| name == "credentials_configured") {
        conn.execute("ALTER TABLE channel_bindings ADD COLUMN credentials_configured INTEGER NOT NULL DEFAULT 0", [])?;
    }
    Ok(())
}

/// Add the structured waiting contract to ledgers created before waiting
/// responsibility and wake conditions were persisted.
fn ensure_ticket_need_columns(conn: &Connection) -> Result<()> {
    let columns: Vec<String> = {
        let mut statement = conn.prepare("PRAGMA table_info(tickets)")?;
        statement.query_map([], |row| row.get::<_, String>(1))?
            .collect::<std::result::Result<Vec<_>, _>>()?
    };
    if !columns.iter().any(|name| name == "need_responsible") {
        conn.execute("ALTER TABLE tickets ADD COLUMN need_responsible TEXT NOT NULL DEFAULT 'owner'", [])?;
    }
    if !columns.iter().any(|name| name == "need_wake_condition") {
        conn.execute("ALTER TABLE tickets ADD COLUMN need_wake_condition TEXT NOT NULL DEFAULT 'supervisor patrol'", [])?;
    }
    if !columns.iter().any(|name| name == "need_expires_at") {
        conn.execute("ALTER TABLE tickets ADD COLUMN need_expires_at INTEGER", [])?;
    }
    Ok(())
}

fn ensure_outbox_claim_columns(conn: &Connection) -> Result<()> {
    let columns: Vec<String> = {
        let mut statement = conn.prepare("PRAGMA table_info(bot_outbox)")?;
        statement.query_map([], |row| row.get::<_, String>(1))?
            .collect::<std::result::Result<Vec<_>, _>>()?
    };
    if !columns.iter().any(|name| name == "claim_token") {
        conn.execute("ALTER TABLE bot_outbox ADD COLUMN claim_token TEXT", [])?;
    }
    if !columns.iter().any(|name| name == "claimed_until") {
        conn.execute("ALTER TABLE bot_outbox ADD COLUMN claimed_until INTEGER", [])?;
    }
    if !columns.iter().any(|name| name == "created_at") {
        conn.execute("ALTER TABLE bot_outbox ADD COLUMN created_at INTEGER NOT NULL DEFAULT 0", [])?;
    }
    if !columns.iter().any(|name| name == "dead_lettered_at") {
        conn.execute("ALTER TABLE bot_outbox ADD COLUMN dead_lettered_at INTEGER", [])?;
    }
    if !columns.iter().any(|name| name == "activity_trace") {
        conn.execute("ALTER TABLE bot_outbox ADD COLUMN activity_trace TEXT", [])?;
    }
    if !columns.iter().any(|name| name == "activity_ticket") {
        conn.execute("ALTER TABLE bot_outbox ADD COLUMN activity_ticket TEXT", [])?;
    }
    Ok(())
}

/// Add `archived` to a `tickets` table that predates it. Old rows read as
/// not archived.
fn ensure_ticket_archived_column(conn: &Connection) -> Result<()> {
    let columns: Vec<String> = {
        let mut statement = conn.prepare("PRAGMA table_info(tickets)")?;
        statement
            .query_map([], |row| row.get::<_, String>(1))?
            .collect::<std::result::Result<Vec<_>, _>>()?
    };
    if !columns.iter().any(|name| name == "archived") {
        conn.execute(
            "ALTER TABLE tickets ADD COLUMN archived INTEGER NOT NULL DEFAULT 0",
            [],
        )?;
    }
    Ok(())
}

/// Add `branch_slug` to a `tickets` table that predates it. Optional column:
/// old rows read back as the empty string (no semantic slug, so the worker's
/// branch falls back to a slug of the title) and the ledger opens as-is.
fn ensure_ticket_branch_slug_column(conn: &Connection) -> Result<()> {
    let columns: Vec<String> = {
        let mut statement = conn.prepare("PRAGMA table_info(tickets)")?;
        let rows = statement
            .query_map([], |row| row.get::<_, String>(1))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        rows
    };
    if !columns.iter().any(|name| name == "branch_slug") {
        conn.execute(
            "ALTER TABLE tickets ADD COLUMN branch_slug TEXT NOT NULL DEFAULT ''",
            [],
        )?;
    }
    Ok(())
}

/// Add `avatar` to a `bots` table that predates it. Optional column: old
/// rows read back as `None` (the default avatar) and the ledger opens as-is.
fn ensure_bot_avatar_column(conn: &Connection) -> Result<()> {
    let columns: Vec<String> = {
        let mut statement = conn.prepare("PRAGMA table_info(bots)")?;
        let rows = statement
            .query_map([], |row| row.get::<_, String>(1))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        rows
    };
    if !columns.iter().any(|name| name == "avatar") {
        conn.execute("ALTER TABLE bots ADD COLUMN avatar TEXT", [])?;
    }
    Ok(())
}

/// Migrate each setting independently so existing bots retain their behavior.
fn ensure_bot_policy_columns(conn: &Connection) -> Result<()> {
    let columns: Vec<String> = {
        let mut statement = conn.prepare("PRAGMA table_info(bots)")?;
        let rows = statement
            .query_map([], |row| row.get::<_, String>(1))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        rows
    };
    if !columns.iter().any(|name| name == "runtime_json") {
        conn.execute(
            "ALTER TABLE bots ADD COLUMN runtime_json TEXT NOT NULL DEFAULT '{}'",
            [],
        )?;
    }
    if !columns.iter().any(|name| name == "context_rotate_percent") {
        conn.execute(
            "ALTER TABLE bots ADD COLUMN context_rotate_percent INTEGER NOT NULL DEFAULT 80",
            [],
        )?;
    }
    if !columns.iter().any(|name| name == "report_policy_json") {
        conn.execute(
            "ALTER TABLE bots ADD COLUMN report_policy_json TEXT NOT NULL DEFAULT '{}'",
            [],
        )?;
    }
    Ok(())
}

/// Add `result` and `completion_policy` to a `tickets` table that predates
/// them. `CREATE TABLE IF NOT EXISTS` only lays out fresh tables; an existing
/// one is patched here, column by column, so the migration stays additive.
fn ensure_ticket_result_columns(conn: &Connection) -> Result<()> {
    let columns: Vec<String> = {
        let mut statement = conn.prepare("PRAGMA table_info(tickets)")?;
        let rows = statement
            .query_map([], |row| row.get::<_, String>(1))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        rows
    };
    if !columns.iter().any(|name| name == "result") {
        conn.execute("ALTER TABLE tickets ADD COLUMN result TEXT", [])?;
    }
    if !columns.iter().any(|name| name == "completion_policy") {
        conn.execute(
            "ALTER TABLE tickets ADD COLUMN completion_policy TEXT NOT NULL DEFAULT 'worker-report'",
            [],
        )?;
    }
    Ok(())
}

fn read_bot_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Bot> {
    let index = row.as_ref().column_index("runtime_json")?;
    let runtime = serde_json::from_str(&row.get::<_, String>(index)?).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(
            index,
            rusqlite::types::Type::Text,
            Box::new(error),
        )
    })?;
    let report_policy: ReportPolicy = row
        .get::<_, Option<String>>("report_policy_json")
        .ok()
        .flatten()
        .filter(|text| !text.trim().is_empty() && text.trim() != "{}")
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    let heartbeat: HeartbeatPolicy = row
        .get::<_, Option<String>>("heartbeat_json")
        .ok()
        .flatten()
        .filter(|text| !text.trim().is_empty() && text.trim() != "{}")
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    Ok(Bot {
        id: row.get("id")?,
        name: row.get("name")?,
        folder: row.get("folder")?,
        harness: HarnessId::from_slug(&row.get::<_, String>("harness")?)
            .unwrap_or(HarnessId::ClaudeCode),
        model: row.get("model")?,
        home_chat_id: row.get("home_chat_id")?,
        policy: BotPolicy {
            runtime,
            max_concurrent_tickets: row.get("max_concurrent_tickets")?,
            access: parse_enum::<AccessMode>(
                &row.get::<_, String>("access")?,
                AccessMode::FullAccess,
            ),
            sandbox: parse_enum::<SandboxLevel>(
                &row.get::<_, String>("sandbox")?,
                SandboxLevel::WorkspaceWrite,
            ),
            context_rotate_percent: row
                .get::<_, Option<i64>>("context_rotate_percent")?
                .map(|value| value.clamp(1, 100) as u8)
                .unwrap_or(nia_proto::bot::DEFAULT_CONTEXT_ROTATE_PERCENT),
            report_policy,
            heartbeat,
            auto_merge_pr: row.get::<_, Option<i64>>("auto_merge_pr")?.unwrap_or(0) != 0,
        },
        projects: Vec::new(),
        paused: row.get::<_, i64>("paused")? != 0,
        created_at: timestamp(row.get("created_at")?),
        updated_at: timestamp(row.get("updated_at")?),
        avatar: row.get("avatar")?,
        device_id: None,
    })
}

fn read_bindings(conn: &Connection, bot_id: &str) -> Result<Vec<ProjectBinding>> {
    let mut statement = conn.prepare(
        "SELECT space_id, alias, base_branch, checkout, instructions
         FROM project_bindings WHERE bot_id = ?1 ORDER BY alias",
    )?;
    let rows = statement
        .query_map([bot_id], |row| {
            Ok(ProjectBinding {
                space_id: row.get(0)?,
                alias: row.get(1)?,
                base_branch: row.get(2)?,
                checkout: parse_enum::<CheckoutMode>(&row.get::<_, String>(3)?, CheckoutMode::Worktree),
                instructions: row.get(4)?,
            })
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows)
}

fn read_task_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<BotTask> {
    Ok(BotTask {
        id: row.get("id")?,
        bot_id: row.get("bot_id")?,
        number: row.get::<_, i64>("number")? as u32,
        title: row.get("title")?,
        prompt: row.get("prompt")?,
        request: row.get("request")?,
        project: row.get::<_, Option<String>>("project")?.filter(|value| !value.is_empty()),
        status: BotTaskStatus::from_str_lossy(&row.get::<_, String>("status")?)
            .unwrap_or(BotTaskStatus::Failed),
        chat_id: row
            .get::<_, Option<String>>("chat_id")?
            .filter(|id| !id.is_empty()),
        result: row.get("result")?,
        error: row.get("error")?,
        created_at: timestamp(row.get("created_at")?),
        updated_at: timestamp(row.get("updated_at")?),
        finished_at: row.get::<_, Option<i64>>("finished_at")?.map(timestamp),
    })
}

fn task_summary(task: BotTask) -> BotTaskSummary {
    let source = task
        .result
        .as_deref()
        .filter(|text| !text.trim().is_empty())
        .or(task.error.as_deref())
        .unwrap_or("");
    let flat = source.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut summary: String = flat.chars().take(180).collect();
    if flat.chars().count() > 180 {
        summary.push('…');
    }
    BotTaskSummary {
        id: task.id,
        bot_id: task.bot_id,
        number: task.number,
        title: task.title,
        status: task.status,
        project: task.project,
        chat_id: task.chat_id,
        result_summary: summary,
        updated_at: task.updated_at,
    }
}

pub(crate) fn read_ticket_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Ticket> {
    let need_kind: Option<String> = row.get("need_kind")?;
    let need = need_kind.map(|kind| Need {
        kind: NeedKind::from_str_lossy(&kind).unwrap_or(NeedKind::Input),
        source: row
            .get::<_, Option<String>>("need_source")
            .ok()
            .flatten()
            .and_then(|source| NeedSource::from_str_lossy(&source))
            .unwrap_or(NeedSource::Session),
        note: row.get::<_, Option<String>>("need_note").ok().flatten().unwrap_or_default(),
        question: row.get("need_question").ok().flatten(),
        options: row
            .get::<_, Option<String>>("need_options")
            .ok()
            .flatten()
            .and_then(|options| serde_json::from_str(&options).ok())
            .unwrap_or_default(),
        responsible: row
            .get::<_, Option<String>>("need_responsible")
            .ok()
            .flatten()
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| "owner".into()),
        wake_condition: row
            .get::<_, Option<String>>("need_wake_condition")
            .ok()
            .flatten()
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| "supervisor patrol".into()),
        expires_at: row
            .get::<_, Option<i64>>("need_expires_at")
            .ok()
            .flatten()
            .map(timestamp),
    });
    let worktree_path: Option<String> = row.get("worktree_path")?;
    let worktree = worktree_path.map(|path| WorktreeRef {
        path,
        branch: row
            .get::<_, Option<String>>("worktree_branch")
            .ok()
            .flatten()
            .unwrap_or_default(),
    });
    Ok(Ticket {
        id: row.get("id")?,
        bot_id: row.get("bot_id")?,
        number: row.get::<_, i64>("number")? as u32,
        title: row.get("title")?,
        // Added after the original table, so a pre-slug ledger reads it as
        // empty (the column is `NOT NULL DEFAULT ''`).
        branch_slug: row.get::<_, String>("branch_slug").ok().unwrap_or_default(),
        brief: row.get("brief")?,
        done_means: row.get("done_means")?,
        request: row.get("request")?,
        status: TicketStatus::from_str_lossy(&row.get::<_, String>("status")?)
            .unwrap_or(TicketStatus::Todo),
        control_stage: row
            .get::<_, Option<String>>("control_stage")
            .ok()
            .flatten()
            .and_then(|stage| ControlStage::from_str_lossy(&stage))
            .unwrap_or_else(|| {
                match TicketStatus::from_str_lossy(&row.get::<_, String>("status").unwrap_or_default())
                    .unwrap_or(TicketStatus::Todo)
                {
                    TicketStatus::Todo => ControlStage::Queued,
                    TicketStatus::Running | TicketStatus::Waiting => ControlStage::Open,
                    TicketStatus::Done | TicketStatus::Cancelled => ControlStage::Closed,
                }
            }),
        last_seq: row.get::<_, Option<i64>>("last_seq").ok().flatten().unwrap_or(0).max(0) as u64,
        result_revision: row
            .get::<_, Option<i64>>("result_revision")
            .ok()
            .flatten()
            .unwrap_or(0)
            .max(0) as u64,
        goal_revision: row.get::<_, i64>("goal_revision").unwrap_or(0).max(0) as u64,
        control_revision: row.get::<_, i64>("control_revision").unwrap_or(0).max(0) as u64,
        paused: row.get::<_, Option<i64>>("paused").ok().flatten().unwrap_or(0) != 0,
        review_pending: row
            .get::<_, Option<i64>>("review_pending")
            .ok()
            .flatten()
            .unwrap_or(0)
            != 0,
        need,
        project: ProjectBinding {
            space_id: row.get("space_id")?,
            alias: row.get("alias")?,
            base_branch: row.get("base_branch")?,
            checkout: parse_enum::<CheckoutMode>(
                &row.get::<_, String>("checkout")?,
                CheckoutMode::Worktree,
            ),
            instructions: row.get("instructions")?,
        },
        worker_chat_id: row
            .get::<_, Option<String>>("worker_chat_id")?
            .filter(|id| !id.is_empty()),
        worktree,
        attempt: row.get::<_, i64>("attempt")? as u8,
        created_at: timestamp(row.get("created_at")?),
        updated_at: timestamp(row.get("updated_at")?),
        closed_at: row.get::<_, Option<i64>>("closed_at")?.map(timestamp),
        // These two columns exist only after the additive migration, so a
        // pre-result ledger reads them as `None` / the default policy.
        result: read_result(row.get::<_, Option<String>>("result").ok().flatten()),
        completion_policy: row
            .get::<_, Option<String>>("completion_policy")
            .ok()
            .flatten()
            .and_then(|policy| TicketCompletionPolicy::from_str_lossy(&policy))
            .unwrap_or_default(),
        // Added after the original table; a pre-archive ledger reads 0.
        archived: row
            .get::<_, Option<i64>>("archived")
            .ok()
            .flatten()
            .unwrap_or(0)
            != 0,
    })
}

fn read_heartbeat_run(row: &rusqlite::Row<'_>) -> rusqlite::Result<crate::model::HeartbeatRun> {
    Ok(crate::model::HeartbeatRun {
        id: row.get(0)?,
        bot_id: row.get(1)?,
        trigger: row.get(2)?,
        fingerprint: row.get(3)?,
        silent: row.get::<_, i64>(4)? != 0,
        summary: row.get(5)?,
        suggestions_json: row.get(6)?,
        sent: row.get::<_, i64>(7)? != 0,
        tokens: row.get::<_, i64>(8)?.max(0) as u32,
        created_at: timestamp(row.get(9)?),
    })
}

fn read_dispatch_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<DispatchLease> {
    Ok(DispatchLease {
        attempt_key: row.get("attempt_key")?,
        ticket_id: row.get("ticket_id")?,
        bot_id: row.get("bot_id")?,
        event_id: row.get("event_id")?,
        attempt: row.get::<_, i64>("attempt")? as u8,
        owner: row.get("owner")?,
        state: row.get("state")?,
        worker_chat_id: row.get("worker_chat_id")?,
        lease_expires_at: timestamp(row.get("lease_expires_at")?),
        heartbeat_at: timestamp(row.get("heartbeat_at")?),
    })
}

fn read_worktree_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<BotWorktree> {
    Ok(BotWorktree {
        id: row.get("id")?,
        ticket_id: row.get("ticket_id")?,
        attempt_key: row.get("attempt_key")?,
        repo_path: row.get("repo_path")?,
        path: row.get("path")?,
        branch: row.get("branch")?,
        base_branch: row.get("base_branch")?,
        base_sha: row.get("base_sha")?,
        state: row.get("state")?,
        created_at: timestamp(row.get("created_at")?),
        updated_at: timestamp(row.get("updated_at")?),
    })
}

/// How far a lease reaches from now.
fn lease_delta(lease: std::time::Duration) -> chrono::TimeDelta {
    chrono::TimeDelta::from_std(lease).unwrap_or_else(|_| chrono::TimeDelta::seconds(90))
}

/// The pre-intent trigger key: one quoted request inside a home message.
fn home_quote_event_id(source: &str, message_id: &str, quote: &str) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(quote.trim().as_bytes());
    format!("home:{source}:{message_id}:{digest:x}")
}

/// One quoted request and one ask (title/brief/acceptance) inside a home
/// message is the dispatch identity: a retry repeats both and finds its
/// ticket, while another quote or another ask from the same message is an
/// independent request. Never key only on the message id or the quote — one
/// message can carry several separate asks, and two asks may quote the same
/// user words.
fn home_event_id(source: &str, message_id: &str, quote: &str, intent: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(quote.trim().as_bytes());
    hasher.update([0u8]);
    hasher.update(intent.as_bytes());
    let digest = hasher.finalize();
    format!("home:{source}:{message_id}:{digest:x}")
}

pub(crate) fn claim_queued_in_tx(
    transaction: &rusqlite::Transaction<'_>,
    ticket_id: &str,
    event_id: &str,
    owner: &str,
    lease: std::time::Duration,
    emit_status_event: bool,
) -> Result<Option<DispatchLease>> {
    // The same trigger already owns this ticket.
    let live: Option<String> = transaction
        .query_row(
            "SELECT state FROM ticket_dispatches
             WHERE ticket_id = ?1 AND event_id = ?2
             ORDER BY updated_at DESC LIMIT 1",
            params![ticket_id, event_id],
            |row| row.get(0),
        )
        .optional()?;
    if live.as_deref().is_some_and(|state| {
        state == DISPATCH_CLAIMED || state == DISPATCH_DISPATCHED
    }) {
        return Ok(None);
    }
    let now = Utc::now();
    // A ticket that still has a live lease is not claimable, even
    // when it is back in `todo`. A worker whose turn was interrupted
    // (the engine's progress nudge aborts a turn exactly like a
    // person stopping the chat does) puts the ticket back in the
    // queue while the worker itself carries on; the lease is what
    // says that worker is still there. Taking the ticket now would
    // put a second worker on the same ticket.
    let busy: Option<String> = transaction
        .query_row(
            "SELECT attempt_key FROM ticket_dispatches
             WHERE ticket_id = ?1
               AND state IN (?2, ?3)
               AND lease_expires_at > ?4
             LIMIT 1",
            params![
                ticket_id,
                DISPATCH_CLAIMED,
                DISPATCH_DISPATCHED,
                now.timestamp()
            ],
            |row| row.get(0),
        )
        .optional()?;
    if busy.is_some() || outcome::unresolved_action(&transaction, ticket_id)?.is_some() {
        return Ok(None);
    }
    let candidate = transaction
        .query_row(
            "SELECT * FROM tickets WHERE id = ?1 AND status = 'todo'
               AND control_stage = 'queued' AND paused = 0 AND archived = 0",
            [ticket_id],
            read_ticket_row,
        )
        .optional()?;
    let Some(candidate) = candidate else { return Ok(None); };
    if candidate_bot_is_paused(&transaction, &candidate.bot_id)? {
        return Ok(None);
    }
    if candidate.completion_policy == TicketCompletionPolicy::VerifiedPullRequest
        && has_unsettled_dispatch(&transaction, ticket_id)?
    {
        return Ok(None);
    }
    if !dispatch_has_room(&transaction, &candidate)? {
        return Err(StoreError::DispatchAtCapacity);
    }
    // The claim itself: only a ticket that is still queued may be
    // taken, and only one writer wins this row.
    let claimed = transaction.execute(
        "UPDATE tickets SET status = 'running', control_stage = 'open',
             paused = 0, review_pending = 0, need_kind = NULL, need_note = NULL,
             need_question = NULL, need_options = NULL, updated_at = ?2
         WHERE id = ?1 AND status = 'todo' AND control_stage = 'queued'",
        params![ticket_id, now.timestamp()],
    )?;
    if claimed == 0 {
        return Ok(None);
    }
    let (bot_id, attempt): (String, i64) = transaction.query_row(
        "SELECT bot_id, attempt FROM tickets WHERE id = ?1",
        [ticket_id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let attempt_key = format!("dp_{}", uuid::Uuid::new_v4());
    let expires_at = now + lease_delta(lease);
    transaction.execute(
        "INSERT INTO ticket_dispatches (attempt_key, ticket_id, bot_id, event_id,
             attempt, owner, state, worker_chat_id, lease_expires_at, heartbeat_at,
             created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, NULL, ?8, ?9, ?10, ?10)",
        params![
            attempt_key,
            ticket_id,
            bot_id,
            event_id,
            attempt,
            owner,
            DISPATCH_CLAIMED,
            expires_at.timestamp(),
            now.timestamp(),
            now.timestamp(),
        ],
    )?;
    if emit_status_event {
        insert_event(
            &transaction,
            &TicketEvent {
                id: 0,
                ticket_id: ticket_id.to_string(),
                at: now,
                kind: "status".into(),
                actor: "bot".into(),
                data: serde_json::json!({
                    "from": TicketStatus::Todo.as_str(),
                    "to": TicketStatus::Running.as_str(),
                    "attemptKey": attempt_key,
                    "eventId": event_id,
                }),
            },
        )?;
    }
    Ok(Some(DispatchLease {
        attempt_key,
        ticket_id: ticket_id.to_string(),
        bot_id,
        event_id: event_id.to_string(),
        attempt: attempt as u8,
        owner: owner.to_string(),
        state: DISPATCH_CLAIMED.to_string(),
        worker_chat_id: None,
        lease_expires_at: expires_at,
        heartbeat_at: now,
    }))
}

/// Insert one ticket row (`todo`) and its `created` event, inside the
/// caller's transaction, and read it back on the same connection.
pub(crate) fn insert_ticket(conn: &Connection, new: &NewTicket) -> Result<Ticket> {
    // Tickets share one primary key, even across Bots.
    let number: i64 = conn.query_row(
        "UPDATE bot_ticket_sequence SET last_number = last_number + 1
         WHERE singleton = 1 RETURNING last_number",
        [],
        |row| row.get(0),
    )?;
    let now = Utc::now();
    let id = crate::ids::ticket_id(u32::try_from(number)
        .map_err(|_| StoreError::Invalid("工单编号已耗尽".into()))?);
    conn.execute(
        "INSERT INTO tickets (id, number, bot_id, title, brief, done_means, request,
             status, control_stage, need_kind, need_note, need_question, need_options,
             space_id, alias, base_branch, checkout, instructions,
             attempt, created_at, updated_at, completion_policy, branch_slug, goal_revision)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'todo', 'queued', NULL, NULL, NULL, NULL,
             ?8, ?9, ?10, ?11, ?12, 0, ?13, ?13, ?14, ?15,
             CASE WHEN ?14 = 'verified-pull-request' THEN 1 ELSE 0 END)",
        params![
            id,
            number,
            new.bot_id,
            new.title,
            new.brief,
            new.done_means,
            new.request,
            new.project.space_id,
            new.project.alias,
            new.project.base_branch,
            enum_text(&new.project.checkout),
            new.project.instructions,
            now.timestamp(),
            new.completion_policy.as_str(),
            new.branch_slug,
        ],
    )?;
    let event = TicketEvent {
        id: 0,
        ticket_id: id.clone(),
        at: now,
        kind: "created".into(),
        actor: "owner".into(),
        data: serde_json::json!({ "requester": new.requester }),
    };
    insert_event(conn, &event)?;
    let ticket = conn.query_row("SELECT * FROM tickets WHERE id = ?1", [&id], read_ticket_row)?;
    outcome::remember_goal(conn, &ticket)?;
    Ok(ticket)
}

/// What must still hold for a worker result write to land.
enum ResultFence<'a> {
    /// The named dispatch attempt must still be the live, dispatched one.
    Attempt(&'a str),
    /// No attempt may hold the ticket; the binder is the resident watcher.
    Resident,
}

fn verified_target_matches(ticket: &Ticket, expected: &Ticket) -> bool {
    ticket.completion_policy == TicketCompletionPolicy::VerifiedPullRequest
        && ticket.control_stage == ControlStage::Open
        && !ticket.status.is_closed()
        && !ticket.paused
        && !ticket.archived
        && ticket.project.checkout == nia_proto::bot::CheckoutMode::Worktree
        && ticket.worktree.is_some()
        && ticket.worker_chat_id.is_some()
        && ticket.result_revision == expected.result_revision
        && ticket.goal_revision == expected.goal_revision
        && ticket.control_revision == expected.control_revision
        && ticket.result == expected.result
        && ticket.attempt == expected.attempt
        && ticket.project == expected.project
        && ticket.worktree == expected.worktree
        && ticket.worker_chat_id == expected.worker_chat_id
        && ticket.title == expected.title
        && ticket.brief == expected.brief
        && ticket.done_means == expected.done_means
}

const DEVICE_WORKER_LIMIT: u32 = 5;

fn dispatch_has_room(conn: &Connection, ticket: &Ticket) -> Result<bool> {
    let limits = conn.query_row(
        "SELECT max_concurrent_tickets FROM bots WHERE id = ?1",
        [&ticket.bot_id],
        |row| row.get::<_, u32>(0),
    ).optional()?;
    let Some(bot_limit) = limits else { return Ok(false); };
    let (total, for_bot, for_shared_space): (u32, u32, u32) = conn.query_row(
        "SELECT COUNT(DISTINCT t.id),
                COUNT(DISTINCT CASE WHEN t.bot_id = ?2 THEN t.id END),
                COUNT(DISTINCT CASE WHEN t.space_id = ?3 AND t.checkout = 'shared' THEN t.id END)
         FROM ticket_dispatches d JOIN tickets t ON t.id = d.ticket_id
         WHERE d.state IN ('claimed', 'dispatched') AND t.id != ?1",
        params![ticket.id, ticket.bot_id, ticket.project.space_id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    if total >= DEVICE_WORKER_LIMIT
        || for_bot >= bot_limit
        || (ticket.project.checkout == CheckoutMode::Shared && for_shared_space > 0)
    {
        return Ok(false);
    }
    Ok(true)
}

fn candidate_bot_is_paused(conn: &Connection, bot_id: &str) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT paused FROM bots WHERE id = ?1", [bot_id], |row| row.get::<_, bool>(0),
    ).optional()?.unwrap_or(true))
}

fn has_unsettled_dispatch(conn: &Connection, ticket_id: &str) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM ticket_dispatches
         WHERE ticket_id = ?1 AND state IN (?2, ?3))",
        params![ticket_id, DISPATCH_CLAIMED, DISPATCH_DISPATCHED],
        |row| row.get(0),
    )?)
}

fn control_stage_for(status: TicketStatus) -> ControlStage {
    match status {
        TicketStatus::Todo => ControlStage::Queued,
        TicketStatus::Running | TicketStatus::Waiting => ControlStage::Open,
        TicketStatus::Done | TicketStatus::Cancelled => ControlStage::Closed,
    }
}

fn insert_event(conn: &Connection, event: &TicketEvent) -> Result<i64> {
    conn.execute(
        "INSERT INTO ticket_events (ticket_id, at, kind, actor, data)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            event.ticket_id,
            event.at.timestamp(),
            event.kind,
            event.actor,
            serde_json::to_string(&event.data).unwrap_or_else(|_| "{}".into()),
        ],
    )?;
    Ok(conn.last_insert_rowid())
}

/// Persist a ticket's result as one JSON column. An empty `result` is refused
/// by the callers, not here — this writes whatever it is given.
fn write_result(conn: &Connection, ticket_id: &str, result: &TicketResult) -> Result<()> {
    let result = result.sanitized();
    conn.execute(
        "UPDATE tickets SET result = ?2 WHERE id = ?1",
        params![
            ticket_id,
            serde_json::to_string(&result).unwrap_or_else(|_| "{}".into()),
        ],
    )?;
    Ok(())
}

/// Deserialize a ticket's result column. A `NULL` (or malformed) column is the
/// same thing as "no result yet". Placeholder pull request links recorded by
/// older builds are dropped on the way out, together with the delivery flags
/// they carried.
fn read_result(json: Option<String>) -> Option<TicketResult> {
    json.and_then(|text| serde_json::from_str::<TicketResult>(&text).ok())
        .map(|result| result.sanitized())
}

/// A delivery record whose placeholder PR link (and the merge/CI flags it
/// carried) is stripped; anything a real URL left behind stays as recorded.
fn sanitize_delivery(mut record: crate::delivery::DeliveryRecord) -> crate::delivery::DeliveryRecord {
    if record
        .pull_request
        .as_deref()
        .is_some_and(|url| nia_proto::bot::real_pull_request_url(url).is_none())
    {
        record.pull_request = None;
        record.merged = false;
        record.ci_passed = false;
    }
    record
}

fn channel_kind(raw: &str) -> rusqlite::Result<crate::channel::ChannelKind> {
    match raw {
        "feishu" => Ok(crate::channel::ChannelKind::Feishu),
        other => Err(rusqlite::Error::FromSqlConversionFailure(
            0,
            rusqlite::types::Type::Text,
            format!("unknown channel: {other}").into(),
        )),
    }
}

fn read_channel_session_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<crate::channel::ChannelSession> {
    let channel: String = row.get(2)?;
    Ok(crate::channel::ChannelSession {
        chat_id: row.get(0)?,
        bot_id: row.get(1)?,
        channel: channel_kind(&channel)?,
        created_at: timestamp(row.get(3)?),
        updated_at: timestamp(row.get(4)?),
    })
}

fn read_channel_turn_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<crate::channel::ChannelTurn> {
    Ok(crate::channel::ChannelTurn {
        queued_id: row.get(0)?,
        chat_id: row.get(1)?,
        bot_id: row.get(2)?,
        binding_id: row.get(3)?,
        conversation_id: row.get(4)?,
        thread_id: row.get(5)?,
        topic_id: row.get(6)?,
        external_message_id: row.get(7)?,
        sender_id: row.get(8)?,
        created_at: timestamp(row.get(9)?),
        replied_at: row.get::<_, Option<i64>>(10)?.map(timestamp),
    })
}

fn read_topic_binding_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<crate::channel::TopicBinding> {
    Ok(crate::channel::TopicBinding {
        id: row.get(0)?,
        bot_id: row.get(1)?,
        binding_id: row.get(2)?,
        conversation_id: row.get(3)?,
        topic_id: row.get(4)?,
        root_id: row.get(5)?,
        origin_message_id: row.get(6)?,
        ticket_id: row.get(7)?,
        created_at: timestamp(row.get(8)?),
        updated_at: timestamp(row.get(9)?),
    })
}

fn timestamp(seconds: i64) -> DateTime<Utc> {
    Utc.timestamp_opt(seconds, 0)
        .single()
        .unwrap_or_else(Utc::now)
}

/// The text an enum takes in the ledger: its serde spelling, without the
/// surrounding quotes.
fn enum_text<T: serde::Serialize>(value: &T) -> String {
    serde_json::to_value(value)
        .ok()
        .and_then(|value| value.as_str().map(str::to_string))
        .unwrap_or_default()
}

fn parse_enum<T: serde::de::DeserializeOwned>(text: &str, fallback: T) -> T {
    serde_json::from_value(serde_json::Value::String(text.to_string())).unwrap_or(fallback)
}

#[cfg(test)]
mod tests {
    use super::*;
    use nia_proto::bot::CheckoutMode;

    pub(super) fn store() -> BotStore {
        BotStore::open_in_memory().unwrap()
    }

    pub(super) fn bot(id: &str, name: &str) -> Bot {
        Bot {
            id: id.into(),
            name: name.into(),
            folder: name.to_lowercase(),
            harness: HarnessId::ClaudeCode,
            model: Some("sonnet".into()),
            home_chat_id: None,
            policy: BotPolicy::default(),
            projects: vec![ProjectBinding {
                space_id: "space_nia".into(),
                alias: "nia".into(),
                base_branch: "main".into(),
                checkout: CheckoutMode::Worktree,
                instructions: "用 scripts/dev.sh".into(),
            }],
            paused: false,
            avatar: None,
            device_id: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        }
    }

    #[test]
    fn legacy_bot_runtime_migrates_and_roundtrips_independent_worker() {
        let store = store();
        let mut bot = bot("bot_a", "Desk");
        store.upsert_bot(&bot).unwrap();
        store
            .with(|conn| {
                conn.execute("ALTER TABLE bots DROP COLUMN runtime_json", [])?;
                ensure_bot_policy_columns(conn)?;
                ensure_bot_policy_columns(conn)
            })
            .unwrap();
        let legacy = store.bot("bot_a").unwrap().unwrap();
        assert_eq!(legacy.home_config(), legacy.worker_config());
        assert_eq!(legacy.policy, bot.policy);
        bot.policy.runtime = serde_json::from_value(serde_json::json!({
            "slimClaude":true, "reasoning":"low",
            "worker":{"harness":"pi", "model":"custom", "reasoning":"high"}
        }))
        .unwrap();
        store.upsert_bot(&bot).unwrap();
        let mut saved = store.bot("bot_a").unwrap().unwrap();
        assert_eq!(saved.policy, bot.policy);
        assert_eq!(
            saved.home_config().reasoning,
            Some(nia_proto::ReasoningLevel::Low)
        );
        assert_eq!(saved.worker_config().harness, HarnessId::Pi);
        assert_eq!(saved.worker_config().model.as_deref(), Some("custom"));
        saved.policy.runtime.worker = None;
        assert_eq!(saved.worker_config().model.as_deref(), Some("sonnet"));
        assert_eq!(saved.worker_config().reasoning, None);
    }

    pub(super) fn ticket(title: &str) -> NewTicket {
        NewTicket {
            bot_id: "bot_1".into(),
            title: title.into(),
            branch_slug: String::new(),
            brief: "do it".into(),
            done_means: "tests pass".into(),
            request: "please".into(),
            project: ProjectBinding {
                space_id: "space_nia".into(),
                alias: "nia".into(),
                base_branch: "main".into(),
                checkout: CheckoutMode::Worktree,
                instructions: String::new(),
            },
            requester: Some("owner".into()),
            completion_policy: TicketCompletionPolicy::WorkerReport,
        }
    }

    fn verified_ticket(store: &BotStore) -> Ticket {
        let mut owner = bot("bot_1", "Verifier");
        owner.home_chat_id = Some("home".into());
        owner.policy.auto_merge_pr = true;
        store.upsert_bot(&owner).unwrap();
        let mut new = ticket("Deliver a verified PR");
        new.completion_policy = TicketCompletionPolicy::VerifiedPullRequest;
        let created = store.create_ticket(&new).unwrap();
        bind_verified_fixture(store, &created, "worker");
        let current = store.ticket(&created.id).unwrap().unwrap();
        store.record_resident_worker_result(&current, &TicketResult {
            summary: "worker said it was green".into(),
            pull_request: Some("https://github.com/acme/nia/pull/12".into()),
            ci_passed: true,
            ..Default::default()
        }).unwrap()
    }

    pub(super) fn bind_verified_fixture(store: &BotStore, ticket: &Ticket, chat: &str) {
        let duration = std::time::Duration::from_secs(90);
        let lease = store.claim_ticket(&ticket.id, "fixture", "engine", duration).unwrap().unwrap();
        let worktree = ticket.worktree.clone().unwrap_or_else(|| WorktreeRef {
            path: "/worktrees/verified".into(), branch: "nia/verified".into(),
        });
        assert!(store.bind_dispatch_worker(&lease, chat, Some(&worktree), duration).unwrap());
        store.end_dispatch(&lease.attempt_key, DISPATCH_FINISHED).unwrap();
    }

    #[test]
    fn verified_retries_persist_streak_notes_and_stream_events_until_cleared() {
        let store = store();
        let ticket = verified_ticket(&store);
        let update = |streak: u32, escalated: bool, outcome: &str, note: &str| VerifyRetryUpdate {
            goal_revision: ticket.goal_revision,
            streak,
            escalated,
            reason: "github-timeout".into(),
            detail: "GitHub 请求超时".into(),
            next_retry_at: Some(Utc::now() + chrono::Duration::seconds(30)),
            event_outcome: outcome.into(),
            note: note.into(),
            decision_needed: escalated,
            responsible: if escalated { "owner".into() } else { "engine".into() },
            wake_condition: if escalated {
                "owner 重试、PR 状态变化或 supervisor patrol 自动重查".into()
            } else {
                "下次自动重查、PR observation 或 supervisor patrol".into()
            },
        };

        // Below the cap: external wait owned by the engine, event recorded,
        // no owner notice yet.
        let state = store.record_verify_retry(&ticket, &update(1, false, "retrying", "暂时无法核验 PR：GitHub 请求超时（第 1/8 次重查）")).unwrap().unwrap();
        assert_eq!(state.streak, 1);
        assert!(!state.escalated);
        assert!(state.escalated_at.is_none());
        let waiting = store.ticket(&ticket.id).unwrap().unwrap();
        assert_eq!(waiting.status, TicketStatus::Waiting);
        let need = waiting.need.as_ref().unwrap();
        assert_eq!(need.kind, NeedKind::External);
        assert_eq!(need.source, NeedSource::Delivery);
        assert_eq!(need.responsible, "engine");
        assert!(need.note.contains("第 1/8 次重查"));
        assert!(store.pending_verified_notices().unwrap().is_empty());
        let events = store.events(&ticket.id).unwrap();
        let retry_events: Vec<_> = events.iter().filter(|event| event.kind == "verified-retry").collect();
        assert_eq!(retry_events.len(), 1);
        assert_eq!(retry_events[0].data["outcome"], "retrying");
        assert_eq!(retry_events[0].data["reason"], "github-timeout");
        assert_eq!(retry_events[0].data["attempt"], 1);
        assert!(retry_events[0].data["nextRetryAt"].as_str().is_some());
        assert_eq!(retry_events[0].data["responsible"], "engine");

        // A second attempt reuses the ticket snapshot from before the note
        // changed (the note is not part of the identity) and appends an event.
        let second = store.record_verify_retry(&ticket, &update(2, false, "retrying", "暂时无法核验 PR：GitHub 请求超时（第 2/8 次重查）")).unwrap().unwrap();
        assert_eq!(second.streak, 2);
        assert_eq!(store.verify_retry_state(&ticket.id).unwrap().unwrap().streak, 2);
        assert_eq!(store.events(&ticket.id).unwrap().iter().filter(|event| event.kind == "verified-retry").count(), 2);

        // At the cap: escalated review gate with owner/wake condition and a
        // notice to the owner; a patrol recheck records an event without
        // churning the note.
        let escalated = store.record_verify_retry(&ticket, &update(8, true, "escalated", "暂时无法核验 PR：GitHub 请求超时；已连续重查 8 次仍无法确认，已停止自动重查")).unwrap().unwrap();
        assert!(escalated.escalated);
        assert!(escalated.escalated_at.is_some());
        let waiting = store.ticket(&ticket.id).unwrap().unwrap();
        let need = waiting.need.as_ref().unwrap();
        assert_eq!(need.kind, NeedKind::Review);
        assert_eq!(need.responsible, "owner");
        assert_eq!(need.wake_condition, "owner 重试、PR 状态变化或 supervisor patrol 自动重查");
        assert_eq!(store.pending_verified_notices().unwrap().len(), 1);
        let escalated_event = store.events(&ticket.id).unwrap().into_iter().filter(|event| event.kind == "verified-retry").next_back().unwrap();
        assert_eq!(escalated_event.data["outcome"], "escalated");
        assert_eq!(escalated_event.data["responsible"], "owner");
        let before = store.ticket(&ticket.id).unwrap().unwrap().updated_at;
        let patrol = store.record_verify_retry(&ticket, &update(9, true, "patrol-recheck-failed", "暂时无法核验 PR：GitHub 请求超时；已连续重查 8 次仍无法确认，已停止自动重查")).unwrap().unwrap();
        assert_eq!(patrol.streak, 9);
        assert_eq!(patrol.escalated_at, escalated.escalated_at);
        assert_eq!(store.ticket(&ticket.id).unwrap().unwrap().updated_at, before);
        assert_eq!(store.events(&ticket.id).unwrap().iter().filter(|event| event.kind == "verified-retry").count(), 4);

        // Recovery clears the durable state and leaves a closing event.
        assert!(store.clear_verify_retry(&ticket.id, "recovered").unwrap());
        assert!(!store.clear_verify_retry(&ticket.id, "recovered").unwrap());
        assert!(store.verify_retry_state(&ticket.id).unwrap().is_none());
        let closing = store.events(&ticket.id).unwrap().into_iter().filter(|event| event.kind == "verified-retry").next_back().unwrap();
        assert_eq!(closing.data["outcome"], "recovered");
        assert_eq!(closing.data["previousStreak"], 9);
        assert_eq!(closing.data["previousEscalated"], true);
        assert_eq!(closing.data["lastReason"], "github-timeout");
    }

    #[test]
    fn verified_gate_carries_explicit_responsible_and_wake_condition() {
        let store = store();
        let ticket = verified_ticket(&store);
        assert!(store.record_verified_gate(
            &ticket, "无法核验 PR：gh 未登录或凭据失效；需要先修复后再重试或取消；未确认交付",
            true, "owner", "owner 修复 GitHub 连接或认证后重试，或 supervisor patrol 重新评估",
        ).unwrap());
        let waiting = store.ticket(&ticket.id).unwrap().unwrap();
        let need = waiting.need.as_ref().unwrap();
        assert_eq!(need.kind, NeedKind::Review);
        assert_eq!(need.responsible, "owner");
        assert!(need.wake_condition.contains("修复 GitHub 连接或认证"));
        assert_eq!(store.pending_verified_notices().unwrap().len(), 1);
        // Identical gate is not rewritten.
        assert!(!store.record_verified_gate(
            &ticket, "无法核验 PR：gh 未登录或凭据失效；需要先修复后再重试或取消；未确认交付",
            true, "owner", "owner 修复 GitHub 连接或认证后重试，或 supervisor patrol 重新评估",
        ).unwrap());
    }

    #[test]
    fn verified_ticket_closes_by_manual_confirmation_and_engine_gate_stays_strict() {
        let store = store();
        let ticket = verified_ticket(&store);
        assert!(store.record_verified_wait(&ticket, "引擎未记录可核验 PR，等人确认", true).unwrap());
        let waiting = store.ticket(&ticket.id).unwrap().unwrap();
        // Without the manual marker the existing result cannot close it.
        assert!(store.set_ticket_status(&waiting.id, TicketStatus::Done, None, "bot").is_err());
        assert!(store.complete_ticket(&waiting.id, waiting.result.as_ref().unwrap(), "bot").is_err());

        let manual = crate::completion::manual_verified_result(
            waiting.result.as_ref(),
            None,
            waiting.worktree.as_ref(),
            None,
            "把这张工单标为 done",
        ).unwrap();
        assert!(store.complete_ticket(&waiting.id, &manual, "bot").is_err());
        let refreshed = store.record_resident_worker_result(&waiting, &TicketResult {
            summary: "worker 更新了结果".into(),
            ..waiting.result.clone().unwrap()
        }).unwrap();
        assert!(store.complete_manual_verified(&waiting, &manual).is_err());
        let done = store.complete_manual_verified(&refreshed, &manual).unwrap();
        assert_eq!(done.status, TicketStatus::Done);
        assert!(done.closed_at.is_some());
        let result = done.result.as_ref().unwrap();
        assert!(result.manual_confirmation);
        assert_eq!(result.user_instruction.as_deref(), Some("把这张工单标为 done"));
        assert!(!result.ci_passed);
        assert!(!result.merged);
        assert_eq!(result.pull_request.as_deref(), Some("https://github.com/acme/nia/pull/12"));
        assert_eq!(result.worktree.as_deref(), Some("/worktrees/verified"));
        assert_eq!(result.branch.as_deref(), Some("nia/verified"));
        let events = store.events(&ticket.id).unwrap();
        let closed_event = events.last().unwrap();
        assert_eq!(closed_event.data["manual"], true);
        assert_eq!(closed_event.data["result"]["manualConfirmation"], true);
        // A hand-closed verified ticket stays closed.
        assert!(store.set_ticket_status(&ticket.id, TicketStatus::Todo, None, "owner").is_err());
        assert!(store.set_ticket_status(&ticket.id, TicketStatus::Running, None, "owner").is_err());

        // The engine gate keeps rejecting manual flags and still accepts a
        // genuine worker result that it verifies itself.
        let second = verified_ticket(&store);
        let (head, base) = ("a".repeat(40), "b".repeat(40));
        let manual_second = crate::completion::manual_verified_result(
            second.result.as_ref(),
            None,
            second.worktree.as_ref(),
            None,
            "人工收口",
        ).unwrap();
        assert!(store.complete_verified_pull_request(&second, &manual_second, (&head, &base)).is_err());
        let forged = TicketResult {
            manual_confirmation: true,
            ci_passed: true,
            ..second.result.clone().unwrap()
        };
        assert!(store.complete_verified_pull_request(&second, &forged, (&head, &base)).is_err());
        let auto = store.complete_verified_pull_request(
            &second,
            second.result.as_ref().unwrap(),
            (&head, &base),
        ).unwrap();
        assert_eq!(auto.status, TicketStatus::Done);
        let auto_result = auto.result.as_ref().unwrap();
        assert!(!auto_result.manual_confirmation);
        assert!(auto_result.ci_passed);
        assert!(auto_result.user_instruction.is_none());
    }

    #[test]
    fn verified_delivery_needs_the_engine_gate_and_persists_a_notice() {
        let store = store();
        let ticket = verified_ticket(&store);
        let result = ticket.result.as_ref().unwrap();
        let (head, base) = ("a".repeat(40), "b".repeat(40));
        assert!(store.complete_ticket(&ticket.id, result, "worker").is_err());
        assert!(store.complete_ticket(&ticket.id, result, "verified-delivery").is_err());
        assert!(store.set_ticket_status_by_hand(&ticket.id, TicketStatus::Done).is_err());
        assert!(store.complete_verified_pull_request(&ticket, result, ("bad", &base)).is_err());
        assert!(store.record_verified_wait(&ticket, "waiting for checks", false).unwrap());
        assert!(store.inbox_items().unwrap().is_empty());
        store.advance_worker_cursor(&ticket.id, "worker", 42).unwrap();
        let done = store.complete_verified_pull_request(&ticket, result, (&head, &base)).unwrap();
        assert_eq!(done.status, TicketStatus::Done);
        assert_eq!(done.last_seq, 42);
        assert!(store.complete_verified_pull_request(&ticket, result, (&head, &base)).is_err());
        assert!(store.record_result(&ticket.id, &TicketResult::default(), "worker").is_err());
        assert!(store.record_resident_worker_result(&ticket, &TicketResult::default()).unwrap().result.is_some());
        let events = store.events(&ticket.id).unwrap();
        let proof = &events.last().unwrap().data["verifiedRevision"];
        assert_eq!(proof["head"], head);
        assert_eq!(proof["base"], base);
        assert_eq!(proof["provider"], "github");
        let notices = store.pending_verified_notices().unwrap();
        assert_eq!(notices.len(), 1);
        assert!(notices[0].2.contains("未自动合并"));
        store.settle_verified_notice(notices[0].0).unwrap();
        assert!(store.pending_verified_notices().unwrap().is_empty());
    }

    #[test]
    fn verified_state_and_results_reject_legacy_and_stale_writes() {
        use crate::projection::TicketProjection;
        use nia_proto::bot::OutcomeControl;

        let store = store();
        let ticket = verified_ticket(&store);
        let paused = store.control_outcome(&ticket.id, ticket.goal_revision, ticket.control_revision,
            OutcomeControl::Pause).unwrap();
        let running = TicketProjection {
            status: TicketStatus::Running, control_stage: ControlStage::Open,
            need: None, paused: false, review_pending: false,
        };
        assert!(store.apply_projection(&ticket.id, &running, None, "binder", "late").is_err());
        assert!(store.apply_current_projection(&ticket, &running, None, "binder", "late").is_err());
        assert!(store.set_ticket_status(&ticket.id, TicketStatus::Todo, None, "auto").is_err());
        assert!(store.set_ticket_status_by_hand(&ticket.id, TicketStatus::Cancelled).is_err());
        assert!(store.update_waiting_need(&ticket.id, paused.need.clone().unwrap(), "delivery").is_err());
        assert!(store.set_ticket_dispatch(&ticket.id, "other-worker", None, 0).is_err());
        assert!(store.set_ticket_archived(&ticket, true).is_err());
        store.advance_worker_cursor(&ticket.id, "other-worker", 99).unwrap();
        assert!(store.record_result(&ticket.id, &TicketResult::default(), "worker").is_err());
        assert!(store.record_worker_failure(&ticket, None, "late").unwrap().is_none());
        assert_eq!(store.ticket(&ticket.id).unwrap().unwrap(), paused);
    }

    #[test]
    fn a_dispatch_cannot_bind_a_late_worker_after_cancellation() {
        use nia_proto::bot::OutcomeControl;

        let store = store();
        store.upsert_bot(&bot("bot_1", "Desk")).unwrap();
        let mut request = ticket("Verified work");
        request.completion_policy = TicketCompletionPolicy::VerifiedPullRequest;
        let queued = store.create_ticket(&request).unwrap();
        let duration = std::time::Duration::from_secs(90);
        let claim = store.claim_ticket(&queued.id, "run", "engine", duration).unwrap().unwrap();
        let cancelled = store.control_outcome(&queued.id, queued.goal_revision, queued.control_revision,
            OutcomeControl::Cancel).unwrap();
        assert!(!store.bind_dispatch_worker(&claim, "late-worker", None, duration).unwrap());
        assert!(!store.dispatch_packet_is_current(&claim.attempt_key, "late-worker").unwrap());
        assert_eq!(store.ticket(&queued.id).unwrap().unwrap(), cancelled);
    }

    #[test]
    fn failure_releases_only_the_current_lease_and_preserves_the_verified_worker() {
        let store = store();
        let ticket = verified_ticket(&store);
        let duration = std::time::Duration::from_secs(90);
        let lease = store.resume_dispatch(&ticket.id, "resume", "engine", duration).unwrap().unwrap();
        let current = store.ticket(&ticket.id).unwrap().unwrap();
        assert!(store.heartbeat(&lease.attempt_key, duration + duration).unwrap());
        assert!(store.record_worker_failure(&current, Some(&lease), "old failure").unwrap().is_none());
        assert!(store.recover_leases(&[lease.clone()]).unwrap().is_empty());
        assert_eq!(store.ticket(&ticket.id).unwrap().unwrap(), current);
        let active = store.dispatch_by_key(&lease.attempt_key).unwrap().unwrap();
        let waiting = store.record_worker_failure(&current, Some(&active), "current failure").unwrap().unwrap();
        assert_eq!(waiting.status, TicketStatus::Waiting);
        assert_eq!(waiting.control_stage, ControlStage::Open);
        assert_eq!(waiting.worker_chat_id, current.worker_chat_id);
        assert_eq!(waiting.attempt, current.attempt + 1);
        assert!(waiting.need.as_ref().unwrap().note.contains("current failure"));
        assert!(store.live_dispatch(&ticket.id).unwrap().is_none());
        assert!(store.record_worker_failure(&waiting, Some(&active), "duplicate failure").unwrap().is_none());
    }

    #[test]
    fn verified_delivery_rejects_paused_cancelled_and_superseded_results() {
        let store = store();
        let ticket = verified_ticket(&store);
        let result = ticket.result.as_ref().unwrap();
        let (head, base) = ("a".repeat(40), "b".repeat(40));
        let current = store.record_resident_worker_result(&ticket, result).unwrap();
        assert!(store.complete_verified_pull_request(&ticket, result, (&head, &base)).is_err());
        let action = store.claim_delivery_continuation(
            &current, &head, &base, "test", std::time::Duration::from_secs(90),
        ).unwrap().unwrap();
        assert!(store.complete_verified_pull_request(&current, result, (&head, &base)).is_err());
        assert!(store.delivery_continuation_is_current(&current, &action.attempt_key).unwrap());
        assert!(store.pause_verified_worker("worker").unwrap());
        assert!(!store.delivery_continuation_is_current(&current, &action.attempt_key).unwrap());
        store.end_dispatch(&action.attempt_key, DISPATCH_FINISHED).unwrap();
        assert!(store.complete_verified_pull_request(&current, result, (&head, &base)).is_err());
        let paused = store.ticket(&ticket.id).unwrap().unwrap();
        let cancelled = store.control_outcome(&paused.id, paused.goal_revision, paused.control_revision,
            nia_proto::bot::OutcomeControl::Cancel).unwrap();
        assert_eq!(cancelled.status, TicketStatus::Cancelled);
        assert!(store.set_ticket_status_by_hand(&ticket.id, TicketStatus::Todo).is_err());
        assert!(store.complete_verified_pull_request(&cancelled, result, (&head, &base)).is_err());
        assert!(store.pending_verified_notices().unwrap().is_empty());
    }

    #[test]
    fn verified_conflict_budget_is_durable_and_unknown_actions_are_never_resent() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bot.sqlite");
        let store = BotStore::open(&path).unwrap();
        let ticket = verified_ticket(&store);
        let (head, base, next, third) = ("a".repeat(40), "b".repeat(40), "c".repeat(40), "d".repeat(40));
        let duration = std::time::Duration::from_secs(90);
        let first = store.claim_delivery_continuation(&ticket, &head, &base, "old", duration)
            .unwrap().unwrap();
        assert_eq!(store.outcome_attempt_count(&ticket.id, ticket.goal_revision).unwrap(), 1);
        assert!(store.claim_delivery_continuation(&ticket, &next, &base, "old", duration).unwrap().is_none());
        store.end_dispatch(&first.attempt_key, DISPATCH_FINISHED).unwrap();
        assert!(store.claim_delivery_continuation(&ticket, &head, &base, "old", duration).unwrap().is_none());
        let second = store.claim_delivery_continuation(&ticket, &next, &base, "old", duration)
            .unwrap().unwrap();
        assert!(store.begin_outcome_action(&ticket, &second.attempt_key).unwrap());
        assert_eq!(store.outcome_attempt_count(&ticket.id, ticket.goal_revision).unwrap(), 2);
        drop(store);
        let reopened = BotStore::open(&path).unwrap();
        assert_eq!(reopened.recover_leases(std::slice::from_ref(&second)).unwrap().len(), 1);
        assert_eq!(reopened.dispatch_by_key(&second.attempt_key).unwrap().unwrap().state, DISPATCH_LOST);
        for revision in [&head, &next, &third] {
            assert!(reopened.claim_delivery_continuation(&ticket, revision, &base, "new", duration).unwrap().is_none());
        }
        assert_eq!(reopened.unresolved_outcome_action(&ticket.id).unwrap(), Some((second.attempt_key.clone(), false)));
        let [(attempt_key, worker, message_id)] = reopened.pending_outcome_receipts().unwrap().try_into().unwrap();
        assert_eq!(worker, "worker");
        assert_eq!(message_id, format!("bot-delivery-action-{attempt_key}"));
        assert!(reopened.confirm_outcome_receipt(&attempt_key).unwrap());
        assert!(!reopened.confirm_outcome_receipt(&attempt_key).unwrap());
        assert_eq!(reopened.unresolved_outcome_action(&ticket.id).unwrap(), Some((attempt_key.clone(), true)));
        assert!(reopened.complete_verified_pull_request(
            &ticket, ticket.result.as_ref().unwrap(), (&third, &base)
        ).is_err());
        assert_eq!(reopened.inbox_items().unwrap().len(), 1);
        assert_eq!(reopened.pending_verified_notices().unwrap().len(), 1);
        let resolved = reopened.control_outcome(
            &ticket.id,
            ticket.goal_revision,
            ticket.control_revision,
            nia_proto::bot::OutcomeControl::ResolveAction {
                attempt_key, note: "Checked the original worker and remote head".into(),
            },
        ).unwrap();
        assert!(reopened.unresolved_outcome_action(&ticket.id).unwrap().is_none());
        assert!(resolved.paused);
        assert!(reopened.complete_verified_pull_request(&resolved, resolved.result.as_ref().unwrap(), (&third, &base)).is_err());
        let resumed = reopened.control_outcome(
            &ticket.id, resolved.goal_revision, resolved.control_revision, nia_proto::bot::OutcomeControl::Resume,
        ).unwrap();
        assert!(reopened.claim_delivery_continuation(&resumed, &third, &base, "new", duration).unwrap().is_none());
        assert!(reopened.complete_verified_pull_request(&resumed, resumed.result.as_ref().unwrap(), (&third, &base)).is_ok());
    }

    #[test]
    fn cancelling_drops_late_dispatch_packets_and_quiet_notices() {
        let store = store();
        let ticket = verified_ticket(&store);
        let action = store.claim_delivery_continuation(
            &ticket, &"a".repeat(40), &"b".repeat(40), "old", std::time::Duration::from_secs(90),
        ).unwrap().unwrap();
        assert!(store.dispatch_packet_is_current(&action.attempt_key, "worker").unwrap());
        assert!(store.queue_quiet_worker_notice(&action.attempt_key).unwrap());
        assert!(!store.queue_quiet_worker_notice(&action.attempt_key).unwrap());
        assert_eq!(store.due_verified_notices().unwrap().len(), 1);
        store.control_outcome(&ticket.id, ticket.goal_revision, ticket.control_revision,
            nia_proto::bot::OutcomeControl::Cancel).unwrap();
        assert!(!store.dispatch_packet_is_current(&action.attempt_key, "worker").unwrap());
        assert!(store.due_verified_notices().unwrap().is_empty());
        assert!(store.resume_dispatch(&ticket.id, "late", "owner", std::time::Duration::from_secs(90)).unwrap().is_none());
    }

    #[test]
    fn conflict_repair_budget_survives_a_human_retry() {
        let store = store();
        let ticket = verified_ticket(&store);
        let (head, base, next) = ("a".repeat(40), "b".repeat(40), "c".repeat(40));
        let duration = std::time::Duration::from_secs(90);
        let first = store.claim_delivery_continuation(&ticket, &head, &base, "engine", duration).unwrap().unwrap();
        store.end_dispatch(&first.attempt_key, DISPATCH_FINISHED).unwrap();
        let second = store.claim_delivery_continuation(&ticket, &next, &base, "engine", duration).unwrap().unwrap();
        store.end_dispatch(&second.attempt_key, DISPATCH_FINISHED).unwrap();
        let current = store.ticket(&ticket.id).unwrap().unwrap();
        let queued = store.retry_current_ticket(&current).unwrap();
        assert_eq!(queued.goal_revision, ticket.goal_revision);
        assert_eq!(store.outcome_attempt_count(&ticket.id, queued.goal_revision).unwrap(), 2);
        bind_verified_fixture(&store, &queued, "replacement");
        let retried = store.ticket(&ticket.id).unwrap().unwrap();
        assert!(store.claim_delivery_continuation(&retried, &"d".repeat(40), &head, "engine", duration).unwrap().is_none());
    }

    #[test]
    fn verified_worker_result_is_ignored_for_a_superseded_attempt_or_snapshot() {
        let store = store();
        let mut owner = bot("bot_1", "Verifier");
        owner.home_chat_id = Some("home".into());
        store.upsert_bot(&owner).unwrap();
        let mut new = ticket("verified result fence");
        new.completion_policy = TicketCompletionPolicy::VerifiedPullRequest;
        let created = store.create_ticket(&new).unwrap();
        let lease = store.claim_ticket(&created.id, "first", "owner", std::time::Duration::from_secs(3600))
            .unwrap().unwrap();
        assert!(store.bind_dispatch_worker(&lease, "worker", Some(&WorktreeRef {
            path: "/worktrees/verified".into(), branch: "nia/verified".into(),
        }), std::time::Duration::from_secs(3600)).unwrap());
        let ticket = store.ticket(&created.id).unwrap().unwrap();
        let result = TicketResult { summary: "worker said done".into(), ..Default::default() };
        let stale_key = store.record_outcome_worker_result(&ticket, "not-the-attempt", &result).unwrap();
        assert_eq!(stale_key.result_revision, ticket.result_revision);
        let recorded = store.record_outcome_worker_result(&ticket, &lease.attempt_key, &result).unwrap();
        assert_eq!(recorded.result_revision, ticket.result_revision + 1);
        let stale_snapshot = store.record_outcome_worker_result(&ticket, &lease.attempt_key, &result).unwrap();
        assert_eq!(stale_snapshot.result_revision, recorded.result_revision);
    }

    #[test]
    fn a_resident_binder_records_a_verified_result_once_the_lease_is_gone() {
        let store = store();
        let mut owner = bot("bot_1", "Verifier");
        owner.home_chat_id = Some("home".into());
        store.upsert_bot(&owner).unwrap();
        let mut new = ticket("resident result");
        new.completion_policy = TicketCompletionPolicy::VerifiedPullRequest;
        let created = store.create_ticket(&new).unwrap();
        let lease = store.claim_ticket(&created.id, "first", "owner", std::time::Duration::from_secs(3600))
            .unwrap().unwrap();
        assert!(store.bind_dispatch_worker(&lease, "worker", Some(&WorktreeRef {
            path: "/worktrees/verified".into(), branch: "nia/verified".into(),
        }), std::time::Duration::from_secs(3600)).unwrap());
        let ticket = store.ticket(&created.id).unwrap().unwrap();
        let result = TicketResult {
            summary: "worker said done".into(),
            pull_request: Some("https://github.com/blankPen/Nia/pull/220".into()),
            ..Default::default()
        };

        // While the attempt still holds the ticket the resident write is a
        // no-op: the lease-fenced attempt is the one that owns the result.
        let blocked = store.record_resident_worker_result(&ticket, &result).unwrap();
        assert_eq!(blocked.result_revision, ticket.result_revision);

        // The lease was released (recovered / finished) while the session
        // kept running; the resident binder still records the report.
        store.end_dispatch(&lease.attempt_key, DISPATCH_RELEASED).unwrap();
        let recorded = store.record_resident_worker_result(&ticket, &result).unwrap();
        assert_eq!(recorded.result_revision, ticket.result_revision + 1);
        assert_eq!(
            recorded.result.as_ref().and_then(|r| r.pull_request.as_deref()),
            Some("https://github.com/blankPen/Nia/pull/220")
        );

        // A snapshot that moved on (a newer result or attempt) is fenced.
        let stale = store.record_resident_worker_result(&ticket, &result).unwrap();
        assert_eq!(stale.result_revision, recorded.result_revision);
    }

    #[test]
    fn home_dispatch_separates_distinct_asks_and_reuses_retries() {
        let store = store();
        // One user message ("please") can carry two distinct asks. The title,
        // brief and acceptance tell them apart even though the quoted request
        // text is the same for both.
        let first = store
            .create_ticket_for_turn("home", "1", "please", &ticket("a"))
            .unwrap();
        let mut second_ask = ticket("another title");
        second_ask.brief = "a different brief".into();
        let second = store
            .create_ticket_for_turn("home", "1", "please", &second_ask)
            .unwrap();
        assert!(!first.reused && !second.reused);
        assert_ne!(first.ticket.id, second.ticket.id);

        // Retrying the same ask (even with folded whitespace/case) returns
        // the original receipt.
        let retry = store
            .create_ticket_for_turn("home", "1", "please", &second_ask)
            .unwrap();
        assert!(retry.reused);
        assert_eq!(retry.ticket.id, second.ticket.id);
        let mut reshaped = second_ask.clone();
        reshaped.title = "  Another   TITLE ".into();
        reshaped.done_means = " TESTS  pass".into();
        let retry = store
            .create_ticket_for_turn("home", "1", "please", &reshaped)
            .unwrap();
        assert!(retry.reused);
        assert_eq!(retry.ticket.id, second.ticket.id);

        // A second message from the same source in the short window is still
        // an accidental double-send when the ask matches.
        let double = store
            .create_ticket_for_turn("home", "2", "please", &ticket("a"))
            .unwrap();
        assert!(double.reused);
        assert_eq!(double.ticket.id, first.ticket.id);

        store
            .set_ticket_status(&first.ticket.id, TicketStatus::Cancelled, None, "owner")
            .unwrap();
        for id in ["1", "2"] {
            let replay = store
                .create_ticket_for_turn("home", id, "please", &ticket("a"))
                .unwrap();
            assert!(replay.reused);
            assert_eq!(replay.ticket.status, TicketStatus::Cancelled);
        }
        assert!(
            !store
                .create_ticket_for_turn("home", "3", "please", &ticket("new"))
                .unwrap()
                .reused
        );
        assert!(
            !store
                .create_ticket_for_turn("other-sender", "3", "please", &ticket("new"))
                .unwrap()
                .reused
        );
        let mut other = ticket("new");
        other.project.space_id = "another-project".into();
        assert!(
            !store
                .create_ticket_for_turn("home", "4", "please", &other)
                .unwrap()
                .reused
        );
        other.bot_id = "bot_2".into();
        assert!(
            !store
                .create_ticket_for_turn("home", "4", "please", &other)
                .unwrap()
                .reused
        );
        assert_eq!(store.task_board("bot_2").unwrap().tickets.len(), 1);
        assert_eq!(store.task_board("bot_1").unwrap().tickets.len(), 5);
    }

    #[test]
    fn legacy_turn_trigger_reuses_only_the_same_ask() {
        let store = store();
        let first = store
            .create_ticket_for_turn("home", "1", "please", &ticket("a"))
            .unwrap();
        // Rewrite the trigger into the pre-intent shape: bare message id.
        store
            .with(|db| {
                let intent = ticket_intent("a", "do it", "tests pass");
                let event_id = home_event_id("home", "1", "please", &intent);
                db.execute(
                    "UPDATE bot_triggers SET event_id = ?1 WHERE event_id = ?2",
                    params!["home:home:1", event_id],
                )?;
                Ok(())
            })
            .unwrap();
        let replay = store
            .create_ticket_for_turn("home", "1", "please", &ticket("a"))
            .unwrap();
        assert!(replay.reused);
        assert_eq!(replay.ticket.id, first.ticket.id);
        let other = store
            .create_ticket_for_turn("home", "1", "please", &ticket("different ask"))
            .unwrap();
        assert!(!other.reused);
        assert_ne!(other.ticket.id, first.ticket.id);
    }

    #[test]
    fn one_message_opens_each_quoted_request_and_reuses_the_same_quote() {
        let store = store();
        let mut first = ticket("修复工单状态");
        first.request = "1、工单卡在待审核；2、工单改名叫 issues".into();
        let first = store
            .create_ticket_for_turn("home", "m", "1、工单卡在待审核", &first)
            .unwrap();
        let mut second = ticket("工单改名 issues");
        second.request = "1、工单卡在待审核；2、工单改名叫 issues".into();
        let second = store
            .create_ticket_for_turn("home", "m", "2、工单改名叫 issues", &second)
            .unwrap();
        assert!(!first.reused && !second.reused);
        assert_ne!(first.ticket.id, second.ticket.id);

        // The same quote and the same ask again is a retried tool call.
        let mut retry = ticket("修复工单状态");
        retry.request = first.ticket.request.clone();
        retry.project.space_id = "another-project".into();
        let replay = store
            .create_ticket_for_turn("home", "m", " 1、工单卡在待审核 ", &retry)
            .unwrap();
        assert!(replay.reused);
        assert_eq!(replay.ticket.id, first.ticket.id);

        // Same quote but a different ask is a new request, not a retry.
        let mut other_ask = ticket("另一个诉求");
        other_ask.request = first.ticket.request.clone();
        let fourth = store
            .create_ticket_for_turn("home", "m", "1、工单卡在待审核", &other_ask)
            .unwrap();
        assert!(!fourth.reused);
        assert_ne!(fourth.ticket.id, first.ticket.id);
        assert_ne!(fourth.ticket.id, second.ticket.id);

        // Whole-message quote is just another quote: a second distinct one
        // still opens its own ticket instead of being folded into the first.
        let mut whole = ticket("另一个诉求");
        whole.request = first.ticket.request.clone();
        let third = store
            .create_ticket_for_turn("home", "m", "1、工单卡在待审核；2、工单改名叫 issues", &whole)
            .unwrap();
        assert!(!third.reused);
        assert_ne!(third.ticket.id, first.ticket.id);
        assert_ne!(third.ticket.id, second.ticket.id);
        assert_eq!(store.tickets("bot_1", None).unwrap().len(), 4);
    }

    #[test]
    fn concurrent_retries_open_once_and_replays_stay_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ledger");
        let first = BotStore::open(&path).unwrap();
        let second = BotStore::open(&path).unwrap();
        let gate = std::sync::Barrier::new(2);
        let send = |store: &BotStore, id| {
            gate.wait();
            store
                .create_ticket_for_turn("home", id, "please", &ticket("same ask"))
                .unwrap()
        };
        let (a, b) = std::thread::scope(|scope| {
            let a = scope.spawn(|| send(&first, "a"));
            let b = send(&second, "b");
            (a.join().unwrap(), b)
        });
        assert_eq!(a.ticket.id, b.ticket.id);
        assert_ne!(a.reused, b.reused);
        first
            .with(|db| {
                db.execute("UPDATE tickets SET created_at = created_at - 31", [])?;
                Ok(())
            })
            .unwrap();
        drop(first);
        drop(second);
        let store = BotStore::open(&path).unwrap();
        assert!(
            store
                .create_ticket_for_turn("home", "a", "please", &ticket("same ask"))
                .unwrap()
                .reused
        );
        assert!(
            !store
                .create_ticket_for_turn("home", "c", "please", &ticket("later"))
                .unwrap()
                .reused
        );
    }

    #[test]
    fn board_prioritizes_attention_and_keeps_counts_for_omitted_rows() {
        let store = store();
        for n in 0..15 {
            let t = store.create_ticket(&ticket(&n.to_string())).unwrap();
            if n == 0 {
                store
                    .set_ticket_status(&t.id, TicketStatus::Running, None, "bot")
                    .unwrap();
            } else if n < 4 {
                store
                    .set_ticket_status(&t.id, TicketStatus::Cancelled, None, "owner")
                    .unwrap();
            }
        }
        let board = store.task_board("bot_1").unwrap();
        assert_eq!(board.tickets[0].status, TicketStatus::Running);
        assert_eq!(board.tickets.len(), 10);
        assert!(board.counts.contains(&(TicketStatus::Todo, 11)));
        assert!(board.counts.contains(&(TicketStatus::Cancelled, 3)));
        assert!(
            board.tickets[8..]
                .iter()
                .all(|t| t.status == TicketStatus::Cancelled)
        );
    }

    #[test]
    fn a_bot_round_trips_through_the_ledger() {
        let store = store();
        store.upsert_bot(&bot("bot_1", "Code Steward")).unwrap();
        let read = store.bot("bot_1").unwrap().unwrap();
        assert_eq!(read.name, "Code Steward");
        assert_eq!(read.harness, HarnessId::ClaudeCode);
        assert_eq!(read.policy.max_concurrent_tickets, 10);
        assert_eq!(read.projects.len(), 1);
        assert_eq!(read.projects[0].alias, "nia");
        assert_eq!(read.projects[0].instructions, "用 scripts/dev.sh");
    }

    #[test]
    fn upserting_a_bot_replaces_its_projects() {
        let store = store();
        let mut bot = bot("bot_1", "Code Steward");
        store.upsert_bot(&bot).unwrap();
        bot.projects.clear();
        bot.projects.push(ProjectBinding {
            space_id: "space_relay".into(),
            alias: "relay".into(),
            base_branch: "main".into(),
            checkout: CheckoutMode::Shared,
            instructions: String::new(),
        });
        store.upsert_bot(&bot).unwrap();
        let read = store.bot("bot_1").unwrap().unwrap();
        assert_eq!(read.projects.len(), 1);
        assert_eq!(read.projects[0].alias, "relay");
    }

    #[test]
    fn removing_a_project_drops_the_binding_and_hides_the_space() {
        let store = store();
        let mut bot = bot("bot_1", "Code Steward");
        bot.projects.push(ProjectBinding {
            space_id: "space_relay".into(),
            alias: "relay".into(),
            base_branch: "main".into(),
            checkout: CheckoutMode::Worktree,
            instructions: String::new(),
        });
        store.upsert_bot(&bot).unwrap();
        assert!(store.remove_project("bot_1", "space_relay").unwrap());
        assert!(!store.remove_project("bot_1", "space_relay").unwrap());
        let read = store.bot("bot_1").unwrap().unwrap();
        assert_eq!(read.projects.len(), 1);
        assert_eq!(read.projects[0].space_id, "space_nia");
        assert_eq!(
            store.project_exclusions("bot_1").unwrap(),
            vec!["space_relay".to_owned()]
        );
        // Binding it again clears the removal.
        bot.projects = read.projects;
        bot.projects.push(ProjectBinding {
            space_id: "space_relay".into(),
            alias: "relay".into(),
            base_branch: "main".into(),
            checkout: CheckoutMode::Worktree,
            instructions: String::new(),
        });
        store.upsert_bot(&bot).unwrap();
        assert!(store.project_exclusions("bot_1").unwrap().is_empty());
    }

    #[test]
    fn forgetting_missing_projects_drops_bindings_and_exclusions() {
        let store = store();
        let mut bot = bot("bot_1", "Code Steward");
        bot.projects.push(ProjectBinding {
            space_id: "space_gone".into(),
            alias: "gone".into(),
            base_branch: "main".into(),
            checkout: CheckoutMode::Worktree,
            instructions: String::new(),
        });
        store.upsert_bot(&bot).unwrap();
        store.remove_project("bot_1", "space_other_gone").unwrap();
        let known: std::collections::HashSet<String> =
            ["space_nia".to_owned()].into_iter().collect();
        assert_eq!(store.forget_missing_projects(&known).unwrap(), 1);
        let read = store.bot("bot_1").unwrap().unwrap();
        assert_eq!(read.projects.len(), 1);
        assert_eq!(read.projects[0].space_id, "space_nia");
        assert!(store.project_exclusions("bot_1").unwrap().is_empty());
    }

    #[test]
    fn a_home_chat_finds_its_bot() {
        let store = store();
        store.upsert_bot(&bot("bot_1", "Code Steward")).unwrap();
        store.set_home_chat("bot_1", "chat_1").unwrap();
        let found = store.bot_for_home_chat("chat_1").unwrap().unwrap();
        assert_eq!(found.id, "bot_1");
        assert!(store.bot_for_home_chat("chat_other").unwrap().is_none());
    }

    #[test]
    fn tickets_number_up_per_bot() {
        let store = store();
        store.upsert_bot(&bot("bot_1", "Code Steward")).unwrap();
        let first = store.create_ticket(&ticket("one")).unwrap();
        let second = store.create_ticket(&ticket("two")).unwrap();
        assert_eq!(first.id, "NIA-1");
        assert_eq!(first.number, 1);
        assert_eq!(second.id, "NIA-2");
        assert_eq!(first.status, TicketStatus::Todo);
        let events = store.events("NIA-1").unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].kind, "created");
    }

    #[test]
    fn a_ticket_round_trips_its_branch_slug() {
        let store = store();
        store.upsert_bot(&bot("bot_1", "Code Steward")).unwrap();
        let mut new = ticket("把登录超时改成 30 秒");
        new.branch_slug = "limit-login-timeout".into();
        let created = store.create_ticket(&new).unwrap();
        assert_eq!(created.branch_slug, "limit-login-timeout");
        let read = store.ticket("NIA-1").unwrap().unwrap();
        assert_eq!(read.branch_slug, "limit-login-timeout");

        // A ticket opened without a slug round-trips as empty.
        let plain = store.create_ticket(&ticket("two")).unwrap();
        assert_eq!(plain.branch_slug, "");
        assert_eq!(store.ticket("NIA-2").unwrap().unwrap().branch_slug, "");
    }

    #[test]
    fn a_ticket_moves_only_where_the_state_machine_allows() {
        let store = store();
        store.upsert_bot(&bot("bot_1", "Code Steward")).unwrap();
        store.create_ticket(&ticket("one")).unwrap();
        let running = store
            .set_ticket_status("NIA-1", TicketStatus::Running, None, "bot")
            .unwrap();
        assert_eq!(running.status, TicketStatus::Running);
        // Done now needs a result; complete_ticket writes the two together.
        let done = store
            .complete_ticket(
                "NIA-1",
                &TicketResult {
                    summary: "finished".into(),
                    ..Default::default()
                },
                "bot",
            )
            .unwrap();
        assert!(done.closed_at.is_some());
        // A finished ticket can be reopened: back to the queue for a fresh
        // dispatch, clearing closed_at.
        let reopened = store
            .set_ticket_status("NIA-1", TicketStatus::Todo, None, "bot")
            .unwrap();
        assert_eq!(reopened.status, TicketStatus::Todo);
        assert!(reopened.closed_at.is_none(), "{reopened:?}");
        // And a closed ticket can go straight back to running.
        let running = store
            .set_ticket_status("NIA-1", TicketStatus::Running, None, "bot")
            .unwrap();
        store
            .complete_ticket(
                "NIA-1",
                &TicketResult {
                    summary: "again".into(),
                    ..Default::default()
                },
                "bot",
            )
            .unwrap();
        assert_eq!(running.status, TicketStatus::Running);
        let rerun = store
            .set_ticket_status("NIA-1", TicketStatus::Running, None, "bot")
            .unwrap();
        assert_eq!(rerun.status, TicketStatus::Running);
        assert!(rerun.closed_at.is_none());
    }

    #[test]
    fn a_waiting_ticket_keeps_its_need() {
        let store = store();
        store.upsert_bot(&bot("bot_1", "Code Steward")).unwrap();
        store.create_ticket(&ticket("one")).unwrap();
        store
            .set_ticket_status("NIA-1", TicketStatus::Running, None, "bot")
            .unwrap();
        let need = Need {
            kind: NeedKind::Input,
            source: NeedSource::Session,
            note: "要不要改 iOS？".into(),
            question: Some("要不要改 iOS？".into()),
            options: vec!["改".into(), "不改".into()],
            responsible: "owner".into(),
            wake_condition: "收到回答后恢复".into(),
            expires_at: None,
        };
        let waiting = store
            .set_ticket_status("NIA-1", TicketStatus::Waiting, Some(need.clone()), "worker")
            .unwrap();
        assert_eq!(waiting.need, Some(need));
        let inbox = store.inbox().unwrap();
        assert_eq!(inbox.len(), 1);
        // An answer sends it back to work.
        let running = store
            .set_ticket_status("NIA-1", TicketStatus::Running, None, "owner")
            .unwrap();
        assert_eq!(running.status, TicketStatus::Running);
        assert!(running.need.is_none());
    }

    #[test]
    fn a_review_wait_is_in_the_inbox_and_closes_on_finish() {
        let store = store();
        store.upsert_bot(&bot("bot_1", "Code Steward")).unwrap();
        store.create_ticket(&ticket("one")).unwrap();
        store
            .set_ticket_status("NIA-1", TicketStatus::Running, None, "bot")
            .unwrap();
        store
            .record_result(
                "NIA-1",
                &TicketResult {
                    summary: "改好了，PR 已创建".into(),
                    pull_request: Some("https://github.com/blankPen/Nia/pull/1".into()),
                    ..Default::default()
                },
                "worker",
            )
            .unwrap();
        let need = crate::state::pr_review_need(Some("https://github.com/blankPen/Nia/pull/1"), false);
        let waiting = store
            .set_ticket_status("NIA-1", TicketStatus::Waiting, Some(need.clone()), "worker")
            .unwrap();
        assert_eq!(waiting.status, TicketStatus::Waiting);
        assert_eq!(waiting.need.as_ref().map(|need| need.kind), Some(NeedKind::Review));
        assert_eq!(store.inbox_items().unwrap().len(), 1);
        // New delivery evidence can refresh the need without moving the ticket.
        let closed_pr = crate::state::review_need("PR 已关闭但未合并");
        let updated = store
            .update_waiting_need("NIA-1", closed_pr.clone(), "delivery")
            .unwrap();
        assert_eq!(updated.status, TicketStatus::Waiting);
        assert_eq!(updated.need, Some(closed_pr));
        // The merge closes the ticket from waiting.
        let done = store
            .complete_ticket(
                "NIA-1",
                &TicketResult {
                    summary: "改好了，PR 已合并".into(),
                    pull_request: Some("https://github.com/blankPen/Nia/pull/1".into()),
                    merged: true,
                    ..Default::default()
                },
                "delivery",
            )
            .unwrap();
        assert_eq!(done.status, TicketStatus::Done);
        assert!(done.need.is_none());
        assert!(store.inbox_items().unwrap().is_empty());
        // A running ticket cannot have its need silently rewritten.
        assert!(store.update_waiting_need("NIA-1", need, "delivery").is_err());
    }

    #[test]
    fn an_approval_wait_cannot_be_resumed_by_automation() {
        let store = store();
        store.upsert_bot(&bot("bot_1", "Code Steward")).unwrap();
        store.create_ticket(&ticket("one")).unwrap();
        store
            .set_ticket_status("NIA-1", TicketStatus::Running, None, "bot")
            .unwrap();
        store
            .set_ticket_status(
                "NIA-1",
                TicketStatus::Waiting,
                Some(Need {
                    kind: NeedKind::Approval,
                    source: NeedSource::Session,
                    note: "请确认发布".into(),
                    question: Some("确认发布吗？".into()),
                    options: vec!["确认".into(), "取消".into()],
                    responsible: "owner".into(),
                    wake_condition: "收到人工决定后恢复".into(),
                    expires_at: None,
                }),
                "worker",
            )
            .unwrap();
        let error = store
            .set_ticket_status("NIA-1", TicketStatus::Running, None, "worker")
            .expect_err("automation must not bypass a human approval");
        assert!(error.to_string().contains("approval"));
        let resumed = store
            .set_ticket_status("NIA-1", TicketStatus::Running, None, "owner")
            .unwrap();
        assert_eq!(resumed.status, TicketStatus::Running);
    }

    #[test]
    fn a_waiting_ticket_requires_a_reason() {
        let store = store();
        store.upsert_bot(&bot("bot_1", "Code Steward")).unwrap();
        store.create_ticket(&ticket("one")).unwrap();
        store
            .set_ticket_status("NIA-1", TicketStatus::Running, None, "bot")
            .unwrap();
        let error = store
            .set_ticket_status(
                "NIA-1",
                TicketStatus::Waiting,
                Some(Need { kind: NeedKind::Input, note: " ".into(), question: None, options: Vec::new(), ..Default::default() }),
                "worker",
            )
            .expect_err("waiting without a reason is not actionable");
        assert!(error.to_string().contains("reason"));
    }

    #[test]
    fn dispatch_is_recorded_on_the_ticket() {
        let store = store();
        store.upsert_bot(&bot("bot_1", "Code Steward")).unwrap();
        store.create_ticket(&ticket("one")).unwrap();
        store
            .set_ticket_status("NIA-1", TicketStatus::Running, None, "bot")
            .unwrap();
        store
            .set_ticket_dispatch(
                "NIA-1",
                "chat_worker",
                Some(&WorktreeRef {
                    path: "/wt/NIA-1".into(),
                    branch: "nia/NIA-1-one".into(),
                }),
                1,
            )
            .unwrap();
        let read = store.ticket("NIA-1").unwrap().unwrap();
        assert_eq!(read.worker_chat_id.as_deref(), Some("chat_worker"));
        assert_eq!(read.worktree.unwrap().branch, "nia/NIA-1-one");
        assert_eq!(read.attempt, 1);
        let by_worker = store.ticket_for_worker_chat("chat_worker").unwrap();
        assert_eq!(by_worker.unwrap().id, "NIA-1");
    }

    #[test]
    fn clearing_the_dispatch_clears_the_worker_chat() {
        let store = store();
        store.upsert_bot(&bot("bot_1", "Code Steward")).unwrap();
        store.create_ticket(&ticket("one")).unwrap();
        store.set_ticket_dispatch("NIA-1", "chat_worker", None, 1).unwrap();
        store.set_ticket_dispatch("NIA-1", "", None, 0).unwrap();
        let read = store.ticket("NIA-1").unwrap().unwrap();
        assert_eq!(read.worker_chat_id, None, "an empty id means no worker chat");
        assert_eq!(store.ticket_summaries(None).unwrap()[0].worker_chat_id, None);
        // A ledger row written before the normalized write still reads empty as none.
        store
            .with(|conn| {
                conn.execute("UPDATE tickets SET worker_chat_id = '' WHERE id = 'NIA-1'", [])?;
                Ok(())
            })
            .unwrap();
        assert_eq!(store.ticket("NIA-1").unwrap().unwrap().worker_chat_id, None);
    }

    #[test]
    fn ticket_summaries_carry_only_real_pull_request_links() {
        let store = store();
        store.upsert_bot(&bot("bot_1", "Code Steward")).unwrap();
        store.create_ticket(&ticket("one")).unwrap();
        store.create_ticket(&ticket("two")).unwrap();
        store.create_ticket(&ticket("three")).unwrap();
        assert_eq!(store.ticket_summaries(None).unwrap()[0].pull_request, None);

        // A placeholder link is dropped together with the merge/CI flags it
        // carried, both in the ledger and in the summarized row.
        let placeholder = store
            .record_result(
                "NIA-1",
                &TicketResult {
                    summary: "opened a PR".into(),
                    pull_request: Some("https://github.com/example/repo/pull/7".into()),
                    merged: true,
                    ci_passed: true,
                    ..Default::default()
                },
                "worker",
            )
            .unwrap();
        let stored = placeholder.result.expect("result");
        assert_eq!(stored.pull_request, None);
        assert!(!stored.merged);
        assert!(!stored.ci_passed);
        store
            .upsert_delivery(&crate::delivery::DeliveryRecord {
                ticket_id: "NIA-2".into(),
                stage: crate::delivery::DeliveryStage::Delivery,
                pull_request: Some("https://github.com/example/repo/pull/8".into()),
                ci_passed: true,
                review_pending: false,
                merged: true,
                updated_at: Utc::now(),
            })
            .unwrap();
        store
            .record_result(
                "NIA-3",
                &TicketResult {
                    summary: "opened a real PR".into(),
                    pull_request: Some("https://github.com/blankPen/Nia/pull/190".into()),
                    ci_passed: true,
                    merged: false,
                    ..Default::default()
                },
                "worker",
            )
            .unwrap();

        // A legacy ledger row written before the validation still reads clean.
        store
            .with(|conn| {
                conn.execute(
                    "UPDATE tickets SET result = ?1 WHERE id = 'NIA-2'",
                    [r#"{"summary":"legacy","pullRequest":"https://github.com/example/repo/pull/7","merged":true,"ciPassed":true}"#],
                )?;
                Ok(())
            })
            .unwrap();

        let rows = store.ticket_summaries(Some("bot_1")).unwrap();
        let by_id: std::collections::HashMap<_, _> =
            rows.into_iter().map(|row| (row.id.clone(), row)).collect();
        assert_eq!(by_id["NIA-1"].pull_request, None);
        assert_eq!(by_id["NIA-2"].pull_request, None);
        assert_eq!(
            by_id["NIA-3"].pull_request.as_deref(),
            Some("https://github.com/blankPen/Nia/pull/190")
        );
        let legacy = store.ticket("NIA-2").unwrap().unwrap().result.expect("legacy result");
        assert_eq!(legacy.pull_request, None);
        assert!(!legacy.merged);
        assert!(!legacy.ci_passed);
    }

    #[test]
    fn the_queue_and_the_counts_agree() {
        let store = store();
        store.upsert_bot(&bot("bot_1", "Code Steward")).unwrap();
        store.create_ticket(&ticket("one")).unwrap();
        store.create_ticket(&ticket("two")).unwrap();
        let next = store.next_todo("bot_1").unwrap().unwrap();
        assert_eq!(next.id, "NIA-1");
        store
            .set_ticket_status("NIA-1", TicketStatus::Running, None, "bot")
            .unwrap();
        let (running, todo) = store.ticket_counts("bot_1").unwrap();
        assert_eq!((running, todo), (1, 1));
        assert_eq!(store.running_count("bot_1").unwrap(), 1);
        assert_eq!(store.next_todo("bot_1").unwrap().unwrap().id, "NIA-2");
    }

    #[test]
    fn deleting_a_bot_keeps_its_tickets() {
        let store = store();
        store.upsert_bot(&bot("bot_1", "Code Steward")).unwrap();
        store.create_ticket(&ticket("one")).unwrap();
        assert!(store.delete_bot("bot_1").unwrap());
        assert!(store.bot("bot_1").unwrap().is_none());
        assert_eq!(store.all_tickets().unwrap().len(), 1);
    }

    #[test]
    fn inbox_items_carry_the_bot_name() {
        let store = store();
        store.upsert_bot(&bot("bot_1", "Code Steward")).unwrap();
        store.create_ticket(&ticket("one")).unwrap();
        store
            .set_ticket_status("NIA-1", TicketStatus::Running, None, "bot")
            .unwrap();
        store
            .set_ticket_status(
                "NIA-1",
                TicketStatus::Waiting,
                Some(Need {
                    kind: NeedKind::Approval,
                    source: NeedSource::Session,
                    note: "approve".into(),
                    question: None,
                    options: Vec::new(),
                    responsible: "owner".into(),
                    wake_condition: "人工决定后恢复".into(),
                    expires_at: None,
                }),
                "worker",
            )
            .unwrap();
        let items = store.inbox_items().unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].bot_name, "Code Steward");
        assert_eq!(items[0].need.kind, NeedKind::Approval);
    }

    // ---- dispatch leases ---------------------------------------------------

    fn leased_ticket(store: &BotStore) -> String {
        store.upsert_bot(&bot("bot_1", "Code Steward")).unwrap();
        store.create_ticket(&ticket("修登录超时")).unwrap().id
    }

    #[test]
    fn concurrent_schedulers_share_the_bot_capacity() {
        let scratch = tempfile::tempdir().unwrap();
        let path = scratch.path().join("bots.sqlite3");
        let store = BotStore::open(&path).unwrap();
        let other_engine = BotStore::open(&path).unwrap();
        let mut owner = bot("bot_1", "Desk");
        owner.policy.max_concurrent_tickets = 1;
        store.upsert_bot(&owner).unwrap();
        let first = store.create_ticket(&ticket("first")).unwrap();
        let second = store.create_ticket(&ticket("second")).unwrap();
        let barrier = std::sync::Barrier::new(2);
        let duration = std::time::Duration::from_secs(90);
        let results = std::thread::scope(|threads| {
            let left = threads.spawn(|| {
                barrier.wait();
                store.claim_ticket(&first.id, "first", "engine_a", duration)
            });
            let right = threads.spawn(|| {
                barrier.wait();
                other_engine.claim_ticket(&second.id, "second", "engine_b", duration)
            });
            [left.join().unwrap(), right.join().unwrap()]
        });
        let mut active = None;
        let mut deferred = 0;
        for result in results {
            match result {
                Ok(Some(lease)) => assert!(active.replace(lease).is_none()),
                Err(StoreError::DispatchAtCapacity) => deferred += 1,
                other => panic!("unexpected claim result: {other:?}"),
            }
        }
        assert_eq!(deferred, 1);
        let queued = store.queued_tickets().unwrap();
        assert_eq!(queued.len(), 1);
        assert_eq!(queued[0].attempt, 0);
        assert_eq!(store.dispatch_count(&queued[0].id).unwrap(), 0);
        store.end_dispatch(&active.unwrap().attempt_key, DISPATCH_FINISHED).unwrap();
        assert!(store.claim_ticket(&queued[0].id, "retry", "engine_b", duration)
            .unwrap().is_some());
    }

    #[test]
    fn shared_checkout_is_serialized_across_bots_without_blocking_another_space() {
        let store = store();
        store.upsert_bot(&bot("bot_1", "Desk")).unwrap();
        store.upsert_bot(&bot("bot_2", "Other Desk")).unwrap();
        let mut shared = ticket("shared");
        shared.project.checkout = CheckoutMode::Shared;
        let first = store.create_ticket(&shared).unwrap();
        shared.bot_id = "bot_2".into();
        let second = store.create_ticket(&shared).unwrap();
        shared.project.space_id = "space_other".into();
        let independent = store.create_ticket(&shared).unwrap();
        let duration = std::time::Duration::from_secs(90);
        assert!(store.claim_ticket(&first.id, "event", "engine", duration).unwrap().is_some());
        assert!(matches!(
            store.claim_ticket(&second.id, "event", "engine", duration),
            Err(StoreError::DispatchAtCapacity),
        ));
        assert!(store.claim_ticket(&independent.id, "event", "engine", duration)
            .unwrap().is_some());
    }

    #[test]
    fn automatic_repair_waits_for_capacity_without_spending_its_budget() {
        let store = store();
        let candidate = verified_ticket(&store);
        let mut owner = store.bot(&candidate.bot_id).unwrap().unwrap();
        owner.policy.max_concurrent_tickets = 1;
        store.upsert_bot(&owner).unwrap();
        let queued = store.create_ticket(&ticket("queued")).unwrap();
        let duration = std::time::Duration::from_secs(90);
        let active = store.claim_ticket(&queued.id, "event", "engine", duration)
            .unwrap().unwrap();
        let (head, base) = ("a".repeat(40), "b".repeat(40));
        assert!(matches!(
            store.claim_delivery_continuation(&candidate, &head, &base, "engine", duration),
            Err(StoreError::DispatchAtCapacity),
        ));
        assert_eq!(store.outcome_attempt_count(&candidate.id, candidate.goal_revision).unwrap(), 0);
        store.end_dispatch(&active.attempt_key, DISPATCH_FINISHED).unwrap();
        assert!(store.claim_delivery_continuation(&candidate, &head, &base, "engine", duration)
            .unwrap().is_some());
    }

    #[test]
    fn interrupted_triage_is_not_retried_and_a_cancel_fences_its_result() {
        let scratch = tempfile::tempdir().unwrap();
        let path = scratch.path().join("bots.sqlite3");
        let store = BotStore::open(&path).unwrap();
        let ticket = verified_ticket(&store);
        let (head, base) = ("a".repeat(40), "b".repeat(40));
        let TriageClaim::Started(claim) =
            store.claim_delivery_triage(&ticket, &head, &base, "model").unwrap()
        else { panic!("expected one triage claim"); };
        drop(store);
        let store = BotStore::open(&path).unwrap();
        assert_eq!(store.claim_delivery_triage(&ticket, &head, &base, "model").unwrap(),
            TriageClaim::Existing(None));
        store.control_outcome(&ticket.id, ticket.goal_revision, ticket.control_revision,
            nia_proto::bot::OutcomeControl::Cancel).unwrap();
        assert!(!store.finish_delivery_triage(&ticket, claim, Some("late recommendation")).unwrap());
        assert_eq!(store.claim_delivery_triage(&ticket, &head, &base, "model").unwrap(),
            TriageClaim::Stale);
    }

    #[test]
    fn pending_decisions_do_not_block_new_workers() {
        let store = store();
        store.upsert_bot(&bot("bot_1", "Desk")).unwrap();
        let duration = std::time::Duration::from_secs(90);
        for number in 0..4 {
            let created = store.create_ticket(&ticket(&format!("needs review {number}"))).unwrap();
            store.set_ticket_status(&created.id, TicketStatus::Running, None, "bot").unwrap();
            store.set_ticket_status(
                &created.id, TicketStatus::Waiting,
                Some(Need {
                    kind: NeedKind::Approval, source: NeedSource::Session,
                    note: "approve".into(), question: None, options: Vec::new(),
                    responsible: "owner".into(), wake_condition: "owner decision".into(),
                    expires_at: None,
                }),
                "worker",
            ).unwrap();
        }
        let next = store.create_ticket(&ticket("next")).unwrap();
        assert!(store.claim_ticket(&next.id, "event", "engine", duration)
            .unwrap().is_some());
    }

    #[test]
    fn skill_candidate_needs_evidence_and_only_owner_acceptance_publishes_a_revision() {
        let store = store();
        store.upsert_bot(&bot("bot_1", "Desk")).unwrap();
        let candidate = crate::skill::SkillCandidate {
            id: "skill_1".into(), bot_id: "bot_1".into(), name: "fix-flaky-ci".into(),
            text: "先看失败用例的第一次失败日志，再复跑；不要直接放宽断言。".into(),
            evidence: vec!["ticket:NIA-1".into()], source_ticket: Some("NIA-1".into()),
            review: crate::skill::SkillReview::Pending, created_at: Utc::now(),
        };
        assert!(store.add_skill_candidate(&candidate).unwrap());
        assert!(!store.add_skill_candidate(&candidate).unwrap());
        assert!(store.active_skill_revisions("bot_1").unwrap().is_empty());
        let revision = store.accept_skill_candidate("skill_1").unwrap().unwrap();
        assert_eq!(revision.revision, 1);
        assert_eq!(store.skill_candidate("skill_1").unwrap().unwrap().review,
            crate::skill::SkillReview::Accepted);
        assert_eq!(store.active_skill_revisions("bot_1").unwrap()[0].text, candidate.text);
        assert!(store.accept_skill_candidate("skill_1").unwrap().is_none());
        let mut second = candidate.clone();
        second.id = "skill_2".into();
        second.text = "先看失败用例第一次失败日志，再复跑；不要放宽断言。".into();
        assert!(store.add_skill_candidate(&second).unwrap());
        assert_eq!(store.accept_skill_candidate("skill_2").unwrap().unwrap().revision, 2);
        assert_eq!(store.active_skill_revisions("bot_1").unwrap().len(), 1);
        assert!(store.reject_skill_candidate("skill_1").unwrap() == false);
        let mut empty = candidate;
        empty.id = "skill_3".into();
        empty.evidence.clear();
        assert!(store.add_skill_candidate(&empty).is_err());
    }

    #[test]
    fn a_skill_can_be_retired_or_rolled_back_without_erasing_its_history() {
        let store = store();
        store.upsert_bot(&bot("bot_1", "Desk")).unwrap();
        let first = crate::skill::SkillCandidate {
            id: "skill_1".into(), bot_id: "bot_1".into(), name: "fix-flaky-ci".into(),
            text: "先看失败用例的第一次失败日志，再复跑；不要直接放宽断言。".into(),
            evidence: vec!["ticket:NIA-1".into()], source_ticket: Some("NIA-1".into()),
            review: crate::skill::SkillReview::Pending, created_at: Utc::now(),
        };
        assert!(store.add_skill_candidate(&first).unwrap());
        assert_eq!(store.accept_skill_candidate("skill_1").unwrap().unwrap().revision, 1);
        let second = crate::skill::SkillCandidate {
            id: "skill_2".into(), bot_id: "bot_1".into(), name: "fix-flaky-ci".into(),
            text: "先找失败测试对应的首次失败日志，再复跑确认；不要放宽或删除断言。".into(),
            ..first.clone()
        };
        assert!(store.add_skill_candidate(&second).unwrap());
        assert_eq!(store.accept_skill_candidate("skill_2").unwrap().unwrap().revision, 2);
        assert_eq!(store.active_skill_revisions("bot_1").unwrap()[0].revision, 2);

        let rolled = store.rollback_skill_revision("bot_1", "fix-flaky-ci", 1).unwrap().unwrap();
        assert_eq!(rolled.revision, 3);
        assert_eq!(rolled.text, first.text);
        assert_eq!(store.active_skill_revisions("bot_1").unwrap()[0].revision, 3);
        assert!(store.rollback_skill_revision("bot_1", "fix-flaky-ci", 99).unwrap().is_none());

        assert!(store.set_skill_retired("bot_1", "fix-flaky-ci", true).unwrap());
        assert!(store.active_skill_revisions("bot_1").unwrap().is_empty());
        assert!(!store.set_skill_retired("bot_1", "fix-flaky-ci", true).unwrap());
        assert!(store.set_skill_retired("bot_1", "fix-flaky-ci", false).unwrap());
        assert_eq!(store.active_skill_revisions("bot_1").unwrap()[0].revision, 3);
    }

    #[test]
    fn the_same_trigger_opens_one_ticket() {
        let store = store();
        store.upsert_bot(&bot("bot_1", "Code Steward")).unwrap();
        let new = ticket("修登录超时");
        let first = store.create_ticket_with_trigger("evt-42", &new).unwrap();
        let second = store.create_ticket_with_trigger("evt-42", &new).unwrap();
        assert_eq!(first.id, second.id, "the same trigger opens one ticket");
        assert_eq!(store.all_tickets().unwrap().len(), 1);
        assert_eq!(
            store
                .ticket_for_trigger("bot_1", "evt-42")
                .unwrap()
                .expect("the trigger is remembered")
                .id,
            first.id
        );
        // A different trigger opens its own ticket.
        let other = store.create_ticket_with_trigger("evt-43", &new).unwrap();
        assert_ne!(other.id, first.id);
        assert_eq!(store.all_tickets().unwrap().len(), 2);
    }

    #[test]
    fn a_new_ticket_with_capacity_is_born_running_without_a_status_event() {
        let store = store();
        store.upsert_bot(&bot("bot_1", "Code Steward")).unwrap();
        let lease = std::time::Duration::from_secs(90);
        let receipt = store
            .create_ticket_and_claim(&ticket("直接起跑"), "engine_1", lease)
            .unwrap();
        assert!(!receipt.reused);
        assert_eq!(receipt.ticket.status, TicketStatus::Running);
        assert_eq!(receipt.ticket.control_stage, ControlStage::Open);
        let claimed = receipt.lease.expect("the new ticket owns its dispatch");
        assert_eq!(claimed.event_id, format!("create:{}", receipt.ticket.id));
        assert_eq!(store.dispatch_count(&receipt.ticket.id).unwrap(), 1);
        // The ticket was created running: only the `created` event is there,
        // no todo -> running status event.
        let events = store.events(&receipt.ticket.id).unwrap();
        assert_eq!(events.len(), 1, "{events:?}");
        assert_eq!(events[0].kind, "created");
        // Reading it back from the ledger keeps the same state.
        let read = store.ticket(&receipt.ticket.id).unwrap().unwrap();
        assert_eq!(read.status, TicketStatus::Running);
        assert_eq!(read.control_stage, ControlStage::Open);
    }

    #[test]
    fn a_full_bot_queues_new_tickets_until_a_slot_frees() {
        let store = store();
        let mut owner = bot("bot_1", "Code Steward");
        owner.policy.max_concurrent_tickets = 1;
        store.upsert_bot(&owner).unwrap();
        let lease = std::time::Duration::from_secs(90);
        let first = store
            .create_ticket_and_claim(&ticket("第一张"), "engine_1", lease)
            .unwrap();
        assert_eq!(first.ticket.status, TicketStatus::Running);
        let claimed = first.lease.expect("the free slot goes to the first ticket");

        let second = store
            .create_ticket_and_claim(&ticket("第二张"), "engine_2", lease)
            .unwrap();
        assert_eq!(second.ticket.status, TicketStatus::Todo);
        assert_eq!(second.ticket.control_stage, ControlStage::Queued);
        assert!(second.lease.is_none(), "no capacity: the ticket queues");
        assert_eq!(store.dispatch_count(&second.ticket.id).unwrap(), 0);
        // Even a later claim cannot squeeze past the running ticket.
        assert!(store
            .claim_ticket(&second.ticket.id, "retry", "engine_2", lease)
            .unwrap()
            .is_none());

        // The running ticket finishes: the queued one is claimable now.
        store.end_dispatch(&claimed.attempt_key, DISPATCH_FINISHED).unwrap();
        store
            .set_ticket_status(&first.ticket.id, TicketStatus::Cancelled, None, "owner")
            .unwrap();
        let started = store
            .claim_ticket(&second.ticket.id, "retry", "engine_2", lease)
            .unwrap()
            .expect("the queued ticket starts once the slot is free");
        assert_eq!(started.event_id, "retry");
        let read = store.ticket(&second.ticket.id).unwrap().unwrap();
        assert_eq!(read.status, TicketStatus::Running);
        assert_eq!(read.control_stage, ControlStage::Open);
    }

    #[test]
    fn concurrent_new_tickets_never_exceed_the_bot_capacity() {
        let store = std::sync::Arc::new(store());
        let mut owner = bot("bot_1", "Code Steward");
        owner.policy.max_concurrent_tickets = 1;
        store.upsert_bot(&owner).unwrap();
        let start = std::sync::Arc::new(std::sync::Barrier::new(6));
        let mut handles = Vec::new();
        for index in 0..6 {
            let store = store.clone();
            let start = start.clone();
            handles.push(std::thread::spawn(move || {
                start.wait();
                store
                    .create_ticket_and_claim(
                        &ticket(&format!("并发 {index}")),
                        "engine",
                        std::time::Duration::from_secs(90),
                    )
                    .unwrap()
            }));
        }
        let receipts: Vec<TicketReceipt> =
            handles.into_iter().map(|handle| handle.join().unwrap()).collect();
        let running = receipts
            .iter()
            .filter(|receipt| receipt.ticket.status == TicketStatus::Running)
            .count();
        let claimed = receipts.iter().filter(|receipt| receipt.lease.is_some()).count();
        assert_eq!(running, 1, "only one ticket may take the single slot");
        assert_eq!(claimed, 1);
        assert_eq!(store.running_count("bot_1").unwrap(), 1);
        assert_eq!(
            store.tickets("bot_1", Some(TicketStatus::Todo)).unwrap().len(),
            5
        );
    }

    #[test]
    fn a_shared_project_queues_a_second_ticket_until_the_first_ends() {
        let store = store();
        store.upsert_bot(&bot("bot_1", "Code Steward")).unwrap();
        let lease = std::time::Duration::from_secs(90);
        let mut shared = ticket("共享一");
        shared.project.checkout = CheckoutMode::Shared;
        let mut shared_again = ticket("共享二");
        shared_again.project.checkout = CheckoutMode::Shared;

        let first = store
            .create_ticket_and_claim(&shared, "engine_1", lease)
            .unwrap();
        assert_eq!(first.ticket.status, TicketStatus::Running);
        let second = store
            .create_ticket_and_claim(&shared_again, "engine_2", lease)
            .unwrap();
        assert_eq!(second.ticket.status, TicketStatus::Todo);
        assert!(second.lease.is_none());
        assert!(
            store
                .claim_ticket(&second.ticket.id, "retry", "engine_2", lease)
                .unwrap()
                .is_none(),
            "a shared project runs one ticket at a time"
        );

        store
            .set_ticket_status(&first.ticket.id, TicketStatus::Cancelled, None, "owner")
            .unwrap();
        let started = store
            .claim_ticket(&second.ticket.id, "retry", "engine_2", lease)
            .unwrap();
        assert!(started.is_some(), "the shared project is free again");
    }

    #[test]
    fn a_paused_bot_queues_new_tickets_instead_of_running_them() {
        let store = store();
        let mut owner = bot("bot_1", "Code Steward");
        owner.paused = true;
        store.upsert_bot(&owner).unwrap();
        let lease = std::time::Duration::from_secs(90);
        let receipt = store
            .create_ticket_and_claim(&ticket("暂停中"), "engine_1", lease)
            .unwrap();
        assert_eq!(receipt.ticket.status, TicketStatus::Todo);
        assert!(receipt.lease.is_none());
        assert!(store
            .claim_ticket(&receipt.ticket.id, "retry", "engine_1", lease)
            .unwrap()
            .is_none());

        owner.paused = false;
        store.upsert_bot(&owner).unwrap();
        assert!(store
            .claim_ticket(&receipt.ticket.id, "retry", "engine_1", lease)
            .unwrap()
            .is_some(), "resuming the Bot makes the queued ticket claimable");
    }

    #[test]
    fn a_replayed_trigger_returns_the_running_ticket_without_a_second_claim() {
        let store = store();
        store.upsert_bot(&bot("bot_1", "Code Steward")).unwrap();
        let lease = std::time::Duration::from_secs(90);
        let new = ticket("事件派单");
        let first = store
            .create_ticket_with_trigger_and_claim("evt-1", &new, "engine_1", lease)
            .unwrap();
        assert_eq!(first.ticket.status, TicketStatus::Running);
        assert!(first.lease.is_some());
        let again = store
            .create_ticket_with_trigger_and_claim("evt-1", &new, "engine_1", lease)
            .unwrap();
        assert!(again.reused);
        assert_eq!(again.ticket.id, first.ticket.id);
        assert_eq!(again.ticket.status, TicketStatus::Running);
        assert!(again.lease.is_none(), "a replay never takes a second lease");
        assert_eq!(store.dispatch_count(&first.ticket.id).unwrap(), 1);
        assert_eq!(store.all_tickets().unwrap().len(), 1);
    }

    #[test]
    fn a_new_ledger_defaults_to_ten_and_an_old_five_is_raised_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ledger.sqlite");
        let mut old = bot("bot_1", "Code Steward");
        old.policy.max_concurrent_tickets = 5;
        {
            let store = BotStore::open(&path).unwrap();
            store.upsert_bot(&old).unwrap();
            // Simulate a ledger written before the default moved to 10: no
            // migration marker, a Bot still carrying the old default.
            store
                .with(|conn| {
                    conn.execute("DELETE FROM bot_migrations", [])?;
                    conn.execute("UPDATE bots SET max_concurrent_tickets = 5", [])?;
                    Ok(())
                })
                .unwrap();
        }
        {
            let store = BotStore::open(&path).unwrap();
            let migrated = store.bot("bot_1").unwrap().unwrap();
            assert_eq!(migrated.policy.max_concurrent_tickets, 10);
            // A deliberate 5 set after the migration stays 5.
            let mut chosen = migrated;
            chosen.policy.max_concurrent_tickets = 5;
            store.upsert_bot(&chosen).unwrap();
        }
        let reopened = BotStore::open(&path).unwrap();
        assert_eq!(
            reopened.bot("bot_1").unwrap().unwrap().policy.max_concurrent_tickets,
            5,
            "the one-time migration must not overwrite an explicit later choice"
        );
    }

    #[test]
    fn only_one_scheduler_can_claim_a_ticket() {
        let store = store();
        let ticket_id = leased_ticket(&store);
        let first = store
            .claim_ticket(&ticket_id, "event_a", "engine_1", std::time::Duration::from_secs(90))
            .unwrap();
        assert!(first.is_some(), "the first scheduler takes the ticket");
        // The second scheduler reads the same queue and reaches for the same
        // ticket: by then it is running, and nobody may take it again.
        let second = store
            .claim_ticket(&ticket_id, "event_b", "engine_2", std::time::Duration::from_secs(90))
            .unwrap();
        assert!(second.is_none(), "the ticket is already running");
        let read = store.ticket(&ticket_id).unwrap().unwrap();
        assert_eq!(read.status, TicketStatus::Running);
        assert_eq!(store.dispatch_count(&ticket_id).unwrap(), 1);
    }

    #[test]
    fn the_same_trigger_claims_a_ticket_once() {
        let store = store();
        let ticket_id = leased_ticket(&store);
        let first = store
            .claim_ticket(&ticket_id, "same_event", "engine_1", std::time::Duration::from_secs(90))
            .unwrap();
        assert!(first.is_some());
        // The same trigger, delivered twice, is the same dispatch.
        let again = store
            .claim_ticket(&ticket_id, "same_event", "engine_1", std::time::Duration::from_secs(90))
            .unwrap();
        assert!(again.is_none(), "a repeated trigger makes no second worker");
        assert_eq!(store.dispatch_count(&ticket_id).unwrap(), 1);
        // Even if the ticket is queued again, the trigger's own attempt is
        // still alive: the same trigger may not start a second one.
        store
            .set_ticket_status(&ticket_id, TicketStatus::Todo, None, "test")
            .unwrap();
        let third = store
            .claim_ticket(&ticket_id, "same_event", "engine_1", std::time::Duration::from_secs(90))
            .unwrap();
        assert!(third.is_none(), "the same trigger claimed it twice");
        assert_eq!(store.dispatch_count(&ticket_id).unwrap(), 1);
    }

    #[test]
    fn a_live_lease_keeps_a_ticket_from_being_claimed_again() {
        let store = store();
        let ticket_id = leased_ticket(&store);
        let lease = store
            .claim_ticket(&ticket_id, "event_a", "engine_1", std::time::Duration::from_secs(90))
            .unwrap()
            .unwrap();
        store
            .attach_worker(&lease.attempt_key, "chat_a", std::time::Duration::from_secs(90))
            .unwrap();
        // The worker's turn was interrupted (a progress nudge does that): the
        // ticket is back in todo, the worker is still there, its lease alive.
        store
            .set_ticket_status(&ticket_id, TicketStatus::Todo, None, "worker")
            .unwrap();
        let again = store
            .claim_ticket(&ticket_id, "event_b", "engine_1", std::time::Duration::from_secs(90))
            .unwrap();
        assert!(again.is_none(), "a ticket with a live lease is not claimable");
        assert_eq!(store.dispatch_count(&ticket_id).unwrap(), 1);
        // Once the lease is gone (the dispatch ended, or the lease ran out)
        // the ticket can be taken again.
        store.end_dispatch(&lease.attempt_key, DISPATCH_RELEASED).unwrap();
        let taken = store
            .claim_ticket(&ticket_id, "event_c", "engine_1", std::time::Duration::from_secs(90))
            .unwrap();
        assert!(taken.is_some(), "a released lease no longer blocks the ticket");
        // A lease that ran out does not block it either.
        store
            .end_dispatch(&taken.unwrap().attempt_key, DISPATCH_RELEASED)
            .unwrap();
        store
            .set_ticket_status(&ticket_id, TicketStatus::Todo, None, "worker")
            .unwrap();
        let expired = store
            .claim_ticket(
                &ticket_id,
                "event_d",
                "engine_1",
                std::time::Duration::from_secs(0),
            )
            .unwrap();
        assert!(expired.is_some(), "the released ticket is claimable");
        store
            .set_ticket_status(&ticket_id, TicketStatus::Todo, None, "worker")
            .unwrap();
        let after_expiry = store
            .claim_ticket(
                &ticket_id,
                "event_e",
                "engine_1",
                std::time::Duration::from_secs(90),
            )
            .unwrap();
        assert!(after_expiry.is_some(), "an expired lease does not block the ticket");
    }

    #[test]
    fn a_heartbeat_keeps_the_lease_alive() {
        let store = store();
        let ticket_id = leased_ticket(&store);
        let lease = store
            .claim_ticket(&ticket_id, "event_a", "engine_1", std::time::Duration::from_secs(90))
            .unwrap()
            .unwrap();
        assert!(!lease.is_expired(Utc::now()));
        store
            .attach_worker(&lease.attempt_key, "chat_1", std::time::Duration::from_secs(90))
            .unwrap();
        assert!(store.heartbeat(&lease.attempt_key, std::time::Duration::from_secs(90)).unwrap());
        let live = store.live_dispatch(&ticket_id).unwrap().unwrap();
        assert_eq!(live.worker_chat_id.as_deref(), Some("chat_1"));
        assert_eq!(live.state, DISPATCH_DISPATCHED);
        // A lease nobody renews runs out.
        assert!(store
            .expired_leases(Utc::now() + chrono::Duration::minutes(5))
            .unwrap()
            .iter()
            .any(|stale| stale.attempt_key == lease.attempt_key));
    }

    #[test]
    fn a_lease_that_is_not_ours_any_more_stops_answering() {
        let store = store();
        let ticket_id = leased_ticket(&store);
        let lease = store
            .claim_ticket(&ticket_id, "event_a", "engine_1", std::time::Duration::from_secs(90))
            .unwrap()
            .unwrap();
        store.end_dispatch(&lease.attempt_key, DISPATCH_FINISHED).unwrap();
        assert!(!store.heartbeat(&lease.attempt_key, std::time::Duration::from_secs(90)).unwrap());
    }

    #[test]
    fn recovery_requeues_a_dispatch_that_never_made_a_worker() {
        let store = store();
        let ticket_id = leased_ticket(&store);
        let lease = store
            .claim_ticket(&ticket_id, "event_a", "engine_1", std::time::Duration::from_secs(90))
            .unwrap()
            .unwrap();
        let recovered = store.recover_leases(&[lease]).unwrap();
        assert_eq!(
            recovered,
            vec![Recovery::Requeued {
                ticket_id: ticket_id.clone(),
                attempt: 1,
            }]
        );
        let read = store.ticket(&ticket_id).unwrap().unwrap();
        assert_eq!(read.status, TicketStatus::Todo);
        assert_eq!(read.attempt, 1);
        // The attempt is over: the same trigger may start a new one.
        assert!(store
            .claim_ticket(&ticket_id, "event_a", "engine_1", std::time::Duration::from_secs(90))
            .unwrap()
            .is_some());
    }

    #[test]
    fn recovery_waits_when_a_worker_may_still_be_running() {
        let store = store();
        let ticket_id = leased_ticket(&store);
        let lease = store
            .claim_ticket(&ticket_id, "event_a", "engine_1", std::time::Duration::from_secs(90))
            .unwrap()
            .unwrap();
        store
            .attach_worker(&lease.attempt_key, "chat_7", std::time::Duration::from_secs(90))
            .unwrap();
        let recovered = store.recover_leases(&[lease]).unwrap();
        assert_eq!(
            recovered,
            vec![Recovery::Waiting {
                ticket_id: ticket_id.clone(),
                attempt: 1,
                chat_id: Some("chat_7".into()),
            }]
        );
        let read = store.ticket(&ticket_id).unwrap().unwrap();
        assert_eq!(read.status, TicketStatus::Waiting);
        let need = read.need.expect("the ticket says what it is waiting for");
        assert_eq!(need.kind, NeedKind::Unblock);
        assert!(need.note.contains("chat_7"), "the note names the chat: {}", need.note);
    }

    #[test]
    fn a_ticket_that_moved_on_only_releases_its_lease() {
        let store = store();
        let ticket_id = leased_ticket(&store);
        let lease = store
            .claim_ticket(&ticket_id, "event_a", "engine_1", std::time::Duration::from_secs(90))
            .unwrap()
            .unwrap();
        store
            .set_ticket_status(&ticket_id, TicketStatus::Cancelled, None, "person")
            .unwrap();
        let recovered = store.recover_leases(&[lease]).unwrap();
        assert!(recovered.is_empty(), "a closed ticket is not recovered");
        assert_eq!(
            store.ticket(&ticket_id).unwrap().unwrap().status,
            TicketStatus::Cancelled
        );
    }

    // ---- worktrees ---------------------------------------------------------

    #[test]
    fn a_finished_ticket_leaves_its_worktree_orphaned() {
        let store = store();
        let ticket_id = leased_ticket(&store);
        let worktree = WorktreeRef {
            path: "/tmp/wt/NIA-1".into(),
            branch: "nia/NIA-1".into(),
        };
        store
            .record_worktree(&ticket_id, None, "/tmp/repo", &worktree, "main", None)
            .unwrap();
        assert!(store.orphan_worktrees().unwrap().is_empty(), "the ticket still wants it");
        // The ticket ran: a worker was dispatched and then finished it.
        store
            .claim_ticket(
                &ticket_id,
                "event_a",
                "engine_1",
                std::time::Duration::from_secs(90),
            )
            .unwrap()
            .expect("the ticket is claimable");
        store
            .complete_ticket(
                &ticket_id,
                &TicketResult {
                    summary: "finished".into(),
                    ..Default::default()
                },
                "worker",
            )
            .unwrap();
        let orphans = store.orphan_worktrees().unwrap();
        assert_eq!(orphans.len(), 1);
        assert_eq!(orphans[0].path, "/tmp/wt/NIA-1");
        assert_eq!(orphans[0].base_branch, "main");
    }

    #[test]
    fn a_worktree_is_remembered_by_its_path() {
        let store = store();
        let ticket_id = leased_ticket(&store);
        let worktree = WorktreeRef {
            path: "/tmp/wt/NIA-1".into(),
            branch: "nia/NIA-1".into(),
        };
        store
            .record_worktree(&ticket_id, Some("dp_1"), "/tmp/repo", &worktree, "main", None)
            .unwrap();
        store
            .record_worktree(&ticket_id, Some("dp_2"), "/tmp/repo", &worktree, "main", None)
            .unwrap();
        assert_eq!(store.worktrees(None).unwrap().len(), 1);
        store.set_worktree_state("/tmp/wt/NIA-1", WORKTREE_CLEANED).unwrap();
        assert!(store.worktrees(Some(WORKTREE_ACTIVE)).unwrap().is_empty());
        assert_eq!(store.worktrees(Some(WORKTREE_CLEANED)).unwrap().len(), 1);
    }

    fn full_result() -> TicketResult {
        TicketResult {
            summary: "改好了，测试通过".into(),
            changed_files: vec!["crates/bot/src/store.rs".into()],
            worktree: Some("/wt/NIA-1".into()),
            branch: Some("nia/NIA-1-one".into()),
            commands: vec!["cargo test -p nia-bot".into()],
            checks: vec!["scripts/dev.sh affected".into()],
            artifacts: vec!["target/debug".into()],
            commit: Some("abc123def".into()),
            pull_request: Some("https://github.com/blankPen/Nia/pull/1".into()),
            ci_passed: true,
            merged: true,
            ..Default::default()
        }
    }

    #[test]
    fn done_is_refused_without_a_result() {
        let store = store();
        store.upsert_bot(&bot("bot_1", "Code Steward")).unwrap();
        store.create_ticket(&ticket("one")).unwrap();
        store
            .set_ticket_status("NIA-1", TicketStatus::Running, None, "bot")
            .unwrap();
        let error = store
            .set_ticket_status("NIA-1", TicketStatus::Done, None, "bot")
            .unwrap_err();
        assert!(error.to_string().contains("needs a result"), "{error}");
        // Still running — the refusal didn't move it.
        assert_eq!(
            store.ticket("NIA-1").unwrap().unwrap().status,
            TicketStatus::Running
        );
    }

    #[test]
    fn a_recorded_result_round_trips_with_every_field() {
        let store = store();
        store.upsert_bot(&bot("bot_1", "Code Steward")).unwrap();
        store.create_ticket(&ticket("one")).unwrap();
        store
            .set_ticket_status("NIA-1", TicketStatus::Running, None, "bot")
            .unwrap();
        let recorded = store.record_result("NIA-1", &full_result(), "worker").unwrap();
        // Recording does not close the ticket.
        assert_eq!(recorded.status, TicketStatus::Running);
        assert_eq!(recorded.result, Some(full_result()));
        assert_eq!(store.ticket("NIA-1").unwrap().unwrap().result, Some(full_result()));
    }

    #[test]
    fn complete_ticket_writes_result_and_done_atomically() {
        let store = store();
        store.upsert_bot(&bot("bot_1", "Code Steward")).unwrap();
        store.create_ticket(&ticket("one")).unwrap();
        store
            .set_ticket_status("NIA-1", TicketStatus::Running, None, "bot")
            .unwrap();
        // Sabotage the status write so the result write must roll back too.
        store
            .conn
            .lock()
            .unwrap()
            .execute_batch(
                "CREATE TRIGGER fail_done BEFORE UPDATE OF status ON tickets
                 WHEN NEW.status = 'done' BEGIN
                     SELECT RAISE(ABORT, 'injected failure');
                 END;",
            )
            .unwrap();
        let error = store.complete_ticket("NIA-1", &full_result(), "bot").unwrap_err();
        assert!(error.to_string().contains("injected"), "{error}");
        let read = store.ticket("NIA-1").unwrap().unwrap();
        assert_eq!(read.status, TicketStatus::Running);
        assert_eq!(read.result, None);
    }

    #[test]
    fn a_result_survives_a_reopen() {
        let path = std::env::temp_dir().join(format!(
            "nia-bot-result-reopen-{}.sqlite3",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        {
            let store = BotStore::open(&path).unwrap();
            store.upsert_bot(&bot("bot_1", "Code Steward")).unwrap();
            store.create_ticket(&ticket("one")).unwrap();
            store
                .set_ticket_status("NIA-1", TicketStatus::Running, None, "bot")
                .unwrap();
            store.record_result("NIA-1", &full_result(), "worker").unwrap();
        }
        let store = BotStore::open(&path).unwrap();
        let read = store.ticket("NIA-1").unwrap().unwrap();
        assert_eq!(read.result, Some(full_result()));
        assert_eq!(read.completion_policy, TicketCompletionPolicy::WorkerReport);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_pre_result_ledger_opens_and_reads_defaults() {
        let path = std::env::temp_dir().join(format!(
            "nia-bot-old-ledger-{}.sqlite3",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        {
            let conn = rusqlite::Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE tickets (
                    id TEXT PRIMARY KEY,
                    number INTEGER NOT NULL,
                    bot_id TEXT NOT NULL,
                    title TEXT NOT NULL,
                    brief TEXT NOT NULL DEFAULT '',
                    done_means TEXT NOT NULL DEFAULT '',
                    request TEXT NOT NULL DEFAULT '',
                    status TEXT NOT NULL,
                    need_kind TEXT,
                    need_note TEXT,
                    need_question TEXT,
                    need_options TEXT,
                    space_id TEXT NOT NULL,
                    alias TEXT NOT NULL,
                    base_branch TEXT NOT NULL,
                    checkout TEXT NOT NULL DEFAULT 'worktree',
                    instructions TEXT NOT NULL DEFAULT '',
                    worker_chat_id TEXT,
                    worktree_path TEXT,
                    worktree_branch TEXT,
                    attempt INTEGER NOT NULL DEFAULT 0,
                    created_at INTEGER NOT NULL,
                    updated_at INTEGER NOT NULL,
                    closed_at INTEGER,
                    UNIQUE (bot_id, number)
                );",
            )
            .unwrap();
            conn.execute(
                "INSERT INTO tickets (id, number, bot_id, title, status, space_id, alias, base_branch, created_at, updated_at)
                 VALUES ('NIA-1', 1, 'bot_1', 'old', 'running', 'space_1', 'nia', 'main', 0, 0)",
                [],
            )
            .unwrap();
        }
        let store = BotStore::open(&path).unwrap();
        let read = store.ticket("NIA-1").unwrap().unwrap();
        assert_eq!(read.result, None);
        assert_eq!(read.completion_policy, TicketCompletionPolicy::WorkerReport);
        // An old row without a result still cannot be talked into done.
        assert!(store
            .set_ticket_status("NIA-1", TicketStatus::Done, None, "bot")
            .is_err());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_pre_branch_slug_ledger_opens_with_an_empty_slug() {
        let path = std::env::temp_dir().join(format!(
            "nia-bot-old-branch-slug-ledger-{}.sqlite3",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        {
            let conn = rusqlite::Connection::open(&path).unwrap();
            // The tickets table as it was before `branch_slug` existed.
            conn.execute_batch(
                "CREATE TABLE tickets (
                    id TEXT PRIMARY KEY,
                    number INTEGER NOT NULL,
                    bot_id TEXT NOT NULL,
                    title TEXT NOT NULL,
                    brief TEXT NOT NULL DEFAULT '',
                    done_means TEXT NOT NULL DEFAULT '',
                    request TEXT NOT NULL DEFAULT '',
                    status TEXT NOT NULL,
                    need_kind TEXT,
                    need_note TEXT,
                    need_question TEXT,
                    need_options TEXT,
                    space_id TEXT NOT NULL,
                    alias TEXT NOT NULL,
                    base_branch TEXT NOT NULL,
                    checkout TEXT NOT NULL DEFAULT 'worktree',
                    instructions TEXT NOT NULL DEFAULT '',
                    worker_chat_id TEXT,
                    worktree_path TEXT,
                    worktree_branch TEXT,
                    attempt INTEGER NOT NULL DEFAULT 0,
                    created_at INTEGER NOT NULL,
                    updated_at INTEGER NOT NULL,
                    closed_at INTEGER,
                    result TEXT,
                    completion_policy TEXT NOT NULL DEFAULT 'worker-report',
                    UNIQUE (bot_id, number)
                );",
            )
            .unwrap();
            conn.execute(
                "INSERT INTO tickets (id, number, bot_id, title, status, space_id, alias, base_branch, created_at, updated_at)
                 VALUES ('NIA-1', 1, 'bot_1', 'old', 'running', 'space_1', 'nia', 'main', 0, 0)",
                [],
            )
            .unwrap();
        }
        let store = BotStore::open(&path).unwrap();
        // The column was added on open; the old row reads as empty so its
        // worker branch falls back to the title.
        assert_eq!(store.ticket("NIA-1").unwrap().unwrap().branch_slug, "");
        // New rows write through the patched column.
        store.upsert_bot(&bot("bot_1", "Code Steward")).unwrap();
        let mut new = ticket("next");
        new.branch_slug = "semantic-branch".into();
        let created = store.create_ticket(&new).unwrap();
        assert_eq!(created.branch_slug, "semantic-branch");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_pre_avatar_ledger_opens_with_the_default_avatar() {
        let path = std::env::temp_dir().join(format!(
            "nia-bot-old-avatar-ledger-{}.sqlite3",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        {
            let conn = rusqlite::Connection::open(&path).unwrap();
            // The bots table as it was before `avatar` existed.
            conn.execute_batch(
                "CREATE TABLE bots (
                    id TEXT PRIMARY KEY,
                    name TEXT NOT NULL,
                    folder TEXT NOT NULL UNIQUE,
                    harness TEXT NOT NULL,
                    model TEXT,
                    home_chat_id TEXT,
                    max_concurrent_tickets INTEGER NOT NULL DEFAULT 5,
                    access TEXT NOT NULL DEFAULT 'full-access',
                    sandbox TEXT NOT NULL DEFAULT 'workspace-write',
                    paused INTEGER NOT NULL DEFAULT 0,
                    created_at INTEGER NOT NULL,
                    updated_at INTEGER NOT NULL
                );",
            )
            .unwrap();
            conn.execute(
                "INSERT INTO bots (id, name, folder, harness, created_at, updated_at)
                 VALUES ('bot_1', 'Old timer', 'old-timer', 'claude-code', 0, 0)",
                [],
            )
            .unwrap();
        }
        let store = BotStore::open(&path).unwrap();
        let read = store.bot("bot_1").unwrap().unwrap();
        assert_eq!(read.name, "Old timer");
        assert_eq!(read.avatar, None, "an old Bot has the default avatar");
        // Setting one afterwards sticks through the patched column.
        let mut updated = read;
        updated.avatar = Some("preset:orbit".into());
        store.upsert_bot(&updated).unwrap();
        assert_eq!(
            store.bot("bot_1").unwrap().unwrap().avatar.as_deref(),
            Some("preset:orbit")
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_pre_channel_credentials_ledger_opens_without_migration() {
        let path = std::env::temp_dir().join(format!(
            "nia-bot-old-channel-ledger-{}.sqlite3",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        {
            let conn = rusqlite::Connection::open(&path).unwrap();
            // The channel table before per-binding Feishu credentials existed.
            conn.execute_batch(
                "CREATE TABLE channel_bindings (
                    id TEXT PRIMARY KEY,
                    bot_id TEXT NOT NULL,
                    channel TEXT NOT NULL,
                    tenant_id TEXT NOT NULL,
                    conversation_id TEXT NOT NULL,
                    mode TEXT NOT NULL DEFAULT 'mention',
                    enabled INTEGER NOT NULL DEFAULT 1,
                    allowed_users TEXT NOT NULL DEFAULT '[]',
                    admin_users TEXT NOT NULL DEFAULT '[]',
                    default_project TEXT,
                    default_branch TEXT,
                    notify_progress INTEGER NOT NULL DEFAULT 1,
                    notify_delivery INTEGER NOT NULL DEFAULT 1,
                    created_at INTEGER NOT NULL,
                    updated_at INTEGER NOT NULL,
                    UNIQUE (channel, tenant_id, conversation_id)
                );",
            )
            .unwrap();
            conn.execute(
                "INSERT INTO channel_bindings (id, bot_id, channel, tenant_id, conversation_id, created_at, updated_at)
                 VALUES ('binding', 'bot', 'feishu', 'tenant', 'chat', 0, 0)",
                [],
            )
            .unwrap();
        }
        let store = BotStore::open(&path).unwrap();
        let old = store.channel_binding("binding").unwrap().unwrap();
        assert_eq!(old.app_id, None);
        assert!(!old.credentials_configured);
        let mut updated = old;
        updated.app_id = Some("cli_demo".into());
        updated.app_secret = Some("secret_demo".into());
        updated.credentials_configured = true;
        store.upsert_channel_binding(&updated).unwrap();
        let current = store.channel_binding("binding").unwrap().unwrap();
        assert_eq!(current.app_id.as_deref(), Some("cli_demo"));
        assert_eq!(current.app_secret.as_deref(), Some("secret_demo"));
        assert!(current.credentials_configured);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_command_pass_ticket_wants_a_check_that_ran() {
        let store = store();
        store.upsert_bot(&bot("bot_1", "Code Steward")).unwrap();
        let mut new = ticket("one");
        new.completion_policy = TicketCompletionPolicy::CommandPass;
        let created = store.create_ticket(&new).unwrap();
        assert_eq!(created.completion_policy, TicketCompletionPolicy::CommandPass);
        store
            .set_ticket_status("NIA-1", TicketStatus::Running, None, "bot")
            .unwrap();
        let mut result = full_result();
        result.checks.clear();
        let error = store.complete_ticket("NIA-1", &result, "worker").unwrap_err();
        assert!(error.to_string().contains("passing check"), "{error}");
        assert_eq!(
            store.ticket("NIA-1").unwrap().unwrap().status,
            TicketStatus::Running
        );
        // The worker's evidence is kept even though the ticket stays open.
        let recorded = store.record_result("NIA-1", &result, "worker").unwrap();
        assert_eq!(recorded.status, TicketStatus::Running);
        assert_eq!(recorded.result, Some(result));
        let error = store
            .set_ticket_status("NIA-1", TicketStatus::Done, None, "bot")
            .unwrap_err();
        assert!(error.to_string().contains("passing check"), "{error}");
        // Once a check passed, the ticket may close.
        let closed = store.complete_ticket("NIA-1", &full_result(), "worker").unwrap();
        assert_eq!(closed.status, TicketStatus::Done);
        assert_eq!(closed.result, Some(full_result()));
    }

    #[test]
    fn a_human_review_ticket_wants_a_person() {
        let store = store();
        store.upsert_bot(&bot("bot_1", "Code Steward")).unwrap();
        let mut new = ticket("one");
        new.completion_policy = TicketCompletionPolicy::HumanReview;
        store.create_ticket(&new).unwrap();
        store
            .set_ticket_status("NIA-1", TicketStatus::Running, None, "bot")
            .unwrap();
        let error = store.complete_ticket("NIA-1", &full_result(), "worker").unwrap_err();
        assert!(error.to_string().contains("person"), "{error}");
        assert_eq!(
            store.ticket("NIA-1").unwrap().unwrap().status,
            TicketStatus::Running
        );
        store.record_result("NIA-1", &full_result(), "worker").unwrap();
        let error = store
            .set_ticket_status("NIA-1", TicketStatus::Done, None, "bot")
            .unwrap_err();
        assert!(error.to_string().contains("person"), "{error}");
        // A person may accept the result.
        let closed = store
            .set_ticket_status("NIA-1", TicketStatus::Done, None, "owner")
            .unwrap();
        assert_eq!(closed.status, TicketStatus::Done);
        assert_eq!(closed.result, Some(full_result()));
    }

    #[test]
    fn a_person_moves_a_ticket_by_hand_without_the_worker_state_machine() {
        let store = store();
        store.upsert_bot(&bot("bot_1", "Code Steward")).unwrap();
        let mut new = ticket("one");
        // Even a policy that wants a passing check yields to the person.
        new.completion_policy = TicketCompletionPolicy::CommandPass;
        store.create_ticket(&new).unwrap();
        store
            .set_ticket_status("NIA-1", TicketStatus::Running, None, "bot")
            .unwrap();
        // `running` is a worker's state, never set by hand.
        let refused = store
            .set_ticket_status_by_hand("NIA-1", TicketStatus::Running)
            .unwrap_err();
        assert!(refused.to_string().contains("running"), "{refused}");

        // Waiting -> cancelled by hand: closed, need cleared, audited.
        store
            .set_ticket_status("NIA-1", TicketStatus::Waiting, Some(Need {
                kind: NeedKind::Input,
                note: "which one?".into(),
                ..Default::default()
            }), "worker")
            .unwrap();
        let cancelled = store
            .set_ticket_status_by_hand("NIA-1", TicketStatus::Cancelled)
            .unwrap();
        assert_eq!(cancelled.status, TicketStatus::Cancelled);
        assert!(cancelled.need.is_none(), "{cancelled:?}");
        assert!(cancelled.closed_at.is_some(), "{cancelled:?}");
        let events = store.events("NIA-1").unwrap();
        let last = events.last().expect("an event");
        assert_eq!(last.actor, "owner");
        assert_eq!(last.data["from"], "waiting");
        assert_eq!(last.data["to"], "cancelled");
        assert_eq!(last.data["manual"], true);

        // A closed ticket reopens to todo, clearing closed_at.
        let reopened = store
            .set_ticket_status_by_hand("NIA-1", TicketStatus::Todo)
            .unwrap();
        assert_eq!(reopened.status, TicketStatus::Todo);
        assert!(reopened.closed_at.is_none(), "{reopened:?}");

        // Done by hand without a result writes one so the audit rule holds.
        let done = store
            .set_ticket_status_by_hand("NIA-1", TicketStatus::Done)
            .unwrap();
        assert_eq!(done.status, TicketStatus::Done);
        let result = done.result.as_ref().expect("a result");
        assert!(!result.summary.trim().is_empty(), "{done:?}");
        assert!(done.closed_at.is_some(), "{done:?}");

        // Done -> cancelled still moves; a terminal state is not a wall for
        // a person. Running and waiting stay the worker's to set.
        let cancelled = store
            .set_ticket_status_by_hand("NIA-1", TicketStatus::Cancelled)
            .unwrap();
        assert_eq!(cancelled.status, TicketStatus::Cancelled);
        for worker_state in [TicketStatus::Running, TicketStatus::Waiting] {
            let refused = store
                .set_ticket_status_by_hand("NIA-1", worker_state)
                .unwrap_err();
            assert!(refused.to_string().contains("worker's state"), "{refused}");
        }
        // The same status again is a no-op.
        let before = store
            .set_ticket_status_by_hand("NIA-1", TicketStatus::Todo)
            .unwrap();
        let same = store
            .set_ticket_status_by_hand("NIA-1", TicketStatus::Todo)
            .unwrap();
        assert_eq!(same.updated_at, before.updated_at);
        assert_eq!(same.status, TicketStatus::Todo);
    }

    #[test]
    fn a_waiting_ticket_closes_as_done_with_its_result() {
        let store = store();
        store.upsert_bot(&bot("bot_1", "Code Steward")).unwrap();
        store.create_ticket(&ticket("one")).unwrap();
        store
            .set_ticket_status("NIA-1", TicketStatus::Running, None, "bot")
            .unwrap();
        let need = Need {
            kind: NeedKind::Input,
            source: nia_proto::bot::NeedSource::Session,
            note: "等人确认结果".into(),
            question: None,
            options: Vec::new(),
            responsible: "owner".into(),
            wake_condition: "supervisor patrol".into(),
            expires_at: None,
        };
        let waiting = store
            .set_ticket_status("NIA-1", TicketStatus::Waiting, Some(need), "worker")
            .unwrap();
        assert_eq!(waiting.status, TicketStatus::Waiting);

        // The Bot finishes the waiting ticket with its result evidence.
        let closed = store.complete_ticket("NIA-1", &full_result(), "bot").unwrap();
        assert_eq!(closed.status, TicketStatus::Done);
        assert_eq!(closed.result, Some(full_result()));
        assert!(closed.need.is_none());
        assert!(closed.closed_at.is_some());
        let events = store.events("NIA-1").unwrap();
        let last = events.last().expect("a status event");
        assert_eq!(last.actor, "bot");
        assert_eq!(last.data["from"], "waiting");
        assert_eq!(last.data["to"], "done");
        assert!(last.data["result"]["summary"].is_string());

        // A closed ticket can be reopened to any state, clearing closed_at.
        let reopened = store
            .set_ticket_status("NIA-1", TicketStatus::Running, None, "bot")
            .unwrap();
        assert_eq!(reopened.status, TicketStatus::Running);
        assert!(reopened.closed_at.is_none(), "{reopened:?}");
        store
            .complete_ticket("NIA-1", &full_result(), "bot")
            .unwrap();
        let waiting_again = Need {
            kind: NeedKind::Input,
            source: nia_proto::bot::NeedSource::Session,
            note: "又不确定了".into(),
            question: None,
            options: Vec::new(),
            responsible: "owner".into(),
            wake_condition: "supervisor patrol".into(),
            expires_at: None,
        };
        let waiting = store
            .set_ticket_status("NIA-1", TicketStatus::Waiting, Some(waiting_again), "bot")
            .unwrap();
        assert_eq!(waiting.status, TicketStatus::Waiting);
        assert!(waiting.closed_at.is_none());
        let done_again = store
            .complete_ticket("NIA-1", &full_result(), "bot")
            .unwrap();
        assert_eq!(done_again.status, TicketStatus::Done);
        let cancelled = store
            .set_ticket_status("NIA-1", TicketStatus::Cancelled, None, "bot")
            .unwrap();
        assert_eq!(cancelled.status, TicketStatus::Cancelled);
    }

    #[test]
    fn the_bot_resumes_an_approval_waiting_ticket_but_workers_cannot() {
        let store = store();
        store.upsert_bot(&bot("bot_1", "Code Steward")).unwrap();
        store.create_ticket(&ticket("one")).unwrap();
        store
            .set_ticket_status("NIA-1", TicketStatus::Running, None, "bot")
            .unwrap();
        let need = Need {
            kind: NeedKind::Approval,
            note: "等待批准".into(),
            ..Default::default()
        };
        store
            .set_ticket_status("NIA-1", TicketStatus::Waiting, Some(need.clone()), "worker")
            .unwrap();
        // The worker/auto path still cannot resume an approval wait on its own.
        assert!(store
            .set_ticket_status("NIA-1", TicketStatus::Running, None, "worker")
            .is_err());
        // The Bot, speaking for the person, can.
        let running = store
            .set_ticket_status("NIA-1", TicketStatus::Running, None, "bot")
            .unwrap();
        assert_eq!(running.status, TicketStatus::Running);
        assert!(running.need.is_none());
    }

    #[test]
    fn resuming_a_tickets_existing_worker_takes_a_fresh_lease() {
        let store = store();
        store.upsert_bot(&bot("bot_1", "Code Steward")).unwrap();
        store.create_ticket(&ticket("one")).unwrap();
        store
            .set_ticket_status("NIA-1", TicketStatus::Running, None, "bot")
            .unwrap();
        let need = Need {
            kind: NeedKind::Review,
            note: "等审核".into(),
            ..Default::default()
        };
        store
            .set_ticket_status("NIA-1", TicketStatus::Waiting, Some(need), "worker")
            .unwrap();
        // No worker chat yet: nothing to resume.
        assert!(store
            .resume_dispatch("NIA-1", "resume_a", "engine_1", std::time::Duration::from_secs(90))
            .unwrap()
            .is_none());
        store
            .set_ticket_dispatch("NIA-1", "chat-worker-1", None, 1)
            .unwrap();
        let lease = store
            .resume_dispatch("NIA-1", "resume_b", "engine_1", std::time::Duration::from_secs(90))
            .unwrap()
            .expect("a fresh lease");
        assert_eq!(lease.worker_chat_id.as_deref(), Some("chat-worker-1"));
        let ticket = store.ticket("NIA-1").unwrap().unwrap();
        assert_eq!(ticket.status, TicketStatus::Running);
        assert!(ticket.need.is_none());
        assert!(ticket.closed_at.is_none());
        // Already live: a second resume leaves the watcher alone.
        assert!(store
            .resume_dispatch("NIA-1", "resume_c", "engine_1", std::time::Duration::from_secs(90))
            .unwrap()
            .is_none());
    }

    #[test]
    fn a_human_review_waiting_ticket_still_waits_for_a_person() {
        let store = store();
        store.upsert_bot(&bot("bot_1", "Code Steward")).unwrap();
        let mut new = ticket("one");
        new.completion_policy = TicketCompletionPolicy::HumanReview;
        store.create_ticket(&new).unwrap();
        store
            .set_ticket_status("NIA-1", TicketStatus::Running, None, "bot")
            .unwrap();
        let need = Need {
            kind: NeedKind::Review,
            source: nia_proto::bot::NeedSource::Session,
            note: "等人评审".into(),
            question: None,
            options: Vec::new(),
            responsible: "owner".into(),
            wake_condition: "supervisor patrol".into(),
            expires_at: None,
        };
        store
            .set_ticket_status("NIA-1", TicketStatus::Waiting, Some(need), "worker")
            .unwrap();
        let error = store.complete_ticket("NIA-1", &full_result(), "bot").unwrap_err();
        assert!(error.to_string().contains("person"), "{error}");
        assert_eq!(
            store.ticket("NIA-1").unwrap().unwrap().status,
            TicketStatus::Waiting
        );
        let closed = store.complete_ticket("NIA-1", &full_result(), "owner").unwrap();
        assert_eq!(closed.status, TicketStatus::Done);
    }

    #[test]
    fn channel_binding_and_outbox_are_idempotent() {
        let store = BotStore::open_in_memory().unwrap();
        let now = Utc::now();
        let binding = crate::channel::ChannelBinding {
            id: "binding-1".into(),
            bot_id: "bot-1".into(),
            channel: crate::channel::ChannelKind::Feishu,
            tenant_id: "tenant".into(),
            conversation_id: "chat".into(),
            app_id: None,
            app_secret: None,
            credentials_configured: false,
            mode: crate::channel::ChannelMode::Mention,
            enabled: true,
            allowed_users: vec!["user".into()],
            admin_users: Vec::new(),
            default_project: None,
            default_branch: None,
            notify_progress: true,
            notify_delivery: true,
            created_at: now,
            updated_at: now,
        };
        store.upsert_channel_binding(&binding).unwrap();
        let event = crate::channel::InboundEvent {
            event_id: "event-1".into(),
            binding_id: binding.id.clone(),
            channel: crate::channel::ChannelKind::Feishu,
            tenant_id: Some(binding.tenant_id.clone()),
            sender: crate::channel::ChannelUser {
                id: "user".into(),
                display_name: None,
            },
            reply_target: crate::channel::ReplyTarget {
                conversation_id: "chat".into(),
                message_id: Some("message".into()),
                thread_id: None,
                topic_id: None,
            },
            text: "do it".into(),
            attachments: Vec::new(),
            direct: true,
            mentioned: false,
            received_at: now,
        };
        assert!(store.claim_inbound_event(&event).unwrap());
        assert!(!store.claim_inbound_event(&event).unwrap());
        store.finish_inbound_event(&event.event_id, "processed", None).unwrap();
        assert!(!store.claim_inbound_event(&event).unwrap());
        store.finish_inbound_event(&event.event_id, "failed", Some("temporary")).unwrap();
        assert!(store.claim_inbound_event(&event).unwrap());
        let message = crate::channel::OutboundMessage {
            binding_id: binding.id,
            channel: crate::channel::ChannelKind::Feishu,
            target: crate::channel::ReplyTarget {
                conversation_id: "chat".into(),
                message_id: None,
                thread_id: None,
                topic_id: None,
            },
            text: "hello".into(),
            attachments: Vec::new(),
            content: None,
            kind: "ack".into(),
            idempotency_key: "msg-1".into(),
        };
        assert!(store.enqueue_traced_outbox(&message, Some("channel-trace"), Some("NIA-1")).unwrap());
        assert!(!store.enqueue_outbox(&message).unwrap());
        let due = store.due_outbox(now, 10).unwrap();
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].activity_trace.as_deref(), Some("channel-trace"));
        assert_eq!(due[0].activity_ticket.as_deref(), Some("NIA-1"));
        assert!(store.claim_outbox(due[0].id, "claim-1", now + chrono::Duration::minutes(2)).unwrap());
        assert!(!store.claim_outbox(due[0].id, "claim-2", now + chrono::Duration::minutes(2)).unwrap());
        store.mark_outbox_delivered(due[0].id, now).unwrap();
        assert!(store.due_outbox(now + chrono::Duration::minutes(3), 10).unwrap().is_empty());
        let terminal = crate::channel::OutboundMessage {
            binding_id: "binding-1".into(), channel: crate::channel::ChannelKind::Feishu,
            target: crate::channel::ReplyTarget { conversation_id: "chat".into(), message_id: None, thread_id: None, topic_id: None },
            text: "terminal".into(), attachments: Vec::new(), content: None, kind: "failure".into(), idempotency_key: "msg-terminal".into(),
        };
        store.enqueue_outbox(&terminal).unwrap();
        let terminal_item = store.due_outbox(now, 10).unwrap().into_iter().find(|item| item.message.idempotency_key == "msg-terminal").unwrap();
        store.mark_outbox_failed(terminal_item.id, 5, now, "permanent", true).unwrap();
        assert!(store.due_outbox(now + chrono::Duration::days(1), 10).unwrap().is_empty());
        let delivery = crate::delivery::DeliveryRecord {
            ticket_id: "NIA-1".into(), stage: crate::delivery::DeliveryStage::Before,
            pull_request: None, ci_passed: false, review_pending: false, merged: false, updated_at: now,
        };
        store.upsert_delivery(&delivery).unwrap();
        let candidate = crate::memory::MemoryCandidate {
            id: "memory-1".into(), bot_id: "bot-1".into(), source_ticket: Some("NIA-1".into()),
            kind: crate::memory::MemoryKind::Verification, fact: "run tests".into(),
            evidence: vec!["ticket result".into()], confidence: 0.95, sensitive: false,
            review: crate::memory::MemoryReview::Pending, created_at: now,
        };
        assert!(store.add_memory_candidate(&candidate).unwrap());
        assert!(!store.add_memory_candidate(&candidate).unwrap());
        let snapshot = crate::model::WorkerSnapshot {
            ticket_id: "NIA-1".into(), worker_chat_id: "worker-chat".into(), session_status: "running".into(),
            last_activity_at: Some(now), summary: Some("running".into()), waiting: None,
            changed_files: vec!["src/lib.rs".into()], commands: vec!["cargo test".into()],
            checks: Vec::new(), result: None, pull_request: None,
            worktree: Some("/tmp/worktree".into()), branch: Some("nia/NIA-1".into()),
            review_pending: false,
        };
        store.upsert_worker_snapshot(&snapshot).unwrap();
        assert_eq!(store.worker_snapshot("NIA-1").unwrap(), Some(snapshot));
        let delivery_event = crate::delivery::DeliveryEvent {
            event_id: "delivery-event-1".into(), ticket_id: "NIA-1".into(), kind: "ci_failed".into(),
            summary: "CI failed".into(), pull_request: None, source: Some("test".into()), received_at: now,
        };
        assert!(store.claim_delivery_event(&delivery_event).unwrap());
        assert!(!store.claim_delivery_event(&delivery_event).unwrap());
    }

    fn new_task(title: &str) -> NewBotTask {
        NewBotTask {
            bot_id: "bot_1".into(),
            title: title.into(),
            prompt: "research it".into(),
            request: "please look it up".into(),
            project: Some("nia".into()),
            space_id: Some("space_nia".into()),
            cwd: "/tmp/nia".into(),
            chat_id: format!("chat_{title}"),
        }
    }

    #[test]
    fn background_tasks_number_finish_and_summarise_without_tickets() {
        let store = store();
        let first = store.create_task(&new_task("first")).unwrap();
        let second = store.create_task(&new_task("second")).unwrap();
        assert_eq!(first.id, "bg-1");
        assert_eq!(second.id, "bg-2");
        assert_eq!(first.status, BotTaskStatus::Running);
        assert_eq!(store.tasks(Some("bot_1")).unwrap().len(), 2);
        assert!(store.tasks(Some("other")).unwrap().is_empty());
        assert_eq!(
            store.task_for_chat("chat_first").unwrap().unwrap().id,
            first.id
        );
        // A running task can be finished once, and keeps the result.
        let long = "结论在这里。".repeat(60);
        let done = store
            .finish_task(&first.id, BotTaskStatus::Done, Some(&long), None)
            .unwrap();
        assert_eq!(done.status, BotTaskStatus::Done);
        assert_eq!(done.result.as_deref(), Some(long.as_str()));
        assert!(done.finished_at.is_some());
        let again = store
            .finish_task(&first.id, BotTaskStatus::Failed, None, Some("late error"))
            .unwrap();
        assert_eq!(again.status, BotTaskStatus::Done);
        assert!(again.error.is_none());
        // A cancelled task is not overwritten by a late finish.
        let cancelled = store.cancel_task(&second.id).unwrap();
        assert_eq!(cancelled.status, BotTaskStatus::Cancelled);
        assert_eq!(
            store.cancel_task(&second.id).unwrap().status,
            BotTaskStatus::Cancelled
        );
        let late = store
            .finish_task(&second.id, BotTaskStatus::Done, Some("late"), None)
            .unwrap();
        assert_eq!(late.status, BotTaskStatus::Cancelled);
        assert!(store.cancel_task("bg-404").is_err());
        assert!(store.finish_task("bg-404", BotTaskStatus::Done, None, None).is_err());
        // Invalid transitions and summaries stay bounded.
        assert!(store.finish_task("bg-404", BotTaskStatus::Running, None, None).is_err());
        let summaries = store.task_summaries(Some("bot_1")).unwrap();
        assert_eq!(summaries.len(), 2);
        assert_eq!(summaries[0].id, "bg-2");
        let first_summary = summaries.iter().find(|s| s.id == first.id).unwrap();
        assert!(first_summary.result_summary.ends_with('…'), "{}", first_summary.result_summary);
        assert!(first_summary.result_summary.chars().count() <= 181);
        // No ticket rows were created.
        assert!(store.task_board("bot_1").unwrap().tickets.is_empty());
    }

    #[test]
    fn archiving_preserves_ticket_history_and_ticket_numbers_are_not_reused() {
        let store = store();
        let created = store.create_ticket(&ticket("keep my history")).unwrap();
        store.set_ticket_archived(&created, true).unwrap();
        assert!(store.ticket(&created.id).unwrap().unwrap().archived);
        assert!(store.events(&created.id).unwrap().iter().any(|event| event.kind == "archived"));
        store.with(|conn| {
            conn.execute("DELETE FROM tickets WHERE id = ?1", [&created.id])?;
            Ok(())
        }).unwrap();
        let next = store.create_ticket(&ticket("next")).unwrap();
        assert_eq!(next.number, created.number + 1);
    }

    #[test]
    fn channel_session_is_separate_from_home_but_resolves_the_same_bot() {
        let store = store();
        let mut b = bot("bot_1", "Desk");
        b.home_chat_id = Some("home-chat".into());
        store.upsert_bot(&b).unwrap();
        assert!(store.channel_session_for_bot("bot_1").unwrap().is_none());
        assert_eq!(
            store.bot_for_home_chat("home-chat").unwrap().unwrap().id,
            "bot_1"
        );
        assert!(store.bot_for_chat("home-chat").unwrap().is_some());

        let session = store
            .insert_channel_session("bot_1", crate::channel::ChannelKind::Feishu, "channel-chat")
            .unwrap();
        assert_eq!(session.chat_id, "channel-chat");
        // Idempotent per Bot: a retry with another chat id keeps the first.
        let again = store
            .insert_channel_session("bot_1", crate::channel::ChannelKind::Feishu, "other")
            .unwrap();
        assert_eq!(again.chat_id, "channel-chat");
        assert_eq!(
            store.bot_for_chat("channel-chat").unwrap().unwrap().id,
            "bot_1"
        );
        // home lookup stays strict so auto-rotate only touches the main chat.
        assert!(store.bot_for_home_chat("channel-chat").unwrap().is_none());
        assert_eq!(
            store.channel_session("channel-chat").unwrap().unwrap().bot_id,
            "bot_1"
        );
    }

    #[test]
    fn heartbeat_session_is_separate_from_home_and_channel_but_resolves_the_same_bot() {
        let store = store();
        let mut b = bot("bot_1", "Desk");
        b.home_chat_id = Some("home-chat".into());
        store.upsert_bot(&b).unwrap();
        assert!(store.heartbeat_session_for_bot("bot_1").unwrap().is_none());

        let chat = store.insert_heartbeat_session("bot_1", "heartbeat-chat").unwrap();
        assert_eq!(chat, "heartbeat-chat");
        // Idempotent per Bot: a retry with another chat id keeps the first.
        let again = store.insert_heartbeat_session("bot_1", "other").unwrap();
        assert_eq!(again, "heartbeat-chat");
        assert_eq!(
            store.bot_for_chat("heartbeat-chat").unwrap().unwrap().id,
            "bot_1"
        );
        assert_eq!(
            store.heartbeat_session("heartbeat-chat").unwrap().as_deref(),
            Some("bot_1")
        );
        // Neither the home lookup nor the Channel lookup picks it up.
        assert!(store.bot_for_home_chat("heartbeat-chat").unwrap().is_none());
        assert!(store.channel_session("heartbeat-chat").unwrap().is_none());
        assert!(store.channel_session_for_bot("bot_1").unwrap().is_none());

        // Deleting the Bot drops the session row too.
        store.delete_bot("bot_1").unwrap();
        assert!(store.heartbeat_session("heartbeat-chat").unwrap().is_none());
    }

    #[test]
    fn channel_turn_roundtrips_and_marks_replied_once() {
        let store = store();
        let now = Utc::now();
        let turn = crate::channel::ChannelTurn {
            queued_id: "bot-feishu-abc-10-msg".into(),
            chat_id: "channel-chat".into(),
            bot_id: "bot_1".into(),
            binding_id: "binding".into(),
            conversation_id: "oc_1".into(),
            thread_id: Some("om_root".into()),
            topic_id: Some("omt_1".into()),
            external_message_id: "om_1".into(),
            sender_id: "ou_1".into(),
            created_at: now,
            replied_at: None,
        };
        store.record_channel_turn(&turn).unwrap();
        let read = store.channel_turn(&turn.queued_id).unwrap().unwrap();
        assert_eq!(read.queued_id, turn.queued_id);
        assert_eq!(read.chat_id, turn.chat_id);
        assert_eq!(read.binding_id, turn.binding_id);
        assert_eq!(read.conversation_id, turn.conversation_id);
        assert_eq!(read.thread_id, turn.thread_id);
        assert_eq!(read.topic_id, turn.topic_id);
        assert_eq!(read.external_message_id, turn.external_message_id);
        assert_eq!(read.sender_id, turn.sender_id);
        assert_eq!(read.created_at.timestamp(), turn.created_at.timestamp());
        assert_eq!(
            store
                .last_channel_turn_for_binding("binding")
                .unwrap()
                .unwrap()
                .queued_id,
            turn.queued_id
        );
        store.mark_channel_turn_replied(&turn.queued_id).unwrap();
        let replied = store.channel_turn(&turn.queued_id).unwrap().unwrap();
        assert!(replied.replied_at.is_some());
    }

    #[test]
    fn topic_aliases_resolve_by_priority_and_are_idempotent() {
        let store = store();
        let first = store.create_ticket(&ticket("first")).unwrap();
        let second = store.create_ticket(&ticket("second")).unwrap();
        let bound = store
            .bind_topic(
                "binding",
                "bot_1",
                "oc_1",
                Some("omt_a"),
                Some("om_root_a"),
                "om_msg_a",
                &first.id,
            )
            .unwrap();
        let repeat = store
            .bind_topic(
                "binding",
                "bot_1",
                "oc_1",
                Some("omt_a"),
                Some("om_root_a"),
                "om_msg_a",
                &first.id,
            )
            .unwrap();
        assert_eq!(repeat.id, bound.id);
        store
            .bind_topic(
                "binding",
                "bot_1",
                "oc_1",
                Some("omt_b"),
                Some("om_root_b"),
                "om_msg_b",
                &second.id,
            )
            .unwrap();
        for key in ["omt_a", "om_root_a", "om_msg_a"] {
            let found = store
                .topic_binding_for_keys("binding", "oc_1", &[Some(key)])
                .unwrap()
                .unwrap();
            assert_eq!(found.ticket_id, first.id);
        }
        // Priority order: the topic id key wins over the root key.
        let found = store
            .topic_binding_for_keys(
                "binding",
                "oc_1",
                &[Some("omt_a"), Some("om_root_b")],
            )
            .unwrap()
            .unwrap();
        assert_eq!(found.ticket_id, first.id);
        // Aliases are scoped to binding + conversation.
        assert!(
            store
                .topic_binding_for_keys("other-binding", "oc_1", &[Some("omt_a")])
                .unwrap()
                .is_none()
        );
        assert!(
            store
                .topic_binding_for_keys("binding", "oc_2", &[Some("omt_a")])
                .unwrap()
                .is_none()
        );
        assert_eq!(
            store.topic_binding_for_ticket(&first.id).unwrap().unwrap().id,
            bound.id
        );
    }

    #[test]
    fn allowlisted_user_can_continue_a_live_topic_without_mention() {
        let store = store();
        let now = Utc::now();
        store
            .upsert_channel_binding(&crate::channel::ChannelBinding {
                id: "binding".into(),
                bot_id: "bot_1".into(),
                channel: crate::channel::ChannelKind::Feishu,
                tenant_id: "tenant".into(),
                conversation_id: "oc_1".into(),
                app_id: None,
                app_secret: None,
                credentials_configured: false,
                mode: crate::channel::ChannelMode::Mention,
                enabled: true,
                allowed_users: vec!["ou_admin".into()],
                admin_users: vec!["ou_admin".into()],
                default_project: None,
                default_branch: None,
                notify_progress: true,
                notify_delivery: true,
                created_at: now,
                updated_at: now,
            })
            .unwrap();
        let created = store.create_ticket(&ticket("topic")).unwrap();
        store
            .bind_topic(
                "binding",
                "bot_1",
                "oc_1",
                Some("omt_1"),
                Some("om_root"),
                "om_msg",
                &created.id,
            )
            .unwrap();
        let event = |sender: &str| crate::channel::InboundEvent {
            event_id: "evt".into(),
            binding_id: "binding".into(),
            channel: crate::channel::ChannelKind::Feishu,
            tenant_id: Some("tenant".into()),
            sender: crate::channel::ChannelUser {
                id: sender.into(),
                display_name: None,
            },
            reply_target: crate::channel::ReplyTarget {
                conversation_id: "oc_1".into(),
                message_id: Some("om_followup".into()),
                thread_id: Some("om_root".into()),
                topic_id: Some("omt_1".into()),
            },
            text: "继续".into(),
            attachments: Vec::new(),
            direct: false,
            mentioned: false,
            received_at: now,
        };
        assert!(store.admits_inbound_event(&event("ou_admin")).unwrap());
        assert!(!store.admits_inbound_event(&event("ou_stranger")).unwrap());
        // A non-topic message still needs a mention under Mention mode.
        let mut plain = event("ou_admin");
        plain.reply_target.thread_id = None;
        plain.reply_target.topic_id = None;
        plain.reply_target.message_id = Some("om_other".into());
        assert!(!store.admits_inbound_event(&plain).unwrap());
        store
            .set_ticket_status(&created.id, TicketStatus::Cancelled, None, "owner")
            .unwrap();
        assert!(!store.admits_inbound_event(&event("ou_admin")).unwrap());
    }

    #[test]
    fn a_pre_channel_session_ledger_gains_the_new_tables_on_open() {
        let path = std::env::temp_dir().join(format!(
            "nia-bot-old-channel-session-ledger-{}.sqlite3",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        {
            let conn = rusqlite::Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE bots (
                    id TEXT PRIMARY KEY,
                    name TEXT NOT NULL,
                    folder TEXT NOT NULL UNIQUE,
                    harness TEXT NOT NULL,
                    model TEXT,
                    home_chat_id TEXT,
                    max_concurrent_tickets INTEGER NOT NULL DEFAULT 5,
                    access TEXT NOT NULL DEFAULT 'full-access',
                    sandbox TEXT NOT NULL DEFAULT 'workspace-write',
                    paused INTEGER NOT NULL DEFAULT 0,
                    created_at INTEGER NOT NULL,
                    updated_at INTEGER NOT NULL
                );
                INSERT INTO bots (id, name, folder, harness, created_at, updated_at)
                VALUES ('bot_1', 'Old timer', 'old-timer', 'claude-code', 0, 0);",
            )
            .unwrap();
        }
        let store = BotStore::open(&path).unwrap();
        assert!(store.channel_session_for_bot("bot_1").unwrap().is_none());
        store
            .insert_channel_session("bot_1", crate::channel::ChannelKind::Feishu, "channel-chat")
            .unwrap();
        assert_eq!(
            store.channel_session("channel-chat").unwrap().unwrap().bot_id,
            "bot_1"
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn projection_is_the_single_writer_and_closed_tickets_freeze() {
        use crate::projection::TicketProjection;
        let store = store();
        store.upsert_bot(&bot("bot_1", "Code Steward")).unwrap();
        let created = store.create_ticket(&ticket("project me")).unwrap();
        assert_eq!(created.control_stage, nia_proto::bot::ControlStage::Queued);
        // Waiting with a session need survives readback with its source.
        let waiting = TicketProjection {
            status: TicketStatus::Waiting,
            control_stage: nia_proto::bot::ControlStage::Open,
            need: Some(Need {
                kind: crate::model::NeedKind::Input,
                source: crate::model::NeedSource::Session,
                note: "选 A 还是 B".into(),
                question: None,
                options: vec![],
                responsible: String::new(),
                wake_condition: String::new(),
                expires_at: None,
            }),
            paused: false,
            review_pending: false,
        };
        let row = store
            .apply_projection(&created.id, &waiting, Some(7), "binder", "test")
            .unwrap();
        assert_eq!(row.status, TicketStatus::Waiting);
        assert_eq!(row.control_stage, nia_proto::bot::ControlStage::Open);
        assert_eq!(row.last_seq, 7);
        assert_eq!(row.need.as_ref().unwrap().source, crate::model::NeedSource::Session);
        // Re-applying the same projection is a no-op and adds no event.
        let events_before = store.events(&created.id).unwrap().len();
        let again = store
            .apply_projection(&created.id, &waiting, Some(7), "binder", "test")
            .unwrap();
        assert_eq!(again.updated_at, row.updated_at);
        assert_eq!(store.events(&created.id).unwrap().len(), events_before);
        // Record a result: revision bumps, then done closes against policy.
        store
            .record_result(
                &created.id,
                &crate::model::TicketResult {
                    summary: "done".into(),
                    ..Default::default()
                },
                "worker",
            )
            .unwrap();
        let done = TicketProjection {
            status: TicketStatus::Done,
            control_stage: nia_proto::bot::ControlStage::Closed,
            need: None,
            paused: false,
            review_pending: false,
        };
        let closed = store
            .apply_projection(&created.id, &done, None, "bot", "test")
            .unwrap();
        assert_eq!(closed.status, TicketStatus::Done);
        assert_eq!(closed.result_revision, 1);
        assert!(closed.closed_at.is_some());
        // A late projection cannot reopen or change a closed ticket, only
        // advance its journal cursor.
        let late = store
            .apply_projection(&created.id, &waiting, Some(12), "binder", "late")
            .unwrap();
        assert_eq!(late.status, TicketStatus::Done);
        assert_eq!(late.control_stage, nia_proto::bot::ControlStage::Closed);
        assert_eq!(late.last_seq, 12);
    }

    #[test]
    fn suggestions_respect_cap_and_dedupe_window() {
        let store = store();
        store.upsert_bot(&bot("bot_1", "Code Steward")).unwrap();
        store.create_ticket(&ticket("suggestion target")).unwrap();
        let now = Utc::now();
        let expires = now + chrono::Duration::days(7);
        let since = now - chrono::Duration::days(7);
        let action = crate::model::SuggestionAction {
            kind: "retry_ticket".into(),
            ticket_id: Some("NIA-1".into()),
            ..Default::default()
        };
        let first = store
            .insert_suggestion("bot_1", Some("NIA-1"), "重试", "卡住了", &action, "k1", expires, 2, since)
            .unwrap();
        assert!(first.is_some());
        // Same key inside the dedupe window is dropped.
        assert!(store
            .insert_suggestion("bot_1", Some("NIA-1"), "重试", "卡住了", &action, "k1", expires, 2, since)
            .unwrap()
            .is_none());
        assert!(store
            .insert_suggestion("bot_1", Some("NIA-1"), "第二", "原因", &action, "k2", expires, 2, since)
            .unwrap()
            .is_some());
        // Capped at max_pending.
        assert!(store
            .insert_suggestion("bot_1", Some("NIA-1"), "第三", "原因", &action, "k3", expires, 2, since)
            .unwrap()
            .is_none());
        // A dismissed key is still deduped inside the window...
        let id = first.unwrap().id;
        store.set_suggestion_status(&id, "dismissed").unwrap();
        assert!(store
            .insert_suggestion("bot_1", Some("NIA-1"), "又来了", "原因", &action, "k1", expires, 2, since)
            .unwrap()
            .is_none());
        // ...and may be proposed again once the window has passed.
        let after_window = now + chrono::Duration::seconds(1);
        assert!(store
            .insert_suggestion("bot_1", Some("NIA-1"), "又来了", "原因", &action, "k1", expires, 2, after_window)
            .unwrap()
            .is_some());
    }

    #[test]
    fn heartbeat_runs_feed_budgets_and_placeholder_is_finished() {
        let store = store();
        store.upsert_bot(&bot("bot_1", "Code Steward")).unwrap();
        let now = Utc::now();
        let id = store
            .record_heartbeat_run("bot_1", "auto", "fp1", true, "", "[]", false, 0, now)
            .unwrap();
        store
            .update_heartbeat_run(id, false, "有进展", "[]", true, 120)
            .unwrap();
        let last = store.last_heartbeat_run("bot_1").unwrap().unwrap();
        assert_eq!(last.id, id);
        assert!(!last.silent);
        assert_eq!(last.summary, "有进展");
        assert!(last.sent);
        assert_eq!(last.tokens, 120);
        let runs = store
            .heartbeat_runs_since("bot_1", now - chrono::Duration::hours(1))
            .unwrap();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs.iter().map(|run| run.tokens).sum::<u32>(), 120);
    }

    #[test]
    fn channel_delivery_target_uses_group_chat_or_latest_direct_conversation() {
        let store = BotStore::open_in_memory().unwrap();
        let now = Utc::now();
        let binding = |id: &str, conversation_id: &str| crate::channel::ChannelBinding {
            id: id.into(),
            bot_id: "bot-1".into(),
            channel: crate::channel::ChannelKind::Feishu,
            tenant_id: "tenant".into(),
            conversation_id: conversation_id.into(),
            app_id: None,
            app_secret: None,
            credentials_configured: false,
            mode: crate::channel::ChannelMode::Mention,
            enabled: true,
            allowed_users: Vec::new(),
            admin_users: Vec::new(),
            default_project: None,
            default_branch: None,
            notify_progress: true,
            notify_delivery: true,
            created_at: now,
            updated_at: now,
        };
        let direct = binding("feishu-direct", "");
        store.upsert_channel_binding(&direct).unwrap();
        // Before the user has ever sent a direct message there is no target.
        assert_eq!(store.channel_delivery_target(&direct).unwrap(), None);

        let route = |message_id: &str, binding_id: &str, conversation_id: &str, direct: bool, created_at: &str| {
            crate::channel::ChannelReplyRoute {
                message_id: message_id.into(),
                binding_id: binding_id.into(),
                conversation_id: conversation_id.into(),
                reply_message_id: None,
                thread_id: None,
                direct,
                created_at: created_at.into(),
            }
        };
        store
            .record_channel_reply_route(&route("m1", "feishu-direct", "oc_first", true, "2026-12-28T01:00:00+00:00"))
            .unwrap();
        assert_eq!(store.channel_delivery_target(&direct).unwrap().as_deref(), Some("oc_first"));
        // The latest direct conversation wins; group routes and routes of other
        // bindings are not a direct notification target.
        store
            .record_channel_reply_route(&route("m2", "feishu-direct", " oc_latest ", true, "2026-12-28T02:00:00+00:00"))
            .unwrap();
        store
            .record_channel_reply_route(&route("m3", "feishu-direct", "oc_group_ignored", false, "2026-12-28T03:00:00+00:00"))
            .unwrap();
        store
            .record_channel_reply_route(&route("m4", "another-binding", "oc_other", true, "2026-12-28T04:00:00+00:00"))
            .unwrap();
        assert_eq!(store.channel_delivery_target(&direct).unwrap().as_deref(), Some("oc_latest"));

        // A configured group chat id is used as-is.
        let group = binding("feishu-group", "  oc_group_chat  ");
        assert_eq!(store.channel_delivery_target(&group).unwrap().as_deref(), Some("oc_group_chat"));
    }
}
