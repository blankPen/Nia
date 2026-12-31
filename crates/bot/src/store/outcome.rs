use chrono::Utc;
use nia_proto::bot::OutcomeControl;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use super::{
    BotStore, DISPATCH_DISPATCHED, Result, StoreError, Ticket, TicketEvent, TicketStatus,
    has_unsettled_dispatch, insert_event, read_ticket_row, verified_target_matches,
};

pub(super) fn unresolved_action(conn: &Connection, ticket_id: &str) -> Result<Option<(String, bool)>> {
    Ok(conn.query_row(
        "SELECT a.attempt_key, a.phase = 'delivered-unsettled'
         FROM bot_outcome_actions a WHERE a.ticket_id = ?1
           AND a.phase IN ('outcome-unknown', 'delivered-unsettled')
         ORDER BY a.rowid LIMIT 1",
        [ticket_id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    ).optional()?)
}

pub(super) fn action_phase(conn: &Connection, attempt_key: &str) -> Result<Option<String>> {
    Ok(conn.query_row(
        "SELECT phase FROM bot_outcome_actions WHERE attempt_key = ?1",
        [attempt_key], |row| row.get(0),
    ).optional()?)
}

#[derive(Clone, Copy)]
pub(super) enum ActionKind {
    Conflict,
}

impl ActionKind {
    pub(super) fn prefix(self) -> &'static str {
        match self {
            Self::Conflict => "delivery-conflict:",
        }
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Conflict => "repair-conflicts",
        }
    }
}

pub(super) fn prepare(conn: &Connection) -> Result<()> {
    let mut statement = conn.prepare("PRAGMA table_info(tickets)")?;
    let columns = statement
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for column in ["goal_revision", "control_revision"] {
        if !columns.iter().any(|name| name == column) {
            conn.execute_batch(&format!(
                "ALTER TABLE tickets ADD COLUMN {column} INTEGER NOT NULL DEFAULT 0;"
            ))?;
        }
    }
    // The per-project automation grants and their audit log were a one-hour
    // lease with a mode, expiry and repository copy. The only switch now is
    // the Bot's `auto_merge_pr` boolean, so old grants are dropped instead of
    // migrated: an expiring repair grant must never silently become a merge
    // permission.
    conn.execute_batch(
        "DROP TRIGGER IF EXISTS bot_outcome_binding_revoked;
         DROP TRIGGER IF EXISTS bot_outcome_binding_changed;
         DROP TABLE IF EXISTS bot_outcome_grant_audit;
         DROP TABLE IF EXISTS bot_outcome_grants;",
    )?;
    migrate_actions_table(conn)?;
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS bot_outcome_goals (
            ticket_id TEXT NOT NULL REFERENCES tickets(id) ON DELETE CASCADE,
            revision INTEGER NOT NULL,
            spec TEXT NOT NULL,
            PRIMARY KEY (ticket_id, revision)
        );
        CREATE TABLE IF NOT EXISTS bot_outcome_actions (
            attempt_key TEXT PRIMARY KEY REFERENCES ticket_dispatches(attempt_key) ON DELETE CASCADE,
            ticket_id TEXT NOT NULL REFERENCES tickets(id) ON DELETE CASCADE,
            goal_revision INTEGER NOT NULL,
            control_revision INTEGER NOT NULL,
            kind TEXT NOT NULL,
            target TEXT NOT NULL,
            downstream_id TEXT NOT NULL UNIQUE,
            phase TEXT NOT NULL,
            UNIQUE(ticket_id, goal_revision, kind, target)
        );
        CREATE TABLE IF NOT EXISTS bot_outcome_triages (
            id INTEGER PRIMARY KEY,
            ticket_id TEXT NOT NULL REFERENCES tickets(id) ON DELETE CASCADE,
            goal_revision INTEGER NOT NULL,
            control_revision INTEGER NOT NULL,
            result_revision INTEGER NOT NULL,
            head TEXT NOT NULL,
            base TEXT NOT NULL,
            model TEXT NOT NULL,
            started_at INTEGER NOT NULL,
            finished_at INTEGER,
            recommendation TEXT,
            UNIQUE(ticket_id, goal_revision, control_revision, result_revision, head, base)
        );
        CREATE TABLE IF NOT EXISTS bot_merge_reviews (
            ticket_id TEXT NOT NULL REFERENCES tickets(id) ON DELETE CASCADE,
            result_revision INTEGER NOT NULL,
            head TEXT NOT NULL,
            base TEXT NOT NULL,
            model TEXT NOT NULL,
            started_at INTEGER NOT NULL,
            verdict TEXT,
            concerns TEXT NOT NULL DEFAULT '',
            merge_state TEXT,
            merge_note TEXT NOT NULL DEFAULT '',
            PRIMARY KEY (ticket_id, result_revision, head, base)
        );
        CREATE TRIGGER IF NOT EXISTS bot_outcome_control_revision
            AFTER UPDATE OF paused, archived, status ON tickets
            WHEN NEW.goal_revision > 0 AND NEW.control_revision = OLD.control_revision
              AND (NEW.paused != OLD.paused OR NEW.archived != OLD.archived OR
                   (NEW.status != OLD.status AND NEW.status IN ('done', 'cancelled')))
            BEGIN
              UPDATE tickets SET control_revision = control_revision + 1 WHERE id = NEW.id;
            END;",
    )?;
    conn.execute(
        "UPDATE tickets SET goal_revision = 1
         WHERE goal_revision = 0 AND completion_policy = 'verified-pull-request'",
        [],
    )?;
    {
        let mut missing = conn.prepare(
            "SELECT t.* FROM tickets t WHERE t.goal_revision > 0 AND NOT EXISTS(
                SELECT 1 FROM bot_outcome_goals g WHERE g.ticket_id = t.id AND g.revision = t.goal_revision
            )",
        )?;
        for ticket in missing.query_map([], read_ticket_row)? {
            remember_goal(conn, &ticket?)?;
        }
    }
    Ok(())
}

/// Drop the old `grant_revision` column from a ledger written by the
/// grant-based pilot, keeping every in-flight action row intact.
fn migrate_actions_table(conn: &Connection) -> Result<()> {
    let mut statement = conn.prepare("PRAGMA table_info(bot_outcome_actions)")?;
    let columns = statement
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if columns.is_empty() || !columns.iter().any(|name| name == "grant_revision") {
        return Ok(());
    }
    drop(statement);
    conn.execute_batch(
        "ALTER TABLE bot_outcome_actions RENAME TO bot_outcome_actions_legacy;
         CREATE TABLE bot_outcome_actions (
            attempt_key TEXT PRIMARY KEY REFERENCES ticket_dispatches(attempt_key) ON DELETE CASCADE,
            ticket_id TEXT NOT NULL REFERENCES tickets(id) ON DELETE CASCADE,
            goal_revision INTEGER NOT NULL,
            control_revision INTEGER NOT NULL,
            kind TEXT NOT NULL,
            target TEXT NOT NULL,
            downstream_id TEXT NOT NULL UNIQUE,
            phase TEXT NOT NULL,
            UNIQUE(ticket_id, goal_revision, kind, target)
         );
         INSERT INTO bot_outcome_actions
            (attempt_key, ticket_id, goal_revision, control_revision, kind, target, downstream_id, phase)
            SELECT attempt_key, ticket_id, goal_revision, control_revision, kind, target, downstream_id, phase
            FROM bot_outcome_actions_legacy;
         DROP TABLE bot_outcome_actions_legacy;",
    )?;
    Ok(())
}

#[derive(Debug, PartialEq, Eq)]
pub enum TriageClaim {
    Started(i64),
    Existing(Option<String>),
    Exhausted,
    Stale,
}

const TRIAGE_RUNS_PER_GOAL: u32 = 3;

impl BotStore {
    pub fn claim_delivery_triage(
        &self, ticket: &Ticket, head: &str, base: &str, model: &str,
    ) -> Result<TriageClaim> {
        use nia_proto::change_request_assessment::valid_head_oid;
        if !valid_head_oid(head) || !valid_head_oid(base) {
            return Ok(TriageClaim::Stale);
        }
        self.with(|conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            if !triage_target_is_current(&tx, ticket)? {
                return Ok(TriageClaim::Stale);
            }
            let existing = tx.query_row(
                "SELECT recommendation FROM bot_outcome_triages WHERE ticket_id = ?1 AND
                   goal_revision = ?2 AND control_revision = ?3 AND result_revision = ?4
                   AND head = ?5 AND base = ?6",
                params![ticket.id, ticket.goal_revision, ticket.control_revision,
                    ticket.result_revision, head, base],
                |row| row.get::<_, Option<String>>(0),
            ).optional()?;
            if let Some(existing) = existing {
                return Ok(TriageClaim::Existing(existing));
            }
            if model.is_empty() {
                return Ok(TriageClaim::Exhausted);
            }
            let used: u32 = tx.query_row(
                "SELECT COUNT(*) FROM bot_outcome_triages WHERE ticket_id = ?1 AND goal_revision = ?2",
                params![ticket.id, ticket.goal_revision],
                |row| row.get(0),
            )?;
            if used >= TRIAGE_RUNS_PER_GOAL {
                return Ok(TriageClaim::Exhausted);
            }
            tx.execute(
                "INSERT INTO bot_outcome_triages (ticket_id, goal_revision, control_revision,
                   result_revision, head, base, model, started_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![ticket.id, ticket.goal_revision, ticket.control_revision,
                    ticket.result_revision, head, base, model, Utc::now().timestamp()],
            )?;
            let id = tx.last_insert_rowid();
            tx.commit()?;
            Ok(TriageClaim::Started(id))
        })
    }

    pub fn finish_delivery_triage(
        &self, ticket: &Ticket, id: i64, recommendation: Option<&str>,
    ) -> Result<bool> {
        self.with(|conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            if !triage_target_is_current(&tx, ticket)? {
                return Ok(false);
            }
            let changed = tx.execute(
                "UPDATE bot_outcome_triages SET finished_at = ?1, recommendation = ?2
                 WHERE id = ?3 AND ticket_id = ?4 AND goal_revision = ?5 AND control_revision = ?6
                   AND result_revision = ?7 AND finished_at IS NULL",
                params![Utc::now().timestamp(), recommendation, id, ticket.id, ticket.goal_revision,
                    ticket.control_revision, ticket.result_revision],
            )?;
            tx.commit()?;
            Ok(changed == 1)
        })
    }
}

fn triage_target_is_current(conn: &Connection, ticket: &Ticket) -> Result<bool> {
    let current = conn.query_row(
        "SELECT * FROM tickets WHERE id = ?1", [&ticket.id], read_ticket_row,
    ).optional()?;
    Ok(current.as_ref().is_some_and(|current| verified_target_matches(current, ticket))
        && !has_unsettled_dispatch(conn, &ticket.id)?
        && unresolved_action(conn, &ticket.id)?.is_none())
}

pub(super) fn remember_goal(conn: &Connection, ticket: &Ticket) -> Result<()> {
    if ticket.goal_revision != 0 {
        let spec = serde_json::json!({
            "kind": ticket.completion_policy,
            "project": ticket.project,
            "brief": ticket.brief,
            "acceptance": ticket.done_means,
            "requires": ["same-repository-pull-request", "current-head-checks", "mergeable"],
        });
        conn.execute(
            "INSERT INTO bot_outcome_goals(ticket_id, revision, spec) VALUES (?1, ?2, ?3)",
            params![ticket.id, ticket.goal_revision, spec.to_string()],
        )?;
    }
    Ok(())
}

/// A stored merge risk review for one ticket revision. `verdict` is `None`
/// while the model call is in flight; `merge_state` records what happened
/// after a `safe` verdict.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeReviewRecord {
    pub verdict: Option<String>,
    pub concerns: String,
    pub merge_state: Option<String>,
    pub merge_note: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MergeReviewClaim {
    Started,
    InFlight,
    Existing(MergeReviewRecord),
    Stale,
}

/// An in-flight review older than this is treated as interrupted (engine
/// restart) and may be claimed again.
const MERGE_REVIEW_INFLIGHT_SECONDS: i64 = 180;

/// Whether this Bot currently allows automatic conflict resolution and
/// merging of verified pull requests. A paused Bot never acts.
pub(super) fn auto_merge_enabled(conn: &Connection, bot_id: &str) -> Result<bool> {
    Ok(conn
        .query_row(
            "SELECT auto_merge_pr != 0 AND paused = 0 FROM bots WHERE id = ?1",
            [bot_id],
            |row| row.get(0),
        )
        .optional()?
        .unwrap_or(false))
}

impl BotStore {
    pub fn claim_merge_review(
        &self, ticket: &Ticket, head: &str, base: &str, model: &str,
    ) -> Result<MergeReviewClaim> {
        use nia_proto::change_request_assessment::valid_head_oid;
        if !valid_head_oid(head) || !valid_head_oid(base) {
            return Ok(MergeReviewClaim::Stale);
        }
        self.with(|conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            if !triage_target_is_current(&tx, ticket)? {
                return Ok(MergeReviewClaim::Stale);
            }
            let existing = tx
                .query_row(
                    "SELECT verdict, concerns, merge_state, merge_note, started_at
                     FROM bot_merge_reviews
                     WHERE ticket_id = ?1 AND result_revision = ?2 AND head = ?3 AND base = ?4",
                    params![ticket.id, ticket.result_revision, head, base],
                    |row| {
                        Ok((
                            row.get::<_, Option<String>>(0)?,
                            row.get::<_, String>(1)?,
                            row.get::<_, Option<String>>(2)?,
                            row.get::<_, String>(3)?,
                            row.get::<_, i64>(4)?,
                        ))
                    },
                )
                .optional()?;
            let now = Utc::now().timestamp();
            if let Some((verdict, concerns, merge_state, merge_note, started_at)) = existing {
                if verdict.is_some() {
                    return Ok(MergeReviewClaim::Existing(MergeReviewRecord {
                        verdict,
                        concerns,
                        merge_state,
                        merge_note,
                    }));
                }
                if started_at.saturating_add(MERGE_REVIEW_INFLIGHT_SECONDS) > now {
                    return Ok(MergeReviewClaim::InFlight);
                }
                tx.execute(
                    "UPDATE bot_merge_reviews SET model = ?5, started_at = ?6
                     WHERE ticket_id = ?1 AND result_revision = ?2 AND head = ?3 AND base = ?4
                       AND verdict IS NULL",
                    params![ticket.id, ticket.result_revision, head, base, model, now],
                )?;
                tx.commit()?;
                return Ok(MergeReviewClaim::Started);
            }
            tx.execute(
                "INSERT INTO bot_merge_reviews
                     (ticket_id, result_revision, head, base, model, started_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![ticket.id, ticket.result_revision, head, base, model, now],
            )?;
            tx.commit()?;
            Ok(MergeReviewClaim::Started)
        })
    }

    pub fn finish_merge_review(
        &self, ticket: &Ticket, head: &str, base: &str, verdict: &str, concerns: &str,
    ) -> Result<bool> {
        if !matches!(verdict, "safe" | "risky") {
            return Err(StoreError::Invalid("unknown merge review verdict".into()));
        }
        self.with(|conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            if !triage_target_is_current(&tx, ticket)? {
                return Ok(false);
            }
            let changed = tx.execute(
                "UPDATE bot_merge_reviews SET verdict = ?5, concerns = ?6
                 WHERE ticket_id = ?1 AND result_revision = ?2 AND head = ?3 AND base = ?4
                   AND verdict IS NULL",
                params![ticket.id, ticket.result_revision, head, base, verdict, concerns],
            )?;
            tx.commit()?;
            Ok(changed == 1)
        })
    }

    pub fn record_merge_result(
        &self,
        ticket_id: &str,
        result_revision: u64,
        head: &str,
        base: &str,
        merged: bool,
        note: &str,
    ) -> Result<bool> {
        self.with(|conn| {
            Ok(conn.execute(
                "UPDATE bot_merge_reviews SET merge_state = ?5, merge_note = ?6
                 WHERE ticket_id = ?1 AND result_revision = ?2 AND head = ?3 AND base = ?4
                   AND merge_state IS NULL",
                params![
                    ticket_id,
                    result_revision,
                    head,
                    base,
                    if merged { "merged" } else { "failed" },
                    note
                ],
            )? == 1)
        })
    }
}

impl BotStore {
    pub fn outcome_attempt_count(&self, ticket_id: &str, goal_revision: u64) -> Result<u32> {
        self.with(|conn| count_repairs(conn, ticket_id, goal_revision))
    }

    pub fn control_outcome(
        &self, ticket_id: &str, goal_revision: u64, control_revision: u64, command: OutcomeControl,
    ) -> Result<Ticket> {
        self.with(|conn| {
            let transaction = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let current = transaction.query_row("SELECT * FROM tickets WHERE id = ?1", [ticket_id], read_ticket_row)
                .optional()?.ok_or_else(|| StoreError::NoSuchTicket(ticket_id.into()))?;
            if current.goal_revision == 0 || current.goal_revision != goal_revision || current.control_revision != control_revision {
                return Err(StoreError::Invalid("outcome changed; refresh before editing".into()));
            }
            let busy = has_unsettled_dispatch(&transaction, ticket_id)?;
            let now = Utc::now();
            if let OutcomeControl::ResolveAction { attempt_key, note } = &command {
                let note = note.trim();
                if busy || note.is_empty() || note.chars().count() > 2_000 {
                    return Err(StoreError::Invalid("wait for the worker to settle and describe what was checked (1–2000 characters)".into()));
                }
                let changed = transaction.execute(
                    "UPDATE bot_outcome_actions SET phase = 'owner-resolved'
                     WHERE ticket_id = ?1 AND attempt_key = ?2
                       AND phase IN ('outcome-unknown', 'delivered-unsettled')",
                    params![ticket_id, attempt_key],
                )?;
                if changed == 0 {
                    return Err(StoreError::Invalid("action is not awaiting reconciliation".into()));
                }
                transaction.execute(
                    "UPDATE tickets SET control_revision = control_revision + 1, updated_at = ?2,
                         paused = CASE WHEN status IN ('done', 'cancelled') THEN paused ELSE 1 END,
                         status = CASE WHEN status IN ('done', 'cancelled') THEN status ELSE 'waiting' END,
                         control_stage = CASE WHEN status IN ('done', 'cancelled') THEN 'closed' ELSE 'open' END,
                         need_kind = CASE WHEN status IN ('done', 'cancelled') THEN need_kind ELSE 'unblock' END,
                         need_source = CASE WHEN status IN ('done', 'cancelled') THEN need_source ELSE 'policy' END,
                         need_note = CASE WHEN status IN ('done', 'cancelled') THEN need_note
                                          ELSE '已记录核对结果。要恢复自动处理，请明确继续。' END,
                         need_question = NULL, need_options = NULL, need_expires_at = NULL
                     WHERE id = ?1",
                    params![ticket_id, now.timestamp()],
                )?;
                let next = transaction.query_row("SELECT * FROM tickets WHERE id = ?1", [ticket_id], read_ticket_row)?;
                insert_event(&transaction, &TicketEvent {
                    id: 0, ticket_id: ticket_id.into(), at: now, kind: "outcome-control".into(), actor: "owner".into(),
                    data: serde_json::json!({ "command": OutcomeControl::ResolveAction {
                        attempt_key: attempt_key.clone(), note: note.to_owned(),
                    }, "goalRevision": next.goal_revision,
                        "controlRevision": next.control_revision, "status": next.status }),
                })?;
                transaction.commit()?;
                return Ok(next);
            }
            if current.archived || current.status.is_closed() != matches!(command, OutcomeControl::Reopen) {
                return Err(StoreError::Invalid("command does not apply to this outcome".into()));
            }
            let unresolved = unresolved_action(&transaction, ticket_id)?.is_some();
            let (status, paused, reset) = match &command {
                OutcomeControl::Pause => (TicketStatus::Waiting, true, false),
                OutcomeControl::Resume if current.paused && !busy && !unresolved => {
                    let status = if current.result.as_ref().is_some_and(|result| result.has_real_pull_request()) {
                        TicketStatus::Waiting
                    } else {
                        TicketStatus::Todo
                    };
                    (status, false, false)
                }
                OutcomeControl::Cancel => (TicketStatus::Cancelled, true, false),
                OutcomeControl::Reopen if !busy && !unresolved => (TicketStatus::Todo, false, true),
                OutcomeControl::AmendGoal { brief, done_means } if !busy && !unresolved
                    && !brief.trim().is_empty() && !done_means.trim().is_empty() => {
                    (TicketStatus::Todo, false, true)
                }
                _ => return Err(StoreError::Invalid("wait for the worker to settle and supply explicit acceptance".into())),
            };
            let (brief, acceptance) = match &command {
                OutcomeControl::AmendGoal { brief, done_means } => (brief, done_means),
                _ => (&current.brief, &current.done_means),
            };
            let waiting = status == TicketStatus::Waiting;
            transaction.execute(
                "UPDATE tickets SET goal_revision = goal_revision + ?2,
                     control_revision = control_revision + 1,
                     brief = ?3, done_means = ?4, paused = ?5, status = ?6,
                     control_stage = ?7, result = CASE WHEN ?2 THEN NULL ELSE result END,
                     result_revision = result_revision + ?2, review_pending = 0,
                     attempt = CASE WHEN ?2 THEN 0 ELSE attempt END,
                     worker_chat_id = CASE WHEN ?2 THEN NULL ELSE worker_chat_id END,
                     last_seq = CASE WHEN ?2 THEN 0 ELSE last_seq END,
                     need_kind = ?8, need_note = ?9, need_source = ?10,
                     need_question = NULL, need_options = NULL, need_expires_at = NULL,
                     closed_at = ?11, updated_at = ?12
                 WHERE id = ?1",
                params![ticket_id, reset, brief, acceptance, paused, status.as_str(),
                    super::control_stage_for(status).as_str(),
                    waiting.then_some(if paused { "unblock" } else { "external" }),
                    waiting.then_some(if paused { "已暂停自动处理" } else { "等待重新核验交付" }),
                    if paused { "policy" } else { "delivery" },
                    status.is_closed().then_some(now.timestamp()), now.timestamp()],
            )?;
            let next = transaction.query_row("SELECT * FROM tickets WHERE id = ?1", [ticket_id], read_ticket_row)?;
            if reset {
                remember_goal(&transaction, &next)?;
                transaction.execute("DELETE FROM bot_worker_snapshots WHERE ticket_id = ?1", [ticket_id])?;
            }
            insert_event(&transaction, &TicketEvent {
                id: 0, ticket_id: ticket_id.into(), at: now, kind: "outcome-control".into(), actor: "owner".into(),
                data: serde_json::json!({ "command": command, "goalRevision": next.goal_revision,
                    "controlRevision": next.control_revision, "status": status,
                    "previousWorker": reset.then_some(current.worker_chat_id).flatten() }),
            })?;
            transaction.commit()?;
            Ok(next)
        })
    }

    pub fn begin_outcome_action(&self, expected: &Ticket, attempt_key: &str) -> Result<bool> {
        self.with(|conn| {
            let transaction = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            if !action_allowed(&transaction, expected, attempt_key)? {
                return Ok(false);
            }
            let changed = transaction.execute(
                "UPDATE bot_outcome_actions SET phase = 'sending' WHERE attempt_key = ?1 AND phase = 'claimed'",
                [attempt_key],
            )?;
            transaction.commit()?;
            Ok(changed == 1)
        })
    }

    pub fn mark_outcome_action_sent(&self, attempt_key: &str) -> Result<()> {
        self.with(|conn| {
            conn.execute(
                "UPDATE bot_outcome_actions SET phase = 'sent'
                 WHERE attempt_key = ?1 AND phase = 'sending'",
                [attempt_key],
            )?;
            Ok(())
        })
    }

    pub fn unresolved_outcome_action(&self, ticket_id: &str) -> Result<Option<(String, bool)>> {
        self.with(|conn| unresolved_action(conn, ticket_id))
    }

    pub fn pending_outcome_receipts(&self) -> Result<Vec<(String, String, String)>> {
        self.with(|conn| {
            let mut query = conn.prepare(
                "SELECT a.attempt_key, d.worker_chat_id, a.downstream_id
                 FROM bot_outcome_actions a JOIN ticket_dispatches d USING (attempt_key)
                 WHERE a.phase = 'outcome-unknown' AND d.worker_chat_id IS NOT NULL
                   AND d.state NOT IN ('claimed', 'dispatched')",
            )?;
            Ok(query.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
                .collect::<rusqlite::Result<_>>()?)
        })
    }

    pub fn confirm_outcome_receipt(&self, attempt_key: &str) -> Result<bool> {
        self.with(|conn| {
            Ok(conn.execute(
                "UPDATE bot_outcome_actions SET phase = 'delivered-unsettled'
                 WHERE attempt_key = ?1 AND phase = 'outcome-unknown'",
                [attempt_key],
            )? == 1)
        })
    }
}

pub(super) fn count_repairs(conn: &Connection, ticket_id: &str, goal_revision: u64) -> Result<u32> {
    Ok(conn.query_row(
        "SELECT COUNT(*) FROM ticket_dispatches d LEFT JOIN bot_outcome_actions a USING (attempt_key)
         WHERE d.ticket_id = ?1 AND COALESCE(a.goal_revision, 1) = ?2
           AND d.event_id LIKE 'delivery-conflict:%'",
        params![ticket_id, goal_revision], |row| row.get(0),
    )?)
}

pub(super) fn settle_action_for_dispatch(conn: &Connection, attempt_key: &str, state: &str) -> Result<()> {
    conn.execute(
        "UPDATE bot_outcome_actions SET phase = CASE
             WHEN ?2 = 'finished' THEN 'settled'
             WHEN phase = 'claimed' THEN 'not-sent'
             WHEN phase = 'sent' THEN 'delivered-unsettled'
             ELSE 'outcome-unknown' END
         WHERE attempt_key = ?1 AND phase IN ('claimed', 'sending', 'sent')
           AND EXISTS(SELECT 1 FROM ticket_dispatches WHERE attempt_key = ?1 AND state = ?2)",
        params![attempt_key, state],
    )?;
    Ok(())
}

pub(super) fn action_allowed(conn: &Connection, expected: &Ticket, attempt_key: &str) -> Result<bool> {
    let current = conn.query_row("SELECT * FROM tickets WHERE id = ?1", [&expected.id], read_ticket_row)
        .optional()?;
    let Some(current) = current.filter(|current| verified_target_matches(current, expected)) else {
        return Ok(false);
    };
    let kind: Option<String> = conn.query_row(
        "SELECT kind FROM bot_outcome_actions WHERE ticket_id = ?1 AND attempt_key = ?2",
        params![expected.id, attempt_key], |row| row.get(0),
    ).optional()?;
    if kind.as_deref() != Some("repair-conflicts") {
        return Ok(false);
    }
    if !auto_merge_enabled(conn, &current.bot_id)? {
        return Ok(false);
    }
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM bot_outcome_actions a
         JOIN ticket_dispatches d USING (attempt_key) JOIN bots b ON b.id = d.bot_id
         WHERE a.ticket_id = ?1 AND a.attempt_key = ?2 AND d.state = ?3
           AND b.paused = 0 AND a.goal_revision = ?4
           AND a.control_revision = ?5 AND a.phase = 'claimed')",
        params![expected.id, attempt_key, DISPATCH_DISPATCHED,
            current.goal_revision, current.control_revision],
        |row| row.get(0),
    )?)
}

#[cfg(test)]
mod tests {
    use super::super::tests as fixtures;
    use super::*;
    use crate::DISPATCH_FINISHED;
    use nia_proto::bot::{TicketCompletionPolicy, TicketResult};

    fn fixture() -> (BotStore, Ticket) {
        let store = fixtures::store();
        let mut bot = fixtures::bot("bot_1", "Outcome");
        bot.policy.auto_merge_pr = true;
        store.upsert_bot(&bot).unwrap();
        let mut new = fixtures::ticket("verified goal");
        new.completion_policy = TicketCompletionPolicy::VerifiedPullRequest;
        new.brief = "make change".into();
        new.done_means = "PR green".into();
        let ticket = store.create_ticket(&new).unwrap();
        fixtures::bind_verified_fixture(&store, &ticket, "worker");
        let ticket = store.ticket(&ticket.id).unwrap().unwrap();
        (store, ticket)
    }

    fn scoped(store: &BotStore, ticket: &Ticket) -> Ticket {
        store.record_resident_worker_result(&ticket, &TicketResult {
            summary: "opened".into(),
            pull_request: Some("https://github.com/acme/nia/pull/7".into()),
            ..Default::default()
        }).unwrap()
    }

    #[test]
    fn auto_merge_switch_is_persisted_per_bot_and_blocks_when_off_or_paused() {
        let (store, ticket) = fixture();
        let ticket = scoped(&store, &ticket);
        let duration = std::time::Duration::from_secs(90);
        let (first, second, third) = ("a".repeat(40), "b".repeat(40), "c".repeat(40));
        let base = "d".repeat(40);
        let granted = store.bot("bot_1").unwrap().unwrap().policy.auto_merge_pr;
        assert!(granted);
        let action = store.claim_delivery_continuation(&ticket, &first, &base, "test", duration)
            .unwrap().expect("auto merge allows a conflict repair");
        store.end_dispatch(&action.attempt_key, DISPATCH_FINISHED).unwrap();
        let mut disabled = store.bot("bot_1").unwrap().unwrap();
        disabled.policy.auto_merge_pr = false;
        store.upsert_bot(&disabled).unwrap();
        assert!(!store.bot("bot_1").unwrap().unwrap().policy.auto_merge_pr);
        assert!(store.claim_delivery_continuation(&ticket, &second, &base, "test", duration).unwrap().is_none());
        disabled.policy.auto_merge_pr = true;
        disabled.paused = true;
        store.upsert_bot(&disabled).unwrap();
        assert!(store.bot("bot_1").unwrap().unwrap().policy.auto_merge_pr);
        assert!(store.claim_delivery_continuation(&ticket, &third, &base, "test", duration).unwrap().is_none());
    }

    #[test]
    fn merge_review_is_claimed_once_and_records_verdict_and_result() {
        let (store, ticket) = fixture();
        let ticket = scoped(&store, &ticket);
        let (head, base) = ("a".repeat(40), "b".repeat(40));
        assert_eq!(store.claim_merge_review(&ticket, &head, &base, "model-a").unwrap(), MergeReviewClaim::Started);
        assert_eq!(store.claim_merge_review(&ticket, &head, &base, "model-a").unwrap(), MergeReviewClaim::InFlight);
        assert!(store.finish_merge_review(&ticket, &head, &base, "safe", "").unwrap());
        assert!(!store.finish_merge_review(&ticket, &head, &base, "risky", "x").unwrap());
        assert_eq!(
            store.claim_merge_review(&ticket, &head, &base, "model-b").unwrap(),
            MergeReviewClaim::Existing(MergeReviewRecord {
                verdict: Some("safe".into()),
                concerns: String::new(),
                merge_state: None,
                merge_note: String::new(),
            }),
        );
        assert!(store.record_merge_result(&ticket.id, ticket.result_revision, &head, &base, false, "blocked").unwrap());
        assert!(!store.record_merge_result(&ticket.id, ticket.result_revision, &head, &base, true, "").unwrap());
        let claimed = store.claim_merge_review(&ticket, &head, &base, "model-b").unwrap();
        assert!(matches!(
            claimed,
            MergeReviewClaim::Existing(MergeReviewRecord { merge_state: Some(ref state), ref merge_note, .. })
                if state == "failed" && merge_note == "blocked"
        ));
        let mut stale = ticket.clone();
        stale.result_revision += 1;
        assert_eq!(store.claim_merge_review(&stale, &head, &base, "model").unwrap(), MergeReviewClaim::Stale);
        assert!(store.finish_merge_review(&stale, &head, &base, "risky", "x").unwrap() == false);
    }

    #[test]
    fn control_revisions_fence_old_snapshots_and_amend_clears_the_old_goal() {
        let (store, ticket) = fixture();
        let ticket = scoped(&store, &ticket);
        assert!(store.control_outcome(&ticket.id, ticket.goal_revision, ticket.control_revision + 1,
            OutcomeControl::Pause).is_err());
        let paused = store.control_outcome(&ticket.id, ticket.goal_revision, ticket.control_revision,
            OutcomeControl::Pause).unwrap();
        assert!(paused.paused && paused.control_revision > ticket.control_revision);
        assert!(store.claim_delivery_continuation(&ticket, &"a".repeat(40), &"b".repeat(40), "test",
            std::time::Duration::from_secs(90)).unwrap().is_none());
        let resumed = store.control_outcome(&paused.id, paused.goal_revision, paused.control_revision,
            OutcomeControl::Resume).unwrap();
        assert!(!resumed.paused);
        assert!(store.claim_delivery_continuation(&ticket, &"a".repeat(40), &"b".repeat(40), "test",
            std::time::Duration::from_secs(90)).unwrap().is_none(), "old control revision is stale");
        let amended = store.control_outcome(&resumed.id, resumed.goal_revision, resumed.control_revision,
            OutcomeControl::AmendGoal { brief: "new brief".into(), done_means: "new acceptance".into() }).unwrap();
        assert_eq!(amended.goal_revision, resumed.goal_revision + 1);
        assert_eq!(amended.done_means, "new acceptance");
        assert!(amended.result.is_none());
        let result = amended.result.clone().unwrap_or_default();
        assert!(store.complete_verified_pull_request(&ticket, &result, (&"a".repeat(40), &"b".repeat(40))).is_err());
        assert!(store.control_outcome(&amended.id, resumed.goal_revision, resumed.control_revision,
            OutcomeControl::Cancel).is_err(), "amended snapshot is stale");
    }
}
