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
    Bot, BotPolicy, CheckoutMode, InboxItem, Need, NeedKind, ProjectBinding, Ticket, TicketEvent,
    TicketStatus, TicketSummary, WorktreeRef,
};
use rusqlite::{Connection, OptionalExtension, params};

use crate::model::NewTicket;
use crate::state::TransitionError;

/// The ledger's file name under the profile store root.
pub const LEDGER_FILE: &str = "bots.sqlite3";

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
}

pub type Result<T> = std::result::Result<T, StoreError>;

impl From<rusqlite::Error> for StoreError {
    fn from(error: rusqlite::Error) -> Self {
        StoreError::Sql(error.to_string())
    }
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
        prepare(&conn)?;
        Ok(BotStore {
            path: Some(path),
            conn: Mutex::new(conn),
        })
    }

    /// An in-memory ledger, for tests.
    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        prepare(&conn)?;
        Ok(BotStore {
            path: None,
            conn: Mutex::new(conn),
        })
    }

    /// Where the ledger lives, when it lives on disk.
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    fn with<T>(&self, work: impl FnOnce(&mut Connection) -> Result<T>) -> Result<T> {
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
                     max_concurrent_tickets, max_open_tickets, access, sandbox, paused,
                     created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
                 ON CONFLICT(id) DO UPDATE SET
                     name=excluded.name, folder=excluded.folder, harness=excluded.harness,
                     model=excluded.model, home_chat_id=excluded.home_chat_id,
                     max_concurrent_tickets=excluded.max_concurrent_tickets,
                     max_open_tickets=excluded.max_open_tickets, access=excluded.access,
                     sandbox=excluded.sandbox, paused=excluded.paused,
                     updated_at=excluded.updated_at",
                params![
                    bot.id,
                    bot.name,
                    bot.folder,
                    enum_text(&bot.harness),
                    bot.model,
                    bot.home_chat_id,
                    bot.policy.max_concurrent_tickets,
                    bot.policy.max_open_tickets,
                    enum_text(&bot.policy.access),
                    enum_text(&bot.policy.sandbox),
                    bot.paused as i64,
                    bot.created_at.timestamp(),
                    bot.updated_at.timestamp(),
                ],
            )?;
            transaction.execute("DELETE FROM project_bindings WHERE bot_id = ?1", [&bot.id])?;
            for binding in &bot.projects {
                transaction.execute(
                    "INSERT INTO project_bindings
                        (bot_id, space_id, alias, base_branch, checkout, instructions, max_concurrent)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                    params![
                        bot.id,
                        binding.space_id,
                        binding.alias,
                        binding.base_branch,
                        enum_text(&binding.checkout),
                        binding.instructions,
                        binding.max_concurrent,
                    ],
                )?;
            }
            transaction.commit()?;
            Ok(())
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

    pub fn set_paused(&self, bot_id: &str, paused: bool) -> Result<()> {
        self.with(|conn| {
            conn.execute(
                "UPDATE bots SET paused = ?2, updated_at = ?3 WHERE id = ?1",
                params![bot_id, paused as i64, Utc::now().timestamp()],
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

    // ---- Tickets --------------------------------------------------------

    /// Open a ticket. Its number is the Bot's next one; it starts queued.
    pub fn create_ticket(&self, new: &NewTicket) -> Result<Ticket> {
        self.with(|conn| {
            let transaction = conn.transaction()?;
            let number: i64 = transaction.query_row(
                "SELECT COALESCE(MAX(number), 0) + 1 FROM tickets WHERE bot_id = ?1",
                [&new.bot_id],
                |row| row.get(0),
            )?;
            let now = Utc::now();
            let id = format!("tk-{number}");
            transaction.execute(
                "INSERT INTO tickets (id, number, bot_id, title, brief, done_means, request,
                     status, need_kind, need_note, need_question, need_options,
                     space_id, alias, base_branch, checkout, instructions, project_max_concurrent,
                     attempt, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'todo', NULL, NULL, NULL, NULL,
                     ?8, ?9, ?10, ?11, ?12, ?13, 0, ?14, ?14)",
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
                    new.project.max_concurrent,
                    now.timestamp(),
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
            insert_event(&transaction, &event)?;
            transaction.commit()?;
            // Read it back on the same connection: `with` holds the ledger's
            // lock, so calling `self.ticket` here would deadlock.
            conn.query_row("SELECT * FROM tickets WHERE id = ?1", [&id], read_ticket_row)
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

    /// Move a ticket. Refuses a transition the state machine doesn't allow, so
    /// the ledger can't be talked into an impossible state.
    pub fn set_ticket_status(
        &self,
        ticket_id: &str,
        status: TicketStatus,
        need: Option<Need>,
        actor: &str,
    ) -> Result<Ticket> {
        self.with(|conn| {
            let current = conn
                .query_row("SELECT * FROM tickets WHERE id = ?1", [ticket_id], read_ticket_row)
                .optional()?
                .ok_or_else(|| StoreError::NoSuchTicket(ticket_id.to_string()))?;
            if current.status == status {
                return Ok(current);
            }
            let action = crate::state::TicketAction::Block(
                need.clone().unwrap_or(Need {
                    kind: NeedKind::Input,
                    note: String::new(),
                    question: None,
                    options: Vec::new(),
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
            conn.execute(
                "UPDATE tickets SET status = ?2, need_kind = ?3, need_note = ?4,
                     need_question = ?5, need_options = ?6, updated_at = ?7,
                     closed_at = COALESCE(?8, closed_at)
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
                    now.timestamp(),
                    closed_at,
                ],
            )?;
            insert_event(
                conn,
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
            conn.query_row(
                "SELECT * FROM tickets WHERE id = ?1",
                [ticket_id],
                read_ticket_row,
            )
            .map_err(Into::into)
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
            conn.execute(
                "UPDATE tickets SET worker_chat_id = ?2, worktree_path = ?3,
                     worktree_branch = ?4, attempt = ?5, updated_at = ?6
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
            conn.execute(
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
            conn.query_row("SELECT * FROM tickets WHERE id = ?1", [ticket_id], read_ticket_row)
                .optional()?
                .ok_or_else(|| StoreError::NoSuchTicket(ticket_id.to_string()))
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
                "SELECT * FROM tickets WHERE status = 'waiting' ORDER BY updated_at ASC",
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
        Ok(tickets
            .into_iter()
            .map(|ticket| TicketSummary {
                id: ticket.id,
                bot_id: ticket.bot_id,
                number: ticket.number,
                title: ticket.title,
                status: ticket.status,
                alias: ticket.project.alias,
                need_kind: ticket.need.as_ref().map(|need| need.kind),
                worker_chat_id: ticket.worker_chat_id.clone(),
                updated_at: ticket.updated_at,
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

    // ---- Memory index (derived) -----------------------------------------

    /// Replace a Bot's memory index with `lines`. The files are the truth;
    /// this is rebuilt from them.
    pub fn rebuild_memory_index(
        &self,
        bot_id: &str,
        lines: &[(String, String, Option<String>, String, i64)],
    ) -> Result<()> {
        self.with(|conn| {
            let transaction = conn.transaction()?;
            transaction.execute("DELETE FROM memory_index WHERE bot_id = ?1", [bot_id])?;
            transaction.execute("DELETE FROM memory_fts WHERE bot_id = ?1", [bot_id])?;
            for (line_id, text, topic, source, created_at) in lines {
                transaction.execute(
                    "INSERT OR REPLACE INTO memory_index
                        (bot_id, line_id, text, topic, source, created_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![bot_id, line_id, text, topic, source, created_at],
                )?;
                transaction.execute(
                    "INSERT INTO memory_fts (bot_id, line_id, text, topic)
                     VALUES (?1, ?2, ?3, ?4)",
                    params![bot_id, line_id, text, topic],
                )?;
            }
            transaction.commit()?;
            Ok(())
        })
    }

    /// Search a Bot's memory index. `query` is split into words that must all
    /// appear; anything FTS5 would read as syntax is quoted away.
    pub fn search_memory(&self, bot_id: &str, query: &str, limit: usize) -> Result<Vec<String>> {
        let words: Vec<String> = query
            .split_whitespace()
            .map(|word| word.replace('"', ""))
            .filter(|word| !word.is_empty())
            .collect();
        if words.is_empty() {
            return Ok(Vec::new());
        }
        let expression = words
            .iter()
            .map(|word| format!("\"{word}\"*"))
            .collect::<Vec<_>>()
            .join(" AND ");
        self.with(|conn| {
            let mut statement = conn.prepare(
                "SELECT text FROM memory_fts
                 WHERE bot_id = ?1 AND memory_fts MATCH ?2
                 ORDER BY rank LIMIT ?3",
            )?;
            let hits = statement
                .query_map(params![bot_id, expression, limit as i64], |row| row.get(0))?
                .collect::<std::result::Result<Vec<String>, _>>()
                .map_err(|error| {
                    // A malformed expression is a bad query, not a broken
                    // ledger: treat it as no matches.
                    if matches!(error, rusqlite::Error::SqliteFailure(..)) {
                        StoreError::Invalid(format!("could not search memory: {error}"))
                    } else {
                        StoreError::Sql(error.to_string())
                    }
                });
            match hits {
                Ok(hits) => Ok(hits),
                Err(StoreError::Invalid(_)) => Ok(Vec::new()),
                Err(other) => Err(other),
            }
        })
    }
}

fn prepare(conn: &Connection) -> Result<()> {
    // WAL keeps reads from blocking the engine's writes. In-memory databases
    // ignore it; that is fine.
    let _ = conn.pragma_update(None, "journal_mode", "WAL");
    conn.pragma_update(None, "foreign_keys", "ON")?;
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS bots (
            id TEXT PRIMARY KEY,
            name TEXT NOT NULL,
            folder TEXT NOT NULL UNIQUE,
            harness TEXT NOT NULL,
            model TEXT,
            home_chat_id TEXT,
            max_concurrent_tickets INTEGER NOT NULL DEFAULT 5,
            max_open_tickets INTEGER NOT NULL DEFAULT 20,
            access TEXT NOT NULL DEFAULT 'full-access',
            sandbox TEXT NOT NULL DEFAULT 'workspace-write',
            paused INTEGER NOT NULL DEFAULT 0,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS project_bindings (
            bot_id TEXT NOT NULL,
            space_id TEXT NOT NULL,
            alias TEXT NOT NULL,
            base_branch TEXT NOT NULL DEFAULT 'main',
            checkout TEXT NOT NULL DEFAULT 'worktree',
            instructions TEXT NOT NULL DEFAULT '',
            max_concurrent INTEGER,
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
            need_kind TEXT,
            need_note TEXT,
            need_question TEXT,
            need_options TEXT,
            space_id TEXT NOT NULL,
            alias TEXT NOT NULL,
            base_branch TEXT NOT NULL,
            checkout TEXT NOT NULL DEFAULT 'worktree',
            instructions TEXT NOT NULL DEFAULT '',
            project_max_concurrent INTEGER,
            worker_chat_id TEXT,
            worktree_path TEXT,
            worktree_branch TEXT,
            attempt INTEGER NOT NULL DEFAULT 0,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL,
            closed_at INTEGER,
            UNIQUE (bot_id, number)
        );
        CREATE INDEX IF NOT EXISTS idx_tickets_bot ON tickets(bot_id, status, updated_at DESC);
        CREATE INDEX IF NOT EXISTS idx_tickets_worker ON tickets(worker_chat_id);
        CREATE TABLE IF NOT EXISTS ticket_events (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            ticket_id TEXT NOT NULL,
            at INTEGER NOT NULL,
            kind TEXT NOT NULL,
            actor TEXT NOT NULL,
            data TEXT NOT NULL DEFAULT '{}'
        );
        CREATE INDEX IF NOT EXISTS idx_ticket_events ON ticket_events(ticket_id, id);
        CREATE TABLE IF NOT EXISTS memory_index (
            bot_id TEXT NOT NULL,
            line_id TEXT NOT NULL,
            text TEXT NOT NULL,
            topic TEXT,
            source TEXT,
            created_at INTEGER NOT NULL,
            last_used_at INTEGER,
            PRIMARY KEY (bot_id, line_id)
        );
        CREATE VIRTUAL TABLE IF NOT EXISTS memory_fts USING fts5(
            bot_id UNINDEXED, line_id UNINDEXED, text, topic UNINDEXED
        );",
    )?;
    Ok(())
}

fn read_bot_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Bot> {
    Ok(Bot {
        id: row.get("id")?,
        name: row.get("name")?,
        folder: row.get("folder")?,
        harness: HarnessId::from_slug(&row.get::<_, String>("harness")?)
            .unwrap_or(HarnessId::ClaudeCode),
        model: row.get("model")?,
        home_chat_id: row.get("home_chat_id")?,
        policy: BotPolicy {
            max_concurrent_tickets: row.get("max_concurrent_tickets")?,
            max_open_tickets: row.get("max_open_tickets")?,
            access: parse_enum::<AccessMode>(
                &row.get::<_, String>("access")?,
                AccessMode::FullAccess,
            ),
            sandbox: parse_enum::<SandboxLevel>(
                &row.get::<_, String>("sandbox")?,
                SandboxLevel::WorkspaceWrite,
            ),
        },
        projects: Vec::new(),
        paused: row.get::<_, i64>("paused")? != 0,
        created_at: timestamp(row.get("created_at")?),
        updated_at: timestamp(row.get("updated_at")?),
    })
}

fn read_bindings(conn: &Connection, bot_id: &str) -> Result<Vec<ProjectBinding>> {
    let mut statement = conn.prepare(
        "SELECT space_id, alias, base_branch, checkout, instructions, max_concurrent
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
                max_concurrent: row.get::<_, Option<i64>>(5)?.map(|cap| cap as u8),
            })
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows)
}

fn read_ticket_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Ticket> {
    let need_kind: Option<String> = row.get("need_kind")?;
    let need = need_kind.map(|kind| Need {
        kind: NeedKind::from_str_lossy(&kind).unwrap_or(NeedKind::Input),
        note: row.get::<_, Option<String>>("need_note").ok().flatten().unwrap_or_default(),
        question: row.get("need_question").ok().flatten(),
        options: row
            .get::<_, Option<String>>("need_options")
            .ok()
            .flatten()
            .and_then(|options| serde_json::from_str(&options).ok())
            .unwrap_or_default(),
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
        brief: row.get("brief")?,
        done_means: row.get("done_means")?,
        request: row.get("request")?,
        status: TicketStatus::from_str_lossy(&row.get::<_, String>("status")?)
            .unwrap_or(TicketStatus::Todo),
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
            max_concurrent: row
                .get::<_, Option<i64>>("project_max_concurrent")?
                .map(|cap| cap as u8),
        },
        worker_chat_id: row.get("worker_chat_id")?,
        worktree,
        attempt: row.get::<_, i64>("attempt")? as u8,
        created_at: timestamp(row.get("created_at")?),
        updated_at: timestamp(row.get("updated_at")?),
        closed_at: row.get::<_, Option<i64>>("closed_at")?.map(timestamp),
    })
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

    fn store() -> BotStore {
        BotStore::open_in_memory().unwrap()
    }

    fn bot(id: &str, name: &str) -> Bot {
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
                max_concurrent: None,
            }],
            paused: false,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        }
    }

    fn ticket(title: &str) -> NewTicket {
        NewTicket {
            bot_id: "bot_1".into(),
            title: title.into(),
            brief: "do it".into(),
            done_means: "tests pass".into(),
            request: "please".into(),
            project: ProjectBinding {
                space_id: "space_nia".into(),
                alias: "nia".into(),
                base_branch: "main".into(),
                checkout: CheckoutMode::Worktree,
                instructions: String::new(),
                max_concurrent: None,
            },
            requester: Some("owner".into()),
        }
    }

    #[test]
    fn a_bot_round_trips_through_the_ledger() {
        let store = store();
        store.upsert_bot(&bot("bot_1", "Code Steward")).unwrap();
        let read = store.bot("bot_1").unwrap().unwrap();
        assert_eq!(read.name, "Code Steward");
        assert_eq!(read.harness, HarnessId::ClaudeCode);
        assert_eq!(read.policy.max_concurrent_tickets, 5);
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
            max_concurrent: Some(1),
        });
        store.upsert_bot(&bot).unwrap();
        let read = store.bot("bot_1").unwrap().unwrap();
        assert_eq!(read.projects.len(), 1);
        assert_eq!(read.projects[0].alias, "relay");
        assert_eq!(read.projects[0].max_concurrent, Some(1));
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
        assert_eq!(first.id, "tk-1");
        assert_eq!(first.number, 1);
        assert_eq!(second.id, "tk-2");
        assert_eq!(first.status, TicketStatus::Todo);
        let events = store.events("tk-1").unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].kind, "created");
    }

    #[test]
    fn a_ticket_moves_only_where_the_state_machine_allows() {
        let store = store();
        store.upsert_bot(&bot("bot_1", "Code Steward")).unwrap();
        store.create_ticket(&ticket("one")).unwrap();
        let running = store
            .set_ticket_status("tk-1", TicketStatus::Running, None, "bot")
            .unwrap();
        assert_eq!(running.status, TicketStatus::Running);
        // Straight to done is allowed from running (the Bot decides).
        let done = store
            .set_ticket_status("tk-1", TicketStatus::Done, None, "bot")
            .unwrap();
        assert!(done.closed_at.is_some());
        // A finished ticket stays finished.
        assert!(store
            .set_ticket_status("tk-1", TicketStatus::Todo, None, "bot")
            .is_err());
        assert_eq!(store.events("tk-1").unwrap().len(), 3);
    }

    #[test]
    fn a_waiting_ticket_keeps_its_need() {
        let store = store();
        store.upsert_bot(&bot("bot_1", "Code Steward")).unwrap();
        store.create_ticket(&ticket("one")).unwrap();
        store
            .set_ticket_status("tk-1", TicketStatus::Running, None, "bot")
            .unwrap();
        let need = Need {
            kind: NeedKind::Input,
            note: "要不要改 iOS？".into(),
            question: Some("要不要改 iOS？".into()),
            options: vec!["改".into(), "不改".into()],
        };
        let waiting = store
            .set_ticket_status("tk-1", TicketStatus::Waiting, Some(need.clone()), "worker")
            .unwrap();
        assert_eq!(waiting.need, Some(need));
        let inbox = store.inbox().unwrap();
        assert_eq!(inbox.len(), 1);
        // An answer sends it back to work.
        let running = store
            .set_ticket_status("tk-1", TicketStatus::Running, None, "owner")
            .unwrap();
        assert_eq!(running.status, TicketStatus::Running);
        assert!(running.need.is_none());
    }

    #[test]
    fn dispatch_is_recorded_on_the_ticket() {
        let store = store();
        store.upsert_bot(&bot("bot_1", "Code Steward")).unwrap();
        store.create_ticket(&ticket("one")).unwrap();
        store
            .set_ticket_status("tk-1", TicketStatus::Running, None, "bot")
            .unwrap();
        store
            .set_ticket_dispatch(
                "tk-1",
                "chat_worker",
                Some(&WorktreeRef {
                    path: "/wt/tk-1".into(),
                    branch: "nia/tk-1-one".into(),
                }),
                1,
            )
            .unwrap();
        let read = store.ticket("tk-1").unwrap().unwrap();
        assert_eq!(read.worker_chat_id.as_deref(), Some("chat_worker"));
        assert_eq!(read.worktree.unwrap().branch, "nia/tk-1-one");
        assert_eq!(read.attempt, 1);
        let by_worker = store.ticket_for_worker_chat("chat_worker").unwrap();
        assert_eq!(by_worker.unwrap().id, "tk-1");
    }

    #[test]
    fn the_queue_and_the_counts_agree() {
        let store = store();
        store.upsert_bot(&bot("bot_1", "Code Steward")).unwrap();
        store.create_ticket(&ticket("one")).unwrap();
        store.create_ticket(&ticket("two")).unwrap();
        let next = store.next_todo("bot_1").unwrap().unwrap();
        assert_eq!(next.id, "tk-1");
        store
            .set_ticket_status("tk-1", TicketStatus::Running, None, "bot")
            .unwrap();
        let (running, todo) = store.ticket_counts("bot_1").unwrap();
        assert_eq!((running, todo), (1, 1));
        assert_eq!(store.running_count("bot_1").unwrap(), 1);
        assert_eq!(store.next_todo("bot_1").unwrap().unwrap().id, "tk-2");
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
            .set_ticket_status("tk-1", TicketStatus::Running, None, "bot")
            .unwrap();
        store
            .set_ticket_status(
                "tk-1",
                TicketStatus::Waiting,
                Some(Need {
                    kind: NeedKind::Approval,
                    note: "approve".into(),
                    question: None,
                    options: Vec::new(),
                }),
                "worker",
            )
            .unwrap();
        let items = store.inbox_items().unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].bot_name, "Code Steward");
        assert_eq!(items[0].need.kind, NeedKind::Approval);
    }

    #[test]
    fn memory_search_finds_what_was_indexed() {
        let store = store();
        store.upsert_bot(&bot("bot_1", "Code Steward")).unwrap();
        store
            .rebuild_memory_index(
                "bot_1",
                &[
                    (
                        "line_1".into(),
                        "nia 仓库验证用 scripts/dev.sh affected".into(),
                        None,
                        "tool".into(),
                        0,
                    ),
                    (
                        "line_2".into(),
                        "relay 用 npm test".into(),
                        Some("relay".into()),
                        "owner".into(),
                        0,
                    ),
                ],
            )
            .unwrap();
        let hits = store.search_memory("bot_1", "scripts affected", 10).unwrap();
        assert_eq!(hits.len(), 1);
        assert!(hits[0].contains("dev.sh"));
        // Rebuilding replaces rather than duplicates.
        store
            .rebuild_memory_index(
                "bot_1",
                &[("line_1".into(), "nia 仓库验证用 scripts/dev.sh affected".into(), None, "tool".into(), 0)],
            )
            .unwrap();
        assert_eq!(store.search_memory("bot_1", "npm", 10).unwrap().len(), 0);
        // Garbage queries just find nothing.
        assert!(store.search_memory("bot_1", "\"", 10).unwrap().is_empty());
    }
}
