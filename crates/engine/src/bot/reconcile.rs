//! Deterministic reconciliation of derived delivery state.

use chrono::Utc;

use super::BotDeps;

/// Rebuild delivery records from ticket evidence before scheduling new work.
/// This is intentionally conservative: a worker report creates a review
/// record, but never closes a ticket by itself.
pub fn reconcile(deps: &BotDeps) {
    let tickets = match deps.bot.store().all_tickets() {
        Ok(tickets) => tickets,
        Err(error) => {
            tracing::warn!(target: "nia::bot", %error, "reconcile: cannot read tickets");
            return;
        }
    };
    for ticket in tickets {
        let Some(result) = ticket.result.as_ref() else { continue };
        if result.pull_request.is_none() { continue }
        let previous = deps.bot.store().delivery_record(&ticket.id).ok().flatten();
        let merged = result.merged || previous.as_ref().is_some_and(|record| record.merged);
        let ci_passed = result.ci_passed || previous.as_ref().is_some_and(|record| record.ci_passed);
        let review_pending = previous.as_ref().is_some_and(|record| record.review_pending);
        let stage = if merged {
            nia_bot::DeliveryStage::Completed
        } else if previous.as_ref().is_some_and(|record| record.stage == nia_bot::DeliveryStage::Blocked) {
            nia_bot::DeliveryStage::Blocked
        } else if ci_passed {
            nia_bot::DeliveryStage::Monitoring
        } else {
            nia_bot::DeliveryStage::Delivery
        };
        let _ = deps.bot.store().upsert_delivery(&nia_bot::DeliveryRecord {
            ticket_id: ticket.id,
            stage,
            pull_request: result.pull_request.clone(),
            ci_passed,
            review_pending,
            merged,
            updated_at: Utc::now(),
        });
    }
}

/// Apply one provider observation exactly once.  A provider may redeliver the
/// same webhook, so the event ledger is claimed before any ticket mutation.
pub fn apply_delivery_event(
    deps: &BotDeps,
    event: &nia_bot::DeliveryEvent,
) -> Result<(), crate::EngineError> {
    if !deps.bot.store().claim_delivery_event(event)? {
        return Ok(());
    }
    let ticket = deps.bot.store().ticket(&event.ticket_id)?
        .ok_or_else(|| crate::EngineError::Other(format!("delivery ticket missing: {}", event.ticket_id)))?;
    let previous = ticket.result.clone().unwrap_or_default();
    let previous_record = deps.bot.store().delivery_record(&ticket.id)?;
    let mut record = nia_bot::DeliveryRecord {
        ticket_id: ticket.id.clone(),
        stage: nia_bot::DeliveryStage::Delivery,
        pull_request: previous.pull_request.clone().or_else(|| previous_record.as_ref().and_then(|record| record.pull_request.clone())),
        ci_passed: previous.ci_passed || previous_record.as_ref().is_some_and(|record| record.ci_passed),
        review_pending: previous_record.as_ref().is_some_and(|record| record.review_pending),
        merged: previous.merged || previous_record.as_ref().is_some_and(|record| record.merged),
        updated_at: event.received_at,
    };
    if event.pull_request.is_some() {
        record.pull_request = event.pull_request.clone();
    }
    record = nia_bot::delivery::apply_after_event(record, &event.kind, event.received_at);
    let mut result = previous;
    result.pull_request = record.pull_request.clone().or_else(|| ticket.result.as_ref().and_then(|r| r.pull_request.clone()));
    result.ci_passed = record.ci_passed;
    result.merged = record.merged;
    if !result.is_empty() {
        deps.bot.store().record_result(&ticket.id, &result, "delivery")?;
    }
    deps.bot.store().upsert_delivery(&record)?;
    deps.bot.store().append_event(&nia_proto::bot::TicketEvent {
        id: 0,
        ticket_id: ticket.id.clone(),
        at: event.received_at,
        kind: "delivery".into(),
        actor: "delivery".into(),
        data: serde_json::json!({ "eventId": &event.event_id, "kind": &event.kind, "summary": &event.summary, "pullRequest": &event.pull_request, "source": &event.source }),
    })?;
    let delivery_complete = if ticket.completion_policy == nia_proto::bot::TicketCompletionPolicy::PullRequestCreated {
        record.pull_request.is_some()
    } else {
        record.can_complete()
    };
    if (event.kind == "pr_merged"
        && ticket.completion_policy == nia_proto::bot::TicketCompletionPolicy::PullRequestMerged
        || event.kind == "pr_created"
        && ticket.completion_policy == nia_proto::bot::TicketCompletionPolicy::PullRequestCreated)
        && delivery_complete
        && !ticket.status.is_closed()
    {
        let _ = deps.bot.store().complete_ticket(&ticket.id, &result, "delivery");
    } else if !ticket.status.is_closed() {
        let auto_retry = matches!(event.kind.as_str(), "ci_failed" | "review_changes_requested" | "conflict");
        let active_dispatch = deps.bot.store().live_dispatch(&ticket.id)?.is_some();
        if auto_retry && !active_dispatch && ticket.status != nia_proto::bot::TicketStatus::Todo {
            let _ = crate::bot::dispatch::note_worker_failure(deps, &ticket.id, &event.summary);
        } else if !active_dispatch
            && ticket.status != nia_proto::bot::TicketStatus::Todo
            && matches!(event.kind.as_str(), "pr_closed" | "ci_failed" | "review_changes_requested" | "conflict")
            && ticket.status != nia_proto::bot::TicketStatus::Waiting
        {
            let kind = if event.kind == "pr_closed" {
                nia_proto::bot::NeedKind::External
            } else {
                nia_proto::bot::NeedKind::Review
            };
            let need = nia_proto::bot::Need { kind,
                note: event.summary.clone(), question: None, options: Vec::new(),
                responsible: "owner".into(), wake_condition: "review decision or supervisor patrol".into(), expires_at: None };
            let _ = deps.bot.store().set_ticket_status(&ticket.id, nia_proto::bot::TicketStatus::Waiting, Some(need), "delivery");
        }
    }
    deps.bot.notify();
    Ok(())
}
