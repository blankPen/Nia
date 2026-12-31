//! The concurrency gate: which queued ticket starts now.
//!
//! The scheduler visits the oldest queued tickets first. The ledger claim
//! enforces capacity and ownership in the same transaction, even when the
//! supervisor and an immediate dispatch race.


use crate::bot::BotDeps;
use crate::bot::dispatch::DispatchOutcome;

pub(super) fn foreground_busy(deps: &BotDeps, limit: usize) -> bool {
    deps.sessions.chats_with_work().into_iter()
        .filter(|chat| deps.sessions.session_status(chat).is_some_and(|session| {
            session.status == nia_proto::SessionStatus::Working
        }))
        .filter(|chat| {
            matches!(deps.bot.store().ticket_for_worker_chat(chat), Ok(None))
                && matches!(deps.bot.store().task_for_chat(chat), Ok(None))
        })
        .take(limit)
        .count() >= limit
}

/// Dispatch every ticket that fits. Returns the ticket ids started.
///
/// A ticket that fails to dispatch goes back to `todo` (or to `waiting` once
/// its attempts run out) and is not retried in the same pass — otherwise a
/// broken worktree would spin here.
pub async fn dispatch_queued(deps: &BotDeps) -> Vec<String> {
    let event_id = crate::bot::lease::new_event_id("sched");
    dispatch_queued_for(deps, &event_id).await
}

/// Dispatch every ticket that fits, for one trigger.
///
/// `event_id` names the trigger. The same trigger arriving twice is the same
/// dispatch: the second pass finds the tickets already claimed and starts
/// nothing.
pub async fn dispatch_queued_for(deps: &BotDeps, event_id: &str) -> Vec<String> {
    let store = deps.bot.store();
    let mut started = Vec::new();

    // Attempts nobody is holding any more are recovered before anything new
    // starts: a ticket whose worker never existed goes back to the queue,
    // and one whose worker may still be running waits for a person. A lease
    // whose session is still alive is renewed instead of recovered: the
    // watcher may only have fallen behind its journal.
    crate::bot::lease::recover_stale_while(store, deps.bot.owner(), |lease| {
        lease
            .worker_chat_id
            .as_deref()
            .is_some_and(|chat_id| crate::bot::binder::worker_chat_is_active(deps, chat_id))
    });

    let queued = match store.queued_tickets() {
        Ok(queued) => queued,
        Err(error) => {
            tracing::warn!(target: "nia::bot", %error, "scheduler: ledger unreadable");
            crate::activity::error("bot", "scheduler.failed", "调度器读取任务队列失败")
                .trace(format!("dispatch-{event_id}"))
                .ok(false)
                .error(error.to_string())
                .emit();
            return started;
        }
    };
    let queued_count = queued.len();
    for ticket in queued {
        if foreground_busy(deps, 2) {
            break;
        }
        if crate::bot::binder::worker_is_active(deps, &ticket) {
            continue;
        }
        match crate::bot::dispatch::dispatch_ticket_for(deps, &ticket.id, event_id).await {
            Ok(DispatchOutcome::Started(_)) => started.push(ticket.id),
            Ok(DispatchOutcome::Taken | DispatchOutcome::Deferred) => {}
            Err(error) => {
                tracing::warn!(target: "nia::bot", ticket = %ticket.id, %error, "dispatch failed");
                let _ = crate::bot::dispatch::note_failure(deps, &ticket, &error.to_string());
            }
        }
    }
    crate::activity::info(
        "bot",
        "scheduler.dispatch",
        if started.is_empty() {
            format!("调度巡检：{queued_count} 个排队工单，本轮未启动新执行器")
        } else {
            format!("调度巡检：启动 {} 个执行器 ({})", started.len(), started.join(", "))
        },
    )
    .trace(format!("dispatch-{event_id}"))
    .data(serde_json::json!({
        "eventId": event_id,
        "queued": queued_count,
        "started": started,
    }))
    .emit();
    started
}
