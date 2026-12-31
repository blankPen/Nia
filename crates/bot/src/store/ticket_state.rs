use rusqlite::{OptionalExtension, TransactionBehavior, params};

use super::{
    BotStore, DISPATCH_CLAIMED, DISPATCH_DISPATCHED, DISPATCH_FAILED, DispatchLease, Need, Result,
    StoreError, Ticket, TicketCompletionPolicy, TicketEvent, TicketStatus, Utc, WorktreeRef,
    control_stage_for, insert_event, lease_delta, outcome, read_ticket_row,
};

pub(super) fn require_current_state(current: &Ticket, expected: Option<&Ticket>) -> Result<()> {
    match expected {
        Some(expected) if current != expected => Err(StoreError::Invalid(
            "ticket changed; read it again before changing its state".into(),
        )),
        None if current.completion_policy == TicketCompletionPolicy::VerifiedPullRequest => Err(
            StoreError::Invalid("verified state changes require a current ticket snapshot".into()),
        ),
        _ => Ok(()),
    }
}

pub(super) enum FailedWorker<'a> {
    Keep,
    Detach(Option<&'a WorktreeRef>),
}

fn end_current_lease(
    conn: &rusqlite::Connection,
    lease: &DispatchLease,
    state: &str,
) -> Result<bool> {
    let changed = conn.execute(
        "UPDATE ticket_dispatches SET state = ?2, updated_at = ?3
         WHERE attempt_key = ?1 AND ticket_id = ?4 AND owner = ?5
           AND heartbeat_at = ?6 AND state = ?7 AND worker_chat_id IS ?8
           AND lease_expires_at = ?9",
        params![
            lease.attempt_key,
            state,
            Utc::now().timestamp(),
            lease.ticket_id,
            lease.owner,
            lease.heartbeat_at.timestamp(),
            lease.state,
            lease.worker_chat_id,
            lease.lease_expires_at.timestamp()
        ],
    )?;
    if changed == 1 {
        outcome::settle_action_for_dispatch(conn, &lease.attempt_key, state)?;
    }
    Ok(changed == 1)
}

impl BotStore {
    pub(super) fn end_stale_dispatch(&self, lease: &DispatchLease, state: &str) -> Result<bool> {
        self.with(|conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let ended = end_current_lease(&tx, lease, state)?;
            tx.commit()?;
            Ok(ended)
        })
    }

    pub fn bind_dispatch_worker(
        &self,
        claim: &DispatchLease,
        chat_id: &str,
        worktree: Option<&WorktreeRef>,
        lease: std::time::Duration,
    ) -> Result<bool> {
        self.with(|conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let now = Utc::now();
            let taken = tx.execute(
                "UPDATE ticket_dispatches
                 SET state = ?2, worker_chat_id = ?3, heartbeat_at = ?4, updated_at = ?4, lease_expires_at = ?5
                 WHERE attempt_key = ?1 AND ticket_id = ?6 AND owner = ?7 AND state = ?8
                   AND lease_expires_at > ?4
                   AND EXISTS (SELECT 1 FROM tickets
                       WHERE tickets.id = ?6 AND tickets.status = 'running' AND tickets.control_stage = 'open'
                         AND tickets.paused = 0 AND tickets.archived = 0)",
                params![claim.attempt_key, DISPATCH_DISPATCHED, chat_id, now.timestamp(),
                    (now + lease_delta(lease)).timestamp(), claim.ticket_id, claim.owner, DISPATCH_CLAIMED],
            )?;
            if taken != 1 {
                return Ok(false);
            }
            tx.execute(
                "UPDATE tickets SET worker_chat_id = ?2, worktree_path = ?3, worktree_branch = ?4,
                    last_seq = CASE WHEN worker_chat_id = ?2 THEN last_seq ELSE 0 END, updated_at = ?5
                 WHERE id = ?1",
                params![claim.ticket_id, chat_id, worktree.map(|tree| &tree.path),
                    worktree.map(|tree| &tree.branch), now.timestamp()],
            )?;
            tx.commit()?;
            Ok(true)
        })
    }

    pub(super) fn record_ticket_failure(
        &self,
        expected: &Ticket,
        need: Option<Need>,
        worker: FailedWorker<'_>,
        reason: &str,
        lease: Option<(&DispatchLease, &str)>,
    ) -> Result<Option<Ticket>> {
        self.with(|conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let current = tx.query_row(
                "SELECT * FROM tickets WHERE id = ?1", [&expected.id], read_ticket_row,
            ).optional()?;
            let Some(current) = current.filter(|current| {
                current == expected && !current.status.is_closed() && !current.paused && !current.archived
            }) else { return Ok(None); };
            if lease.is_none() && super::has_unsettled_dispatch(&tx, &current.id)? {
                return Ok(None);
            }
            let status = if need.is_some() { TicketStatus::Waiting } else { TicketStatus::Todo };
            let attempt = current.attempt.saturating_add(1);
            let now = Utc::now();
            if let Some((lease, end_state)) = lease {
                if lease.ticket_id != current.id
                    || !matches!(lease.state.as_str(), DISPATCH_CLAIMED | DISPATCH_DISPATCHED)
                    || !end_current_lease(&tx, lease, end_state)?
                {
                    return Ok(None);
                }
            }
            let detach = matches!(worker, FailedWorker::Detach(_));
            let worktree = match worker {
                FailedWorker::Detach(Some(worktree)) => Some(worktree),
                _ => current.worktree.as_ref(),
            };
            tx.execute(
                "UPDATE tickets SET status = ?2, control_stage = ?3, attempt = ?4,
                    worker_chat_id = CASE WHEN ?5 THEN NULL ELSE worker_chat_id END,
                    last_seq = CASE WHEN ?5 THEN 0 ELSE last_seq END,
                    worktree_path = ?6, worktree_branch = ?7, updated_at = ?8,
                    need_kind = ?9, need_source = 'policy', need_note = ?10,
                    need_question = ?11, need_options = NULL, need_expires_at = NULL,
                    need_responsible = 'owner', need_wake_condition = ?12, review_pending = 0
                 WHERE id = ?1",
                params![current.id, status.as_str(), control_stage_for(status).as_str(), attempt,
                    detach, worktree.map(|tree| &tree.path), worktree.map(|tree| &tree.branch),
                    now.timestamp(), need.as_ref().map(|need| need.kind.as_str()),
                    need.as_ref().map(|need| &need.note), need.as_ref().and_then(|need| need.question.as_ref()),
                    need.as_ref().map_or("supervisor patrol", |need| need.wake_condition.as_str())],
            )?;
            insert_event(&tx, &TicketEvent {
                id: 0, ticket_id: current.id.clone(), at: now, kind: "status".into(),
                actor: if lease.is_some_and(|(_, state)| state != DISPATCH_FAILED) { "recovery" } else { "auto" }.into(),
                data: serde_json::json!({ "from": current.status, "to": status,
                    "dispatchFailed": reason, "attempt": attempt, "reuseWorker": !detach, "need": need,
                    "attemptKey": lease.map(|(lease, _)| &lease.attempt_key) }),
            })?;
            let updated = tx.query_row("SELECT * FROM tickets WHERE id = ?1", [&current.id], read_ticket_row)?;
            if updated.completion_policy == TicketCompletionPolicy::VerifiedPullRequest
                && updated.status == TicketStatus::Waiting
            {
                super::notices::insert_verified_notice(&tx, &updated)?;
            }
            tx.commit()?;
            Ok(Some(updated))
        })
    }

    pub fn record_dispatch_failure(
        &self,
        expected: &Ticket,
        lease: Option<&DispatchLease>,
        worktree: Option<&WorktreeRef>,
        reason: &str,
    ) -> Result<Option<Ticket>> {
        let attempt = expected.attempt.saturating_add(1);
        let need = (crate::state::after_failure(attempt) == TicketStatus::Waiting)
            .then(|| crate::state::unblock_need(attempt, reason));
        self.record_ticket_failure(
            expected,
            need,
            FailedWorker::Detach(worktree),
            reason,
            lease.map(|lease| (lease, DISPATCH_FAILED)),
        )
    }

    pub fn record_worker_failure(
        &self,
        expected: &Ticket,
        lease: Option<&DispatchLease>,
        reason: &str,
    ) -> Result<Option<Ticket>> {
        let attempt = expected.attempt.saturating_add(1);
        let need = (expected.completion_policy == TicketCompletionPolicy::VerifiedPullRequest
            || crate::state::after_failure(attempt) == TicketStatus::Waiting)
            .then(|| crate::state::unblock_need(attempt, reason));
        self.record_ticket_failure(
            expected,
            need,
            FailedWorker::Keep,
            reason,
            lease.map(|lease| (lease, DISPATCH_FAILED)),
        )
    }
}
