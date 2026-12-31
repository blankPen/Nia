use std::{path::Path, time::Duration};

use nia_bot::{DISPATCH_LOST, DispatchLease};
use nia_proto::bot::{Ticket, TicketStatus};
use tokio::time::Instant;

use super::{BotDeps, binder, frontdesk, watcher};
use crate::EngineError;

const OBSERVATION_LIFETIME: Duration = Duration::from_secs(10);

pub(super) async fn checkout_allows_automatic_edit(
    deps: &BotDeps,
    ticket: &Ticket,
    head: &str,
) -> Result<bool, EngineError> {
    let Some(worktree) = ticket.worktree.as_ref() else {
        return Ok(false);
    };
    let path = Path::new(&worktree.path);
    let branch = deps
        .repos
        .git(&["symbolic-ref", "--short", "HEAD"], Some(path))
        .await;
    let local_head = deps
        .repos
        .git(&["rev-parse", "--verify", "HEAD"], Some(path))
        .await;
    let changes = deps
        .repos
        .git(
            &["status", "--porcelain", "--untracked-files=all"],
            Some(path),
        )
        .await;
    if matches!(branch, Ok(branch) if branch.trim() == worktree.branch)
        && matches!(local_head, Ok(local_head) if local_head.trim() == head)
        && matches!(changes, Ok(changes) if changes.trim().is_empty())
    {
        return Ok(true);
    }
    if deps.bot.store().pause_verified_for_worktree(
        ticket,
        "工作树有改动、分支或提交不一致，或无法核对状态。没有派发修复；请检查工作树后手动继续。",
    )? {
        deps.bot.notify();
    }
    Ok(false)
}

pub(super) async fn deliver(
    deps: &BotDeps,
    ticket: &Ticket,
    chat_id: &str,
    action: DispatchLease,
    observed: Instant,
    prompt: &str,
) -> Result<(), EngineError> {
    let store = deps.bot.store();
    let cursor = deps.sessions.journal_seq(chat_id);
    let message_id = format!("{}{}", frontdesk::OUTCOME_WAKE, action.attempt_key);
    let sent = deps
        .doc_host
        .deliver_wake_if(chat_id, &message_id, prompt, || {
            observed.elapsed() <= OBSERVATION_LIFETIME
                && !binder::worker_is_active(deps, ticket)
                && store
                    .begin_outcome_action(ticket, &action.attempt_key)
                    .unwrap_or(false)
        })
        .await;

    if matches!(sent, Ok(true)) {
        store.mark_outcome_action_sent(&action.attempt_key)?;
        watcher::spawn(
            deps.clone(),
            ticket.id.clone(),
            chat_id.to_owned(),
            action.attempt_key,
            None,
            Some(cursor),
        );
        if store.ticket(&ticket.id)?.is_some_and(|current| {
            current.worker_chat_id.as_deref() == Some(chat_id)
                && (current.paused || current.status == TicketStatus::Cancelled)
        }) {
            let _ = deps.sessions.interrupt(chat_id).await;
        }
    } else {
        store.end_dispatch(&action.attempt_key, DISPATCH_LOST)?;
        if store.unresolved_outcome_action(&ticket.id)?.is_none() {
            store.record_verified_wait(ticket, "发出前条件已变，未执行自动续作", true)?;
        }
    }
    deps.bot.notify();
    sent.map(|_| ())
}
