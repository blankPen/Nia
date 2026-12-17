//! Watching a worker session: what its stream says about the ticket.
//!
//! The worker does not report in: it is an ordinary chat, and its `Done`
//! event, its questions and its approval requests are the facts. This module
//! turns those facts into ticket status — the Bot main session reads the
//! ticket instead of asking the worker.
//!
//! Watching is also what keeps the dispatch alive. The watcher says the
//! worker is still there every half minute; a worker that stops saying so
//! lets its lease run out, and a lease that ran out is a stale attempt that
//! recovery can act on.

use std::collections::HashMap;

use nia_proto::agent::{DoneStatus, ToolCall};
use nia_proto::bot::{Need, NeedKind, TicketResult, TicketStatus};
use crate::JournaledEvent;
use nia_proto::AgentEvent;
use tokio::sync::broadcast;

use crate::bot::BotDeps;
use crate::bot::lease;

/// How long a worker whose turn was interrupted has to come back before it
/// counts as gone.
///
/// An interrupt is not proof the worker stopped: the engine's own progress
/// nudge aborts the worker's turn the same way the person stopping the chat
/// does, and the worker carries on with its next turn. The watcher waits
/// this long for that next event; a worker that never comes back is put
/// back in the queue the old way.
const INTERRUPT_GRACE: std::time::Duration = std::time::Duration::from_secs(120);

/// What one worker event asks of the watch loop.
enum Watched {
    /// Keep watching.
    Continue,
    /// The worker's turn was interrupted while its lease is still alive:
    /// keep watching, and give it [`INTERRUPT_GRACE`] to pick up again.
    Interrupted,
    /// Nothing more is coming for this ticket.
    Finished,
}

/// What the worker has left behind so far, read off its own event stream.
///
/// The stream is the only place the evidence lives — harnesses rarely fill in
/// `Done.result`, so the text it wrote, the commands it ran and the files it
/// touched are gathered here as they go by.
#[derive(Default)]
struct Evidence {
    text: String,
    commands: Vec<String>,
    checks: Vec<String>,
    changed_files: Vec<String>,
    /// Command by tool-call id, so a ToolResult can be attributed to it.
    running: HashMap<String, String>,
}

impl Evidence {
    fn observe(&mut self, event: &AgentEvent) {
        match event {
            AgentEvent::TextDelta { text } => self.text.push_str(text),
            AgentEvent::ToolCall { id, call } => match call {
                ToolCall::Exec { command } => {
                    if !self.commands.contains(command) {
                        self.commands.push(command.clone());
                    }
                    self.running.insert(id.clone(), command.clone());
                }
                ToolCall::WriteFile { path, .. }
                | ToolCall::EditFile { path, .. }
                | ToolCall::ApplyPatch { path: Some(path) } => {
                    if !self.changed_files.contains(path) {
                        self.changed_files.push(path.clone());
                    }
                }
                _ => {}
            },
            AgentEvent::ToolResult {
                id,
                is_error,
                exit_code,
                ..
            } => {
                if let Some(command) = self.running.remove(id) {
                    let passed = !is_error && exit_code.map_or(true, |code| code == 0);
                    if passed && !self.checks.iter().any(|check| check.contains(&command)) {
                        self.checks.push(format!("{command}: passed"));
                    }
                }
            }
            _ => {}
        }
    }

    /// The auditable result: what the worker said, plus what it did.
    fn into_result(&self, ticket: &nia_proto::bot::Ticket, report: Option<&str>) -> TicketResult {
        let summary = report
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| self.text.trim().to_string());
        TicketResult {
            // The ledger is the full record; only the message into the main
            // chat is shortened (see reporter.rs).
            summary,
            changed_files: self.changed_files.clone(),
            worktree: ticket.worktree.as_ref().map(|worktree| worktree.path.clone()),
            branch: ticket.worktree.as_ref().map(|worktree| worktree.branch.clone()),
            commands: self.commands.clone(),
            checks: self.checks.clone(),
            ..Default::default()
        }
    }
}

/// Follow one worker chat until it finishes.
///
/// The replay a subscribe returns is the chat's history — already handled by
/// whoever restarted us — so only live events count.
pub fn spawn(deps: BotDeps, ticket_id: String, chat_id: String, attempt_key: String) {
    tokio::spawn(async move {
        let (replay, mut rx) = match deps.sessions.subscribe(&chat_id, 0) {
            Ok(subscription) => subscription,
            Err(error) => {
                tracing::warn!(target: "nia::bot", %chat_id, %error, "watch: cannot subscribe");
                let _ = deps
                    .bot
                    .store()
                    .end_dispatch(&attempt_key, nia_bot::DISPATCH_LOST);
                return;
            }
        };
        let mut evidence = Evidence::default();
        for event in &replay {
            evidence.observe(&event.event);
        }
        let start = replay.last().map(|event| event.seq).unwrap_or(0);
        let mut ticker = tokio::time::interval(lease::HEARTBEAT);
        // The first tick is due at once; the lease was just taken.
        ticker.tick().await;
        // When the worker's last turn was interrupted and we are still
        // waiting for it to come back, and since when.
        let mut interrupted_at: Option<tokio::time::Instant> = None;
        loop {
            tokio::select! {
                event = rx.recv() => {
                    let event = match event {
                        Ok(event) => event,
                        Err(broadcast::error::RecvError::Lagged(_)) => {
                            // Some events were missed. The lease keeps the
                            // attempt alive; the missed ones are history.
                            continue;
                        }
                        Err(broadcast::error::RecvError::Closed) => {
                            // The stream ended without a result: the worker is
                            // gone, and the ticket says so.
                            tracing::warn!(
                                target: "nia::bot",
                                %ticket_id,
                                %chat_id,
                                "watch: worker stream ended"
                            );
                            let _ = crate::bot::dispatch::note_failure(
                                &deps,
                                &ticket_id,
                                "worker 会话结束了，但没有结果",
                            );
                            let _ = deps.bot.store().end_dispatch(&attempt_key, nia_bot::DISPATCH_LOST);
                            break;
                        }
                    };
                    if event.seq <= start {
                        continue;
                    }
                    evidence.observe(&event.event);
                    match apply(&deps, &ticket_id, &chat_id, &attempt_key, &event, &evidence) {
                        Watched::Finished => break,
                        Watched::Interrupted => {
                            interrupted_at = Some(tokio::time::Instant::now());
                        }
                        Watched::Continue => {
                            interrupted_at = None;
                        }
                    }
                }
                _ = ticker.tick() => {
                    if interrupted_at.is_some_and(|at| at.elapsed() >= INTERRUPT_GRACE) {
                        // The worker never came back after its turn was
                        // interrupted: it is gone, and the ticket goes back
                        // where it can be started again.
                        tracing::warn!(
                            target: "nia::bot",
                            %ticket_id,
                            %chat_id,
                            "watch: worker did not come back after an interrupt"
                        );
                        let _ = crate::bot::dispatch::note_failure(
                            &deps,
                            &ticket_id,
                            "worker 被中断后没有回来",
                        );
                        let _ = deps
                            .bot
                            .store()
                            .end_dispatch(&attempt_key, nia_bot::DISPATCH_LOST);
                        break;
                    }
                    match deps.bot.store().heartbeat(&attempt_key, lease::LEASE) {
                        Ok(true) => {}
                        Ok(false) => {
                            // The lease is not ours any more: the ticket was
                            // recovered, finished or cancelled. Nothing left
                            // to watch.
                            break;
                        }
                        Err(error) => {
                            tracing::warn!(
                                target: "nia::bot",
                                %ticket_id,
                                %error,
                                "watch: heartbeat"
                            );
                        }
                    }
                }
            }
        }
    });
}

/// Apply one event and say what the watch loop should do next.
fn apply(
    deps: &BotDeps,
    ticket_id: &str,
    chat_id: &str,
    attempt_key: &str,
    event: &JournaledEvent,
    evidence: &Evidence,
) -> Watched {
    let watched = apply_event(deps, ticket_id, chat_id, attempt_key, event, evidence);
    deps.bot.notify();
    watched
}

fn apply_event(
    deps: &BotDeps,
    ticket_id: &str,
    chat_id: &str,
    attempt_key: &str,
    event: &JournaledEvent,
    evidence: &Evidence,
) -> Watched {
    let store = deps.bot.store();
    // A ticket the person closed stays closed: a late question from a worker
    // that is still winding down must not drag it back into waiting.
    if store
        .ticket(ticket_id)
        .ok()
        .flatten()
        .is_some_and(|ticket| ticket.status.is_closed())
        && !matches!(&event.event, AgentEvent::Done { .. })
    {
        return Watched::Continue;
    }
    match &event.event {
        AgentEvent::InputRequested { questions, .. } => {
            let first = questions.first();
            let note = first
                .map(|question| question.header.clone())
                .filter(|header| !header.trim().is_empty())
                .or_else(|| first.map(|question| truncate(&question.question, 200)))
                .unwrap_or_else(|| "worker 在等你回答".into());
            let need = Need {
                kind: NeedKind::Input,
                note,
                question: first.map(|question| question.question.clone()),
                options: first.map(|question| question.options.clone()).unwrap_or_default(),
            };
            if let Err(error) =
                store.set_ticket_status(ticket_id, TicketStatus::Waiting, Some(need), "worker")
            {
                tracing::warn!(target: "nia::bot", %ticket_id, %error, "watch: input");
            }
            Watched::Continue
        }
        AgentEvent::InputResolved { .. } => {
            if let Err(error) =
                store.set_ticket_status(ticket_id, TicketStatus::Running, None, "worker")
            {
                tracing::warn!(target: "nia::bot", %ticket_id, %error, "watch: resumed");
            }
            Watched::Continue
        }
        AgentEvent::ToolReviewed { id, .. } => {
            let need = Need {
                kind: NeedKind::Approval,
                note: truncate(&format!("worker 要求批准 {id}"), 200),
                question: None,
                options: Vec::new(),
            };
            if let Err(error) =
                store.set_ticket_status(ticket_id, TicketStatus::Waiting, Some(need), "worker")
            {
                tracing::warn!(target: "nia::bot", %ticket_id, %error, "watch: approval");
            }
            Watched::Continue
        }
        AgentEvent::Done {
            status,
            result,
            error,
            ..
        } => {
            match status {
                DoneStatus::Completed => {
                    // The worker finishing is evidence, not the verdict: the
                    // result it left is gathered off its stream and written to
                    // the ledger. Under `worker-report` the ticket may close
                    // with it; a stricter policy keeps the ticket open until
                    // its own threshold is met (a passing check, a person).
                    if let Some(ticket) = store
                        .ticket(ticket_id)
                        .ok()
                        .flatten()
                        .filter(|ticket| !ticket.status.is_closed())
                    {
                        let outcome = evidence.into_result(&ticket, result.as_deref());
                        if !outcome.is_empty() {
                            if let Err(error) =
                                store.complete_ticket(ticket_id, &outcome, "worker")
                            {
                                // The policy wants more than the worker gave
                                // (a check that passed, a person's word). Keep
                                // the evidence so the Bot can still decide.
                                if let Err(error) =
                                    store.record_result(ticket_id, &outcome, "worker")
                                {
                                    tracing::warn!(target: "nia::bot", %ticket_id, %error, "watch: result");
                                } else {
                                    tracing::info!(target: "nia::bot", %ticket_id, %error, "watch: result recorded, ticket left open");
                                }
                            }
                        }
                    }
                    crate::bot::reporter::report_result(deps, ticket_id, chat_id, result.as_deref());
                    let _ = store.end_dispatch(attempt_key, nia_bot::DISPATCH_FINISHED);
                }
                DoneStatus::Errored => {
                    let reason = error.clone().unwrap_or_else(|| "worker 报错结束".into());
                    let _ = crate::bot::dispatch::note_failure(deps, ticket_id, &reason);
                    let _ = store.end_dispatch(attempt_key, nia_bot::DISPATCH_FAILED);
                }
                DoneStatus::Interrupted => {
                    // An interrupted turn is not proof the worker stopped: the
                    // engine's own progress nudge aborts a turn exactly like a
                    // person stopping the chat does, and the worker carries on
                    // with its next turn. While the lease is still alive the
                    // worker is still there, so the ticket stays where it is
                    // and the watcher keeps watching — only a worker that
                    // stays silent past the grace, or one whose lease is gone,
                    // goes back in the queue.
                    if lease_is_alive(store, ticket_id, attempt_key) {
                        return Watched::Interrupted;
                    }
                    let _ =
                        store.set_ticket_status(ticket_id, TicketStatus::Todo, None, "worker");
                    let _ = store.end_dispatch(attempt_key, nia_bot::DISPATCH_FAILED);
                }
            }
            let deps = deps.clone();
            tokio::spawn(async move {
                crate::bot::scheduler::dispatch_queued(&deps).await;
            });
            Watched::Finished
        }
        _ => Watched::Continue,
    }
}

/// Whether this watcher's worker still holds a live lease.
///
/// The watcher is the one saying the worker is there (it heartbeats the lease
/// every [`lease::HEARTBEAT`]), so a lease that is still ours and has not run
/// out means the worker is still around and must not be dispatched over.
fn lease_is_alive(store: &nia_bot::BotStore, ticket_id: &str, attempt_key: &str) -> bool {
    store
        .live_dispatch(ticket_id)
        .ok()
        .flatten()
        .is_some_and(|lease| {
            lease.attempt_key == attempt_key && !lease.is_expired(chrono::Utc::now())
        })
}

fn truncate(text: &str, max: usize) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() <= max {
        return trimmed.to_string();
    }
    let mut out: String = trimmed.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ticket() -> nia_proto::bot::Ticket {
        serde_json::from_value(serde_json::json!({
            "id": "tk-1",
            "botId": "bot_1",
            "number": 1,
            "title": "长回报",
            "status": "running",
            "project": { "spaceId": "s1", "alias": "nia" },
            "attempt": 1,
            "createdAt": "2026-12-17T00:00:00Z",
            "updatedAt": "2026-12-17T00:00:00Z",
            "completionPolicy": "worker-report",
        }))
        .expect("ticket")
    }

    #[test]
    fn the_ledger_result_keeps_the_full_summary() {
        let long = "完整的结论。".repeat(3000);
        assert!(long.chars().count() > 4000);
        let evidence = Evidence::default();
        let result = evidence.into_result(&ticket(), Some(&long));
        // The ledger is the record: nothing is trimmed there.
        assert_eq!(result.summary, long);
    }

    #[test]
    fn the_ledger_result_falls_back_to_worker_text() {
        let mut evidence = Evidence::default();
        evidence.text.push_str("worker 自己写的结论");
        let result = evidence.into_result(&ticket(), None);
        assert_eq!(result.summary, "worker 自己写的结论");
    }
}
