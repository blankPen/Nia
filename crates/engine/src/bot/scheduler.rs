//! The concurrency gate: which queued ticket starts now.
//!
//! One Bot may run `max_concurrent_tickets` workers at once (10 by default).
//! Tickets in worktree mode never collide, so the only other limit is a
//! project bound in shared mode — those run in the project folder itself and
//! are serialized per Space. Cross-project work is limited only by the Bot's
//! own cap.
//!
//! The gate decides *what* to start; the claim decides *who* starts it. Every
//! dispatch is claimed in the ledger in one transaction, so two schedulers
//! (or the same trigger twice) never build two workers for one ticket.

use std::collections::HashSet;

use nia_proto::bot::{CheckoutMode, TicketStatus};

use crate::bot::BotDeps;
use crate::bot::dispatch::DispatchOutcome;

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
    let mut tried: HashSet<String> = HashSet::new();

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

    let bots = match store.bots() {
        Ok(bots) => bots,
        Err(error) => {
            tracing::warn!(target: "nia::bot", %error, "scheduler: ledger unreadable");
            return started;
        }
    };
    for bot in bots {
        if bot.paused {
            continue;
        }
        let mut running = store.running_count(&bot.id).unwrap_or(0);
        let running_tickets = store
            .tickets(&bot.id, Some(TicketStatus::Running))
            .unwrap_or_default();
        let mut busy_projects = running_tickets
            .iter()
            .filter(|ticket| ticket.project.checkout == CheckoutMode::Shared)
            .map(|ticket| ticket.project.space_id.clone())
            .collect::<HashSet<_>>();
        let cap = u32::from(bot.policy.max_concurrent_tickets);
        while running < cap {
            let Some(ticket) = store
                .tickets(&bot.id, Some(TicketStatus::Todo))
                .unwrap_or_default()
                .into_iter()
                .find(|ticket| {
                    !tried.contains(&ticket.id)
                        && ticket.control_stage == nia_proto::bot::ControlStage::Queued
                        && !ticket.paused
                        && !crate::bot::binder::worker_is_active(deps, ticket)
                        && (ticket.project.checkout != CheckoutMode::Shared
                            || !busy_projects.contains(&ticket.project.space_id))
                })
            else {
                break;
            };
            tried.insert(ticket.id.clone());
            let attempt_before = ticket.attempt;
            match crate::bot::dispatch::dispatch_ticket_for(deps, &ticket.id, event_id).await {
                Ok(DispatchOutcome::Started(_)) => {
                    running += 1;
                    if ticket.project.checkout == CheckoutMode::Shared {
                        busy_projects.insert(ticket.project.space_id.clone());
                    }
                    started.push(ticket.id);
                }
                Ok(DispatchOutcome::Taken) => {
                    // Another dispatch owns this ticket now. It is not ours
                    // to run, and not ours to count as a failure.
                    continue;
                }
                Err(error) => {
                    tracing::warn!(
                        target: "nia::bot",
                        ticket = %ticket.id,
                        %error,
                        "dispatch failed"
                    );
                    // A dispatch that gave up already noted the failure (it
                    // moved the ticket off Running and bumped the attempt);
                    // only a failure that escaped before that — a missing
                    // space, a store read, a lost ticket — or one after the
                    // worker was claimed still needs counting here, or one
                    // attempt is counted twice.
                    let unaccounted = store.ticket(&ticket.id).ok().flatten().is_some_and(|current| {
                        current.status == TicketStatus::Running || current.attempt == attempt_before
                    });
                    if unaccounted {
                        let _ = crate::bot::dispatch::note_failure(
                            deps,
                            &ticket.id,
                            &error.to_string(),
                        );
                    }
                }
            }
        }
    }
    started
}
