//! The concurrency gate: which queued ticket starts now.
//!
//! One Bot may run `max_concurrent_tickets` workers at once (5 by default).
//! Tickets in worktree mode never collide, so the only other limit is a
//! project bound in shared mode — those run in the project folder itself and
//! are serialized per Space. Cross-project work is limited only by the Bot's
//! own cap.

use std::collections::HashSet;

use nia_proto::bot::{CheckoutMode, TicketStatus};

use crate::bot::BotDeps;

/// Dispatch every ticket that fits. Returns the ticket ids started.
///
/// A ticket that fails to dispatch goes back to `todo` (or to `waiting` once
/// its attempts run out) and is not retried in the same pass — otherwise a
/// broken worktree would spin here.
pub async fn dispatch_queued(deps: &BotDeps) -> Vec<String> {
    let store = deps.bot.store();
    let mut started = Vec::new();
    let mut tried: HashSet<String> = HashSet::new();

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
            let Some(ticket) = store.next_todo(&bot.id).ok().flatten() else {
                break;
            };
            if !tried.insert(ticket.id.clone()) {
                break;
            }
            if ticket.project.checkout == CheckoutMode::Shared
                && busy_projects.contains(&ticket.project.space_id)
            {
                continue;
            }
            match crate::bot::dispatch::dispatch_ticket(deps, &ticket.id).await {
                Ok(_) => {
                    running += 1;
                    if ticket.project.checkout == CheckoutMode::Shared {
                        busy_projects.insert(ticket.project.space_id.clone());
                    }
                    started.push(ticket.id);
                }
                Err(error) => {
                    tracing::warn!(
                        target: "nia::bot",
                        ticket = %ticket.id,
                        %error,
                        "dispatch failed"
                    );
                    let _ = crate::bot::dispatch::note_failure(
                        deps,
                        &ticket.id,
                        &error.to_string(),
                    );
                }
            }
        }
    }
    started
}

/// Whether a Bot has room for one more worker right now.
pub fn has_room(deps: &BotDeps, bot: &nia_proto::Bot) -> bool {
    if bot.paused {
        return false;
    }
    let running = deps
        .bot
        .store()
        .running_count(&bot.id)
        .unwrap_or_default();
    running < u32::from(bot.policy.max_concurrent_tickets)
}
