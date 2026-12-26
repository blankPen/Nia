//! Deterministic reconciliation of derived delivery state.

use chrono::Utc;
use nia_bot::BotStore;
use nia_proto::bot::{Need, NeedKind, Ticket, TicketCompletionPolicy, TicketStatus};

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
    let mut changed = false;
    for ticket in tickets {
        reconcile_delivery_record(deps.bot.store(), &ticket);
        if reconcile_ticket_status(deps.bot.store(), &ticket) {
            changed = true;
        }
    }
    if changed {
        deps.bot.notify();
    }
}

fn reconcile_delivery_record(store: &BotStore, ticket: &Ticket) {
    let Some(result) = ticket.result.as_ref() else {
        return;
    };
    if result.pull_request.is_none() {
        return;
    }
    let previous = store.delivery_record(&ticket.id).ok().flatten();
    let merged = result.merged || previous.as_ref().is_some_and(|record| record.merged);
    let ci_passed = result.ci_passed || previous.as_ref().is_some_and(|record| record.ci_passed);
    let review_pending = previous.as_ref().is_some_and(|record| record.review_pending);
    let stage = if merged {
        nia_bot::DeliveryStage::Completed
    } else if previous
        .as_ref()
        .is_some_and(|record| record.stage == nia_bot::DeliveryStage::Blocked)
    {
        nia_bot::DeliveryStage::Blocked
    } else if ci_passed {
        nia_bot::DeliveryStage::Monitoring
    } else {
        nia_bot::DeliveryStage::Delivery
    };
    let _ = store.upsert_delivery(&nia_bot::DeliveryRecord {
        ticket_id: ticket.id.clone(),
        stage,
        pull_request: result.pull_request.clone(),
        ci_passed,
        review_pending,
        merged,
        updated_at: Utc::now(),
    });
}

/// Move an open ticket to the status its delivery evidence implies: a merged
/// PR closes a `worker-report` or `pull-request-merged` ticket, and an open PR
/// puts a finished ticket into review instead of leaving it in `running`.
///
/// A ticket with a live dispatch is left alone: its worker may still be
/// working on it.
pub(crate) fn reconcile_ticket_status(store: &BotStore, ticket: &Ticket) -> bool {
    if ticket.status.is_closed() || ticket.status == TicketStatus::Todo {
        return false;
    }
    if store.live_dispatch(&ticket.id).ok().flatten().is_some() {
        return false;
    }
    let Some(result) = ticket.result.as_ref() else {
        return false;
    };
    let Some(pull_request) = result.pull_request.as_deref() else {
        return false;
    };
    let delivery = store.delivery_record(&ticket.id).ok().flatten();
    let merged = result.merged || delivery.as_ref().is_some_and(|record| record.merged);
    let ci_passed =
        result.ci_passed || delivery.as_ref().is_some_and(|record| record.ci_passed);
    let review_pending = delivery.as_ref().is_some_and(|record| record.review_pending);
    let mut evidence = result.clone();
    evidence.ci_passed = ci_passed;
    evidence.merged = merged;
    if merged
        && matches!(
            ticket.completion_policy,
            TicketCompletionPolicy::WorkerReport | TicketCompletionPolicy::PullRequestMerged
        )
    {
        let can_complete = match ticket.completion_policy {
            TicketCompletionPolicy::WorkerReport => true,
            TicketCompletionPolicy::PullRequestMerged => ci_passed && !review_pending,
            _ => false,
        };
        if can_complete {
            match store.complete_ticket(&ticket.id, &evidence, "delivery") {
                Ok(_) => return true,
                Err(error) => {
                    tracing::warn!(target: "nia::bot", ticket = %ticket.id, %error, "reconcile: cannot close merged ticket");
                }
            }
        }
    }
    // The ticket is not done (the PR is still open, CI or review is pending,
    // or a person has to accept it). A finished ticket waits for a person
    // instead of sitting in `running`.
    if ticket.status != TicketStatus::Running {
        return false;
    }
    let need = nia_bot::state::pr_review_need(Some(pull_request), merged);
    store
        .set_ticket_status(&ticket.id, TicketStatus::Waiting, Some(need), "auto")
        .is_ok()
}

/// Apply one provider observation exactly once.  A provider may redeliver the
/// same webhook, so the event ledger is claimed before any ticket mutation.
pub fn apply_delivery_event(
    deps: &BotDeps,
    event: &nia_bot::DeliveryEvent,
) -> Result<(), crate::EngineError> {
    let store = deps.bot.store();
    if !store.claim_delivery_event(event)? {
        return Ok(());
    }
    let ticket = store
        .ticket(&event.ticket_id)?
        .ok_or_else(|| crate::EngineError::Other(format!("delivery ticket missing: {}", event.ticket_id)))?;
    let previous = ticket.result.clone().unwrap_or_default();
    let previous_record = store.delivery_record(&ticket.id)?;
    let mut record = nia_bot::DeliveryRecord {
        ticket_id: ticket.id.clone(),
        stage: nia_bot::DeliveryStage::Delivery,
        pull_request: previous
            .pull_request
            .clone()
            .or_else(|| previous_record.as_ref().and_then(|record| record.pull_request.clone())),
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
    result.pull_request = record
        .pull_request
        .clone()
        .or_else(|| ticket.result.as_ref().and_then(|r| r.pull_request.clone()));
    result.ci_passed = record.ci_passed;
    result.merged = record.merged;
    if !result.is_empty() {
        store.record_result(&ticket.id, &result, "delivery")?;
    }
    store.upsert_delivery(&record)?;
    store.append_event(&nia_proto::bot::TicketEvent {
        id: 0,
        ticket_id: ticket.id.clone(),
        at: event.received_at,
        kind: "delivery".into(),
        actor: "delivery".into(),
        data: serde_json::json!({ "eventId": &event.event_id, "kind": &event.kind, "summary": &event.summary, "pullRequest": &event.pull_request, "source": &event.source }),
    })?;
    let completes_on_event = match ticket.completion_policy {
        TicketCompletionPolicy::WorkerReport | TicketCompletionPolicy::PullRequestMerged => {
            event.kind == "pr_merged"
        }
        TicketCompletionPolicy::PullRequestCreated => event.kind == "pr_created",
        TicketCompletionPolicy::CommandPass | TicketCompletionPolicy::HumanReview => false,
    };
    let delivery_complete = match ticket.completion_policy {
        TicketCompletionPolicy::PullRequestCreated => record.pull_request.is_some(),
        TicketCompletionPolicy::WorkerReport => record.merged,
        _ => record.can_complete(),
    };
    let open_for_delivery =
        !ticket.status.is_closed() && matches!(ticket.status, TicketStatus::Running | TicketStatus::Waiting);
    if completes_on_event && delivery_complete && open_for_delivery {
        if let Err(error) = store.complete_ticket(&ticket.id, &result, "delivery") {
            tracing::warn!(target: "nia::bot", ticket = %ticket.id, %error, "delivery: cannot complete ticket");
        }
    } else if !ticket.status.is_closed() {
        let auto_retry = matches!(event.kind.as_str(), "ci_failed" | "review_changes_requested" | "conflict");
        let active_dispatch = store.live_dispatch(&ticket.id)?.is_some();
        if auto_retry && !active_dispatch && ticket.status != TicketStatus::Todo {
            let _ = crate::bot::dispatch::note_worker_failure(deps, &ticket.id, &event.summary);
        } else if !active_dispatch && ticket.status != TicketStatus::Todo {
            // Update the reason on a delivery-owned wait (a review waiting
            // for the merge, or a closed PR) without moving the ticket.
            if event.kind == "pr_created"
                && ticket.status == TicketStatus::Running
                && matches!(
                    ticket.completion_policy,
                    TicketCompletionPolicy::WorkerReport
                        | TicketCompletionPolicy::PullRequestMerged
                )
            {
                let need =
                    nia_bot::state::pr_review_need(result.pull_request.as_deref(), false);
                if let Err(error) =
                    store.set_ticket_status(&ticket.id, TicketStatus::Waiting, Some(need), "delivery")
                {
                    tracing::warn!(target: "nia::bot", ticket = %ticket.id, %error, "delivery: cannot wait for review");
                }
            } else if event.kind == "pr_merged"
                && ticket.status == TicketStatus::Waiting
                && ticket.need.as_ref().is_some_and(|need| need.kind == NeedKind::Review)
            {
                let need = nia_bot::state::pr_review_need(
                    result.pull_request.as_deref(),
                    true,
                );
                if let Err(error) = store.update_waiting_need(&ticket.id, need, "delivery") {
                    tracing::warn!(target: "nia::bot", ticket = %ticket.id, %error, "delivery: cannot refresh review need");
                }
            } else if matches!(
                event.kind.as_str(),
                "pr_closed" | "ci_failed" | "review_changes_requested" | "conflict"
            ) {
                let kind = if event.kind == "pr_closed" {
                    NeedKind::External
                } else {
                    NeedKind::Review
                };
                let need = Need {
                    kind,
                    note: event.summary.clone(),
                    question: None,
                    options: Vec::new(),
                    responsible: "owner".into(),
                    wake_condition: "review decision or supervisor patrol".into(),
                    expires_at: None,
                };
                let updated = if ticket.status == TicketStatus::Waiting {
                    // Only refresh a wait the delivery pipeline owns; never
                    // overwrite a worker's question or an approval request.
                    if ticket
                        .need
                        .as_ref()
                        .is_some_and(|need| matches!(need.kind, NeedKind::Review | NeedKind::External))
                    {
                        store.update_waiting_need(&ticket.id, need, "delivery")
                    } else {
                        Ok(ticket.clone())
                    }
                } else {
                    store.set_ticket_status(&ticket.id, TicketStatus::Waiting, Some(need), "delivery")
                };
                if let Err(error) = updated {
                    tracing::warn!(target: "nia::bot", ticket = %ticket.id, %error, "delivery: cannot wait for review");
                }
            }
        }
    }
    deps.bot.notify();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use nia_bot::NewTicket;
    use nia_proto::bot::{Bot, BotPolicy, CheckoutMode, ProjectBinding, TicketResult};
    use nia_proto::HarnessId;

    fn store() -> BotStore {
        BotStore::open_in_memory().unwrap()
    }

    fn seed(store: &BotStore, policy: TicketCompletionPolicy) -> String {
        let now = Utc::now();
        let bot = Bot {
            id: "bot_1".into(),
            name: "Desk".into(),
            folder: "desk".into(),
            harness: HarnessId::Mock,
            model: None,
            home_chat_id: None,
            policy: BotPolicy::default(),
            projects: vec![ProjectBinding {
                space_id: "space_1".into(),
                alias: "nia".into(),
                base_branch: "main".into(),
                checkout: CheckoutMode::Worktree,
                instructions: String::new(),
            }],
            paused: false,
            avatar: None,
            device_id: None,
            created_at: now,
            updated_at: now,
        };
        store.upsert_bot(&bot).unwrap();
        let ticket = store
            .create_ticket(&NewTicket {
                bot_id: "bot_1".into(),
                title: "fix".into(),
                branch_slug: String::new(),
                brief: "b".into(),
                done_means: "tests pass".into(),
                request: "r".into(),
                project: bot.projects[0].clone(),
                requester: None,
                completion_policy: policy,
            })
            .unwrap();
        store
            .set_ticket_status(&ticket.id, TicketStatus::Running, None, "worker")
            .unwrap();
        store
            .record_result(
                &ticket.id,
                &TicketResult {
                    summary: "done".into(),
                    pull_request: Some("https://example/pr/1".into()),
                    ..Default::default()
                },
                "worker",
            )
            .unwrap();
        ticket.id
    }

    fn delivery(store: &BotStore, ticket_id: &str, merged: bool, ci_passed: bool) {
        store
            .upsert_delivery(&nia_bot::DeliveryRecord {
                ticket_id: ticket_id.to_owned(),
                stage: if merged {
                    nia_bot::DeliveryStage::Completed
                } else {
                    nia_bot::DeliveryStage::Monitoring
                },
                pull_request: Some("https://example/pr/1".into()),
                ci_passed,
                review_pending: false,
                merged,
                updated_at: Utc::now(),
            })
            .unwrap();
    }

    #[test]
    fn an_open_pr_moves_a_finished_worker_report_ticket_to_review() {
        let store = store();
        let id = seed(&store, TicketCompletionPolicy::WorkerReport);
        let ticket = store.ticket(&id).unwrap().unwrap();
        assert!(reconcile_ticket_status(&store, &ticket));
        let ticket = store.ticket(&id).unwrap().unwrap();
        assert_eq!(ticket.status, TicketStatus::Waiting);
        assert_eq!(ticket.need.as_ref().map(|need| need.kind), Some(NeedKind::Review));
        assert!(
            ticket
                .need
                .as_ref()
                .unwrap()
                .note
                .contains("https://example/pr/1")
        );
        assert_eq!(store.inbox_items().unwrap().len(), 1);
        // Reconciling again is a no-op.
        assert!(!reconcile_ticket_status(&store, &ticket));
    }

    #[test]
    fn a_merged_pr_closes_a_waiting_worker_report_ticket() {
        let store = store();
        let id = seed(&store, TicketCompletionPolicy::WorkerReport);
        let ticket = store.ticket(&id).unwrap().unwrap();
        reconcile_ticket_status(&store, &ticket);
        delivery(&store, &id, true, true);
        let ticket = store.ticket(&id).unwrap().unwrap();
        assert_eq!(ticket.status, TicketStatus::Waiting);
        assert!(reconcile_ticket_status(&store, &ticket));
        let ticket = store.ticket(&id).unwrap().unwrap();
        assert_eq!(ticket.status, TicketStatus::Done);
        assert!(ticket.need.is_none());
        assert!(store.inbox_items().unwrap().is_empty());
        assert!(ticket.result.as_ref().is_some_and(|result| result.merged));
    }

    #[test]
    fn a_legacy_running_ticket_closes_once_its_delivery_is_merged() {
        let store = store();
        let id = seed(&store, TicketCompletionPolicy::WorkerReport);
        delivery(&store, &id, true, true);
        let ticket = store.ticket(&id).unwrap().unwrap();
        assert!(reconcile_ticket_status(&store, &ticket));
        assert_eq!(
            store.ticket(&id).unwrap().unwrap().status,
            TicketStatus::Done
        );
    }

    #[test]
    fn pull_request_merged_waits_on_review_when_ci_has_not_passed() {
        let store = store();
        let id = seed(&store, TicketCompletionPolicy::PullRequestMerged);
        delivery(&store, &id, true, false);
        let ticket = store.ticket(&id).unwrap().unwrap();
        assert!(reconcile_ticket_status(&store, &ticket));
        let ticket = store.ticket(&id).unwrap().unwrap();
        assert_eq!(ticket.status, TicketStatus::Waiting);
        assert!(ticket.need.as_ref().unwrap().note.contains("已合并"));
        // CI passing closes it on the next pass.
        delivery(&store, &id, true, true);
        assert!(reconcile_ticket_status(&store, &ticket));
        assert_eq!(
            store.ticket(&id).unwrap().unwrap().status,
            TicketStatus::Done
        );
    }

    #[test]
    fn human_review_tickets_are_never_auto_closed_by_a_merge() {
        let store = store();
        let id = seed(&store, TicketCompletionPolicy::HumanReview);
        delivery(&store, &id, true, true);
        let ticket = store.ticket(&id).unwrap().unwrap();
        assert!(reconcile_ticket_status(&store, &ticket));
        let ticket = store.ticket(&id).unwrap().unwrap();
        assert_eq!(ticket.status, TicketStatus::Waiting);
        assert_eq!(ticket.need.as_ref().map(|need| need.kind), Some(NeedKind::Review));
    }
}
