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
    last_activity_at: Option<chrono::DateTime<chrono::Utc>>,
}

impl Evidence {
    fn observe(&mut self, event: &AgentEvent) {
        self.last_activity_at = Some(chrono::Utc::now());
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

    /// Worker tool calls name files by absolute path; the ledger records them
    /// relative to the ticket's worktree so the Bot can compare them against
    /// the diff.
    fn changed_files_in(&self, ticket: &nia_proto::bot::Ticket) -> Vec<String> {
        let root = ticket
            .worktree
            .as_ref()
            .map(|worktree| worktree.path.trim_end_matches('/'))
            .filter(|root| !root.is_empty());
        self.changed_files
            .iter()
            .map(|path| {
                root.and_then(|root| path.strip_prefix(root))
                    .filter(|rest| !rest.is_empty())
                    .map(|rest| rest.trim_start_matches('/').to_owned())
                    .unwrap_or_else(|| path.clone())
            })
            .collect()
    }

    /// The auditable result: what the worker said, plus what it did.
    fn into_result(&self, ticket: &nia_proto::bot::Ticket, report: Option<&str>) -> TicketResult {
        let summary = report
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| self.text.trim().to_string());
        let previous = ticket.result.as_ref();
        TicketResult {
            // The ledger is the full record; only the message into the main
            // chat is shortened (see reporter.rs).
            summary,
            changed_files: self.changed_files_in(ticket),
            worktree: ticket.worktree.as_ref().map(|worktree| worktree.path.clone()),
            branch: ticket.worktree.as_ref().map(|worktree| worktree.branch.clone()),
            commands: self.commands.clone(),
            checks: self.checks.clone(),
            // Delivery evidence already observed for this ticket (a PR opened
            // by an earlier attempt, CI, merge) stays on the result when the
            // worker's final report replaces the rest.
            pull_request: previous.and_then(|result| result.pull_request.clone()),
            ci_passed: previous.is_some_and(|result| result.ci_passed),
            merged: previous.is_some_and(|result| result.merged),
            ..Default::default()
        }
    }

    fn snapshot(&self, ticket: &nia_proto::bot::Ticket, chat_id: &str, status: &str) -> nia_bot::WorkerSnapshot {
        nia_bot::WorkerSnapshot {
            ticket_id: ticket.id.clone(),
            worker_chat_id: chat_id.to_owned(),
            session_status: status.to_owned(),
            last_activity_at: self.last_activity_at,
            summary: (!self.text.trim().is_empty()).then(|| self.text.trim().to_owned()),
            waiting: ticket.need.clone(),
            changed_files: self.changed_files_in(ticket),
            commands: self.commands.clone(),
            checks: self.checks.clone(),
            result: ticket.result.clone(),
            pull_request: ticket.result.as_ref().and_then(|result| result.pull_request.clone()),
            worktree: ticket.worktree.as_ref().map(|worktree| worktree.path.clone()),
            branch: ticket.worktree.as_ref().map(|worktree| worktree.branch.clone()),
        }
    }
}

/// Follow one worker chat until it finishes.
///
/// The replay a subscribe returns is the chat's history — already handled by
/// whoever restarted us — so only live events count.
pub fn spawn(
    deps: BotDeps,
    ticket_id: String,
    chat_id: String,
    attempt_key: String,
    mut claimed_at: Option<std::time::Instant>,
) {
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
        // A queue acknowledgement alone does not mean the harness has started.
        // Recovering a watcher after a restart must not emit a second timing.
        let mut observe_start = |event: &AgentEvent| {
            if (matches!(
                event,
                AgentEvent::SessionStarted { .. } | AgentEvent::ToolCall { .. }
            ) || matches!(event, AgentEvent::TextDelta { text } if !text.trim().is_empty()))
                && let Some(started) = claimed_at.take()
            {
                tracing::debug!(target: "first_word", ticket = %ticket_id, chat = %chat_id,
                    elapsed_ms = started.elapsed().as_millis() as u64, "bot.worker_started");
            }
        };
        for event in &replay {
            observe_start(&event.event);
            evidence.observe(&event.event);
        }
        let mut last_seq = replay.last().map(|event| event.seq).unwrap_or(0);
        if let Ok(Some(ticket)) = deps.bot.store().ticket(&ticket_id) {
            let _ = deps.bot.store().upsert_worker_snapshot(&evidence.snapshot(&ticket, &chat_id, "running"));
        }
        let mut ticker = tokio::time::interval(lease::HEARTBEAT);
        // The first tick is due at once; the lease was just taken.
        ticker.tick().await;
        // When the worker's last turn was interrupted and we are still
        // waiting for it to come back, and since when.
        let mut interrupted_at: Option<tokio::time::Instant> = None;
        'watch: loop {
            tokio::select! {
                event = rx.recv() => {
                    let event = match event {
                        Ok(event) => event,
                        Err(broadcast::error::RecvError::Lagged(skipped)) => {
                            tracing::warn!(target: "nia::bot", %ticket_id, %chat_id, skipped, "watch: event stream lagged, replaying from last sequence");
                            let (gap, new_rx) = match deps.sessions.subscribe(&chat_id, last_seq) {
                                Ok(subscription) => subscription,
                                Err(error) => {
                                    let reason = format!("worker 事件流丢失，无法恢复：{error}");
                                    let _ = crate::bot::dispatch::note_failure(&deps, &ticket_id, &reason);
                                    crate::bot::reporter::report_failure(&deps, &ticket_id, &chat_id, &reason);
                                    let _ = deps.bot.store().end_dispatch(&attempt_key, nia_bot::DISPATCH_LOST);
                                    break 'watch;
                                }
                            };
                            rx = new_rx;
                            let mut finished = false;
                            for missed in gap {
                                if missed.seq <= last_seq { continue; }
                                last_seq = missed.seq;
                                observe_start(&missed.event);
                                evidence.observe(&missed.event);
                                match apply(&deps, &ticket_id, &chat_id, &attempt_key, &missed, &evidence) {
                                    Watched::Finished => { finished = true; break; }
                                    Watched::Interrupted => interrupted_at = Some(tokio::time::Instant::now()),
                                    Watched::Continue => interrupted_at = None,
                                }
                            }
                            if finished { break 'watch; }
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
                            crate::bot::reporter::report_failure(&deps, &ticket_id, &chat_id, "worker 会话结束了，但没有结果");
                            let _ = deps.bot.store().end_dispatch(&attempt_key, nia_bot::DISPATCH_LOST);
                            break;
                        }
                    };
                    if event.seq <= last_seq {
                        continue;
                    }
                    last_seq = event.seq;
                    observe_start(&event.event);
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
                        crate::bot::reporter::report_failure(&deps, &ticket_id, &chat_id, "worker 被中断后没有回来");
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
    if let Ok(Some(ticket)) = deps.bot.store().ticket(ticket_id) {
        let status = match &event.event {
            AgentEvent::InputRequested { .. } | AgentEvent::ToolReviewed { .. } => "waiting",
            AgentEvent::Done { .. } => "finished",
            _ => "running",
        };
        let _ = deps.bot.store().upsert_worker_snapshot(&evidence.snapshot(&ticket, chat_id, status));
    }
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
                responsible: "owner".into(),
                wake_condition: "收到回答后恢复 worker".into(),
                expires_at: None,
            };
            if let Err(error) =
                store.set_ticket_status(ticket_id, TicketStatus::Waiting, Some(need), "worker")
            {
                tracing::warn!(target: "nia::bot", %ticket_id, %error, "watch: input");
            } else if let Ok(Some(ticket)) = store.ticket(ticket_id)
                && let Some(need) = ticket.need.as_ref()
            {
                crate::bot::reporter::report_waiting(deps, ticket_id, chat_id, need);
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
                responsible: "owner".into(),
                wake_condition: "人工批准或拒绝后恢复".into(),
                expires_at: None,
            };
            if let Err(error) =
                store.set_ticket_status(ticket_id, TicketStatus::Waiting, Some(need), "worker")
            {
                tracing::warn!(target: "nia::bot", %ticket_id, %error, "watch: approval");
            } else if let Ok(Some(ticket)) = store.ticket(ticket_id)
                && let Some(need) = ticket.need.as_ref()
            {
                crate::bot::reporter::report_waiting(deps, ticket_id, chat_id, need);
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
                            crate::bot::memory::propose_from_result(deps, &ticket, &outcome);
                            let has_pull_request = outcome.pull_request.is_some();
                            let needs_delivery_gate = has_pull_request || matches!(ticket.completion_policy,
                                nia_proto::bot::TicketCompletionPolicy::PullRequestCreated
                                | nia_proto::bot::TicketCompletionPolicy::PullRequestMerged);
                            if needs_delivery_gate {
                                let _ = store.upsert_delivery(&nia_bot::DeliveryRecord {
                                    ticket_id: ticket.id.clone(),
                                    stage: if outcome.pull_request.is_some() { nia_bot::DeliveryStage::Delivery } else { nia_bot::DeliveryStage::Before },
                                    pull_request: outcome.pull_request.clone(),
                                    ci_passed: outcome.ci_passed,
                                    review_pending: false,
                                    merged: outcome.merged,
                                    updated_at: chrono::Utc::now(),
                                });
                            }
                            if needs_delivery_gate && let Err(reason) = nia_bot::delivery::before_delivery(&ticket, &outcome) {
                                if let Err(error) = store.record_result(ticket_id, &outcome, "worker") {
                                    tracing::warn!(target: "nia::bot", %ticket_id, %error, "watch: before-delivery result");
                                } else {
                                    tracing::info!(target: "nia::bot", %ticket_id, reason, "watch: before-delivery blocked completion");
                                }
                                let failure = format!("before-delivery 检查失败：{reason}");
                                // Keep the worker session and worktree on the
                                // ticket: the retry continues in this same
                                // worker instead of starting a new one.
                                let _ = crate::bot::dispatch::note_delivery_failure(
                                    deps, ticket_id, &failure,
                                );
                                crate::bot::reporter::report_failure(deps, ticket_id, chat_id, &failure);
                                let _ = store.end_dispatch(attempt_key, nia_bot::DISPATCH_FINISHED);
                                let deps = deps.clone();
                                tokio::spawn(async move {
                                    crate::bot::scheduler::dispatch_queued(&deps).await;
                                });
                                return Watched::Finished;
                            }
                            // An open PR is a delivery workflow even when an
                            // old ticket retained the permissive worker-report
                            // policy. Keep it open for provider observations
                            // instead of silently closing on the worker text.
                            if has_pull_request
                                && ticket.completion_policy == nia_proto::bot::TicketCompletionPolicy::WorkerReport
                            {
                                let _ = store.record_result(ticket_id, &outcome, "worker");
                                crate::bot::reporter::report_result(deps, ticket_id, chat_id, result.as_deref());
                                let _ = store.end_dispatch(attempt_key, nia_bot::DISPATCH_FINISHED);
                                return Watched::Finished;
                            }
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
                    crate::bot::reporter::report_failure(deps, ticket_id, chat_id, &reason);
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
            "id": "NIA-1",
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

    #[test]
    fn the_ledger_records_changed_files_relative_to_the_worktree() {
        let mut ticket = ticket();
        ticket.worktree = Some(nia_proto::bot::WorktreeRef {
            path: "/Volumes/work/repo".into(),
            branch: "nia/NIA-1".into(),
        });
        let mut evidence = Evidence::default();
        evidence.observe(&AgentEvent::ToolCall {
            id: "c1".into(),
            call: ToolCall::EditFile {
                path: "/Volumes/work/repo/crates/engine/src/lib.rs".into(),
                old_string: None,
                new_string: None,
            },
        });
        evidence.observe(&AgentEvent::ToolCall {
            id: "c2".into(),
            call: ToolCall::WriteFile {
                path: "/tmp/outside/report.md".into(),
                content: None,
            },
        });
        let result = evidence.into_result(&ticket, None);
        assert_eq!(
            result.changed_files,
            vec![
                "crates/engine/src/lib.rs".to_owned(),
                "/tmp/outside/report.md".to_owned(),
            ]
        );
        let snapshot = evidence.snapshot(&ticket, "chat_1", "Running");
        assert_eq!(snapshot.changed_files, result.changed_files);
    }

    #[test]
    fn the_ledger_result_keeps_delivery_evidence_already_on_the_ticket() {
        let mut ticket = ticket();
        ticket.result = Some(serde_json::from_value(serde_json::json!({
            "pullRequest": "https://github.com/example/repo/pull/9",
            "ciPassed": true,
            "merged": false,
        })).expect("previous result"));
        let mut evidence = Evidence::default();
        evidence.text.push_str("新的结论");
        let result = evidence.into_result(&ticket, Some("新的结论"));
        assert_eq!(result.summary, "新的结论");
        assert_eq!(
            result.pull_request.as_deref(),
            Some("https://github.com/example/repo/pull/9")
        );
        assert!(result.ci_passed);
        assert!(!result.merged);
    }
}
