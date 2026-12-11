//! Watching a worker session: what its stream says about the ticket.
//!
//! The worker does not report in: it is an ordinary chat, and its `Done`
//! event, its questions and its approval requests are the facts. This module
//! turns those facts into ticket status — the Bot main session reads the
//! ticket instead of asking the worker.

use nia_proto::agent::DoneStatus;
use nia_proto::bot::{Need, NeedKind, TicketStatus};
use crate::JournaledEvent;
use nia_proto::AgentEvent;

use crate::bot::BotDeps;

/// Follow one worker chat until it finishes.
///
/// The replay a subscribe returns is the chat's history — already handled by
/// whoever restarted us — so only live events count.
pub fn spawn(deps: BotDeps, ticket_id: String, chat_id: String) {
    tokio::spawn(async move {
        let (replay, mut rx) = match deps.sessions.subscribe(&chat_id, 0) {
            Ok(subscription) => subscription,
            Err(error) => {
                tracing::warn!(target: "nia::bot", %chat_id, %error, "watch: cannot subscribe");
                return;
            }
        };
        let start = replay.last().map(|event| event.seq).unwrap_or(0);
        while let Ok(event) = rx.recv().await {
            if event.seq <= start {
                continue;
            }
            if apply(&deps, &ticket_id, &chat_id, &event) {
                break;
            }
        }
    });
}

/// Apply one event; `true` when nothing more is coming for this ticket.
fn apply(deps: &BotDeps, ticket_id: &str, chat_id: &str, event: &JournaledEvent) -> bool {
    let finished = apply_event(deps, ticket_id, chat_id, event);
    deps.bot.notify();
    finished
}

fn apply_event(deps: &BotDeps, ticket_id: &str, chat_id: &str, event: &JournaledEvent) -> bool {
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
        return false;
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
            false
        }
        AgentEvent::InputResolved { .. } => {
            if let Err(error) =
                store.set_ticket_status(ticket_id, TicketStatus::Running, None, "worker")
            {
                tracing::warn!(target: "nia::bot", %ticket_id, %error, "watch: resumed");
            }
            false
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
            false
        }
        AgentEvent::Done {
            status,
            result,
            error,
            ..
        } => {
            match status {
                DoneStatus::Completed => {
                    // The Bot may already have closed this ticket from its own
                    // reading of the worker; only an open ticket moves here.
                    let open = store
                        .ticket(ticket_id)
                        .ok()
                        .flatten()
                        .is_some_and(|ticket| !ticket.status.is_closed());
                    if open {
                        let _ = store.set_ticket_status(
                            ticket_id,
                            TicketStatus::Done,
                            None,
                            "worker",
                        );
                    }
                    crate::bot::reporter::report_result(deps, ticket_id, chat_id, result.as_deref());
                }
                DoneStatus::Errored => {
                    let reason = error.clone().unwrap_or_else(|| "worker 报错结束".into());
                    let _ = crate::bot::dispatch::note_failure(deps, ticket_id, &reason);
                }
                DoneStatus::Interrupted => {
                    // Interrupts are usually the person stopping the chat; put
                    // the ticket back where it can be started again.
                    let _ =
                        store.set_ticket_status(ticket_id, TicketStatus::Todo, None, "worker");
                }
            }
            let deps = deps.clone();
            tokio::spawn(async move {
                crate::bot::scheduler::dispatch_queued(&deps).await;
            });
            true
        }
        _ => false,
    }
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
