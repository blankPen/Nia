//! The engine-owned Bot reconciliation loop.
//!
//! Existing RPC paths still trigger an immediate scheduler pass. This loop is
//! the durable safety net: it recovers stale leases and starts queued work
//! after a restart, and periodically reconciles tickets when no UI is open.

use std::time::Duration;
use std::collections::HashMap;
use chrono::{Duration as ChronoDuration, Utc};
use futures::StreamExt;
use nia_proto::bot::TicketStatus;
use std::hash::{Hash, Hasher};

use tokio_util::sync::CancellationToken;

use super::{BotDeps, scheduler};

const RECONCILE_INTERVAL: Duration = Duration::from_secs(30);
const QUIET_NUDGE_AFTER: ChronoDuration = ChronoDuration::minutes(30);
const QUIET_NUDGE_COOLDOWN: ChronoDuration = ChronoDuration::minutes(30);
/// 记忆整理的后台周期：去重、归档低置信记忆、补任务摘要。
const MEMORY_CONSOLIDATE_INTERVAL: Duration = Duration::from_secs(30 * 60);

/// A cancellable handle to the engine-owned supervisor: cancel + await ends
/// the loop and aborts its delivery watchers, so nothing keeps holding `deps`
/// (and with it `doc_host`) after the engine shuts down.
pub struct Supervisor {
    cancel: CancellationToken,
    task: std::sync::Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl Supervisor {
    /// Start the engine-owned supervisor. The returned handle owns the loop's
    /// lifetime; [`Supervisor::shutdown`] cancels it and waits for it to
    /// finish, releasing every `deps` clone the loop and its watchers held.
    pub fn spawn(deps: BotDeps) -> Self {
        let cancel = CancellationToken::new();
        let task = tokio::spawn(run(deps, cancel.clone()));
        Supervisor {
            cancel,
            task: std::sync::Mutex::new(Some(task)),
        }
    }

    /// The token shared with the optional Feishu webhook listener so it ends
    /// alongside the supervisor.
    pub fn cancel_token(&self) -> CancellationToken {
        self.cancel.clone()
    }

    /// Stop the loop and wait for it to exit (its delivery watchers are
    /// aborted on the way out). Idempotent.
    pub async fn shutdown(&self) {
        self.cancel.cancel();
        let task = self
            .task
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(task) = task {
            let _ = task.await;
        }
    }
}

async fn run(deps: BotDeps, cancel: CancellationToken) {
    let mut nudged_at: HashMap<String, chrono::DateTime<Utc>> = HashMap::new();
    let mut delivery_watchers: HashMap<String, tokio::task::JoinHandle<()>> = HashMap::new();
    let verified_slots = std::sync::Arc::new(tokio::sync::Semaphore::new(2));
    start_enabled_channels(&deps).await;
    // Recover and reconcile before accepting the next scheduler pass.
    // This is the restart boundary that prevents duplicate workers.
    super::lease::recover_stale(deps.bot.store(), deps.bot.owner());
    recover_outcome_receipts(&deps);
    super::reconcile::reconcile(&deps);
    restore_watchers(&deps);
    super::tasks::restore_watchers(&deps);
    super::scheduled::restore_watchers(&deps);
    ensure_delivery_watchers(&deps, &mut delivery_watchers, &verified_slots);
    scheduler::dispatch_queued(&deps).await;
    super::reporter::flush_task_notices(&deps).await;
    super::outbox::flush(deps.bot.store(), &deps.channels, &deps.doc_host).await;
    crate::activity::info("bot", "supervisor.started", "BOT 后台监督器已启动，完成启动恢复与首轮调度")
        .data(supervisor_snapshot(&deps))
        .emit();
    let mut ticker = tokio::time::interval(RECONCILE_INTERVAL);
    let mut tickets_changed = deps.bot.watch_tickets();
    // 启动时先整理一次，之后每 30 分钟一次；放到后台任务里不阻塞首轮调度。
    let mut memory_ticker = tokio::time::interval(MEMORY_CONSOLIDATE_INTERVAL);
    memory_ticker.tick().await; // 丢弃立刻到期的第一个 tick，由下面显式触发
    {
        let deps = deps.clone();
        tokio::spawn(async move {
            super::memory::consolidate_all(&deps);
        });
    }
    loop {
        tokio::select! {
            _ = cancel.cancelled() => break,
            changed = tickets_changed.changed() => {
                if changed.is_err() { break; }
                ensure_delivery_watchers(&deps, &mut delivery_watchers, &verified_slots);
            }
            _ = memory_ticker.tick() => {
                let deps = deps.clone();
                tokio::spawn(async move {
                    super::memory::consolidate_all(&deps);
                });
            }
            _ = ticker.tick() => {
                // Re-read bindings so a channel added through the settings
                // page becomes live without restarting the engine. Adapter
                // credentials are kept per binding by the channel plugin.
                start_enabled_channels(&deps).await;
                super::reconcile::reconcile(&deps);
                scheduler::dispatch_queued(&deps).await;
                monitor_workers(&deps, &mut nudged_at).await;
                super::heartbeat::maybe_run(&deps).await;
                super::scheduled::tick(&deps).await;
                ensure_delivery_watchers(&deps, &mut delivery_watchers, &verified_slots);
                super::verified::flush_notices(&deps).await;
                super::reporter::flush_task_notices(&deps).await;
                super::outbox::flush(deps.bot.store(), &deps.channels, &deps.doc_host).await;
                crate::activity::info("bot", "supervisor.tick", "BOT 后台巡检完成")
                    .data(supervisor_snapshot(&deps))
                    .emit();
            }
        }
    }
    crate::activity::info("bot", "supervisor.stopped", "BOT 后台监督器已停止").emit();
    // Dropping the handles only detaches the watchers; abort them and await
    // their cancellation so no task keeps holding `deps` (and `doc_host`)
    // once shutdown returns.
    for (_, watcher) in delivery_watchers {
        watcher.abort();
        let _ = watcher.await;
    }
}

/// Counts of tickets by status for the periodic supervisor heartbeat log.
fn supervisor_snapshot(deps: &BotDeps) -> serde_json::Value {
    let store = deps.bot.store();
    let tickets = store.all_tickets().unwrap_or_default();
    let mut running = 0usize;
    let mut queued = 0usize;
    let mut waiting_for_person = 0usize;
    for ticket in &tickets {
        if ticket.status.is_closed() {
            continue;
        }
        match ticket.status {
            nia_proto::bot::TicketStatus::Running => running += 1,
            nia_proto::bot::TicketStatus::Todo => queued += 1,
            _ => waiting_for_person += 1,
        }
    }
    let due_outbox = store.due_outbox(Utc::now(), 64).map(|items| items.len()).unwrap_or(0);
    // Verified tickets whose automatic retrying stopped and now wait for a
    // person; surfaced in every patrol tick so they are never silently stuck.
    let verified_awaiting_person = tickets
        .iter()
        .filter(|ticket| super::verified::awaiting_person(ticket))
        .map(|ticket| ticket.id.clone())
        .collect::<Vec<_>>();
    serde_json::json!({
        "tickets": tickets.iter().filter(|t| !t.status.is_closed()).count(),
        "running": running,
        "queued": queued,
        "waiting": waiting_for_person,
        "verifiedAwaitingPerson": verified_awaiting_person,
        "dueOutbox": due_outbox,
        "owner": deps.bot.owner(),
    })
}

pub(super) fn recover_outcome_receipts(deps: &BotDeps) {
    let Ok(pending) = deps.bot.store().pending_outcome_receipts() else { return; };
    for (attempt_key, chat_id, message_id) in pending {
        let recorded = deps.doc_host.outcome_wake_recorded(&chat_id, &message_id).unwrap_or(false);
        if recorded && deps.bot.store().confirm_outcome_receipt(&attempt_key).unwrap_or(false) {
            tracing::info!(target: "nia::bot", %attempt_key, "outcome action wake is in the transcript; follow it instead of resending");
            crate::activity::info("bot", "outcome.recovered", "已确认上一轮动作结果写入会话，未重复发送")
                .chat(chat_id.clone())
                .data(serde_json::json!({"attemptKey": attempt_key, "messageId": message_id}))
                .emit();
        }
    }
}

async fn start_enabled_channels(deps: &BotDeps) {
    if let Ok(bindings) = deps.bot.store().all_channel_bindings() {
        for binding in bindings.into_iter().filter(|binding| binding.enabled) {
            if let Ok(Some(bot)) = deps.bot.store().bot(&binding.bot_id)
                && let Err(error) = super::channel::ensure_channel_session(deps, &bot)
            {
                tracing::warn!(target: "nia::bot", bot = %bot.id, %error, "Channel session unavailable");
            }
            let binding_id = binding.id.clone();
            let binding_bot = binding.bot_id.clone();
            if let Err(error) = deps.channels.start_binding(binding).await {
                tracing::warn!(target: "nia::bot", %error, "channel startup failed");
                crate::activity::error("bot", "channel.start_failed", format!("渠道绑定 {binding_id} 启动失败：{}", crate::activity::truncate_chars(&error.to_string(), 140)))
                    .bot(binding_bot)
                    .ok(false)
                    .error(error.to_string())
                    .data(serde_json::json!({"bindingId": binding_id}))
                    .emit();
            }
        }
    }
}

fn ensure_delivery_watchers(
    deps: &BotDeps,
    watchers: &mut HashMap<String, tokio::task::JoinHandle<()>>,
    verified_slots: &std::sync::Arc<tokio::sync::Semaphore>,
) {
    let Ok(tickets) = deps.bot.store().all_tickets() else { return; };
    let active_ids = tickets.iter().filter(|ticket| !ticket.status.is_closed()).map(|ticket| ticket.id.as_str()).collect::<std::collections::HashSet<_>>();
    let verified_ids = tickets.iter().filter(|ticket| super::verified::enabled(ticket))
        .map(|ticket| ticket.id.as_str()).collect::<std::collections::HashSet<_>>();
    watchers.retain(|ticket_id, task| {
        if !active_ids.contains(ticket_id.as_str()) && !verified_ids.contains(ticket_id.as_str()) {
            task.abort();
            false
        } else {
            !task.is_finished()
        }
    });
    for ticket in tickets.into_iter().filter(|ticket| !ticket.status.is_closed()) {
        let Some(worktree) = ticket.worktree.clone() else { continue; };
        if watchers.contains_key(&ticket.id) { continue; }
        let deps = deps.clone();
        let ticket_id = ticket.id.clone();
        crate::activity::info("bot", "watcher.started", format!("为工单 {} 启动交付监视器", ticket.id))
            .bot(ticket.bot_id.clone())
            .ticket(ticket.id.clone())
            .chat(ticket.worker_chat_id.clone().unwrap_or_default())
            .data(serde_json::json!({
                "kind": if super::verified::enabled(&ticket) { "verified" } else { "branch" },
                "worktree": ticket.worktree.as_ref().map(|w| w.path.clone()),
                "branch": ticket.worktree.as_ref().map(|w| w.branch.clone()),
            }))
            .emit();
        if super::verified::enabled(&ticket) {
            watchers.insert(ticket.id, tokio::spawn(super::verified::watch(
                deps, ticket_id, verified_slots.clone(),
            )));
            continue;
        }
        watchers.insert(ticket.id, tokio::spawn(async move {
            let mut stream = match deps.change_requests.watch_for_branch(
                std::path::Path::new(&worktree.path), Some(&worktree.branch),
            ).await {
                Ok(stream) => stream,
                Err(error) => {
                    tracing::debug!(target: "nia::bot", %ticket_id, %error, "delivery watcher unavailable");
                    crate::activity::warn("bot", "watcher.unavailable", format!("工单 {ticket_id} 的交付监视器不可用：{}", crate::activity::truncate_chars(&error.to_string(), 120)))
                        .ticket(ticket_id.clone())
                        .ok(false)
                        .error(error.to_string())
                        .emit();
                    return;
                }
            };
            while let Some(status) = stream.next().await {
                let previous = deps.bot.store().delivery_record(&ticket_id).ok().flatten();
                for event in delivery_events_from_status(previous.clone(), &ticket_id, &status) {
                    if let Err(error) = super::reconcile::apply_delivery_event(&deps, &event) {
                        tracing::warn!(target: "nia::bot", %ticket_id, %error, "delivery watcher event failed");
                        crate::activity::error("bot", "watcher.event_failed", format!("处理工单 {ticket_id} 的交付事件 {} 失败：{}", event.kind, crate::activity::truncate_chars(&error.to_string(), 120)))
                            .ticket(ticket_id.clone())
                            .ok(false)
                            .error(error.to_string())
                            .data(serde_json::json!({"eventKind": event.kind, "eventId": event.event_id}))
                            .emit();
                    }
                }
            }
        }));
    }
}

fn delivery_events_from_status(
    previous: Option<nia_bot::DeliveryRecord>,
    ticket_id: &str,
    status: &nia_proto::CheckoutChangeRequestStatus,
) -> Vec<nia_bot::DeliveryEvent> {
    let make_event = |kind: &str, summary: &str, pull_request: Option<String>, source: Option<String>| {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        (kind, summary, &pull_request, &source).hash(&mut hasher);
        nia_bot::DeliveryEvent {
            event_id: format!("provider:{ticket_id}:{:016x}", hasher.finish()),
            ticket_id: ticket_id.to_owned(), kind: kind.to_owned(), summary: summary.to_owned(),
            pull_request, source, received_at: status.updated_at,
        }
    };
    let change = status.change_request.as_ref();
    match change {
        None if previous.as_ref().is_some_and(|record| record.pull_request.is_some() && !record.merged) => {
            vec![make_event("pr_closed", "PR 已关闭但未合并", previous.and_then(|record| record.pull_request), None)]
        }
        None => Vec::new(),
        Some(change) => {
            if nia_proto::bot::real_pull_request_url(&change.url).is_none() {
                return Vec::new();
            }
            if change.state == nia_proto::ChangeRequestState::Merged {
                vec![make_event("pr_merged", "PR 已合并", Some(change.url.clone()), Some(change.provider.clone()))]
            } else if change.state == nia_proto::ChangeRequestState::Closed {
                vec![make_event("pr_closed", "PR 已关闭但未合并", Some(change.url.clone()), Some(change.provider.clone()))]
            } else {
                let source = Some(change.provider.clone());
                let pull_request = Some(change.url.clone());
                let mut events = Vec::new();
                if previous.as_ref().and_then(|record| record.pull_request.as_ref()).is_none() {
                    events.push(make_event("pr_created", "PR 已创建", pull_request.clone(), source.clone()));
                }
                if let Some(signals) = change.signals.as_ref() {
                    if signals.mergeability == nia_proto::ChangeRequestMergeability::Conflicting {
                        events.push(make_event("conflict", "PR 存在合并冲突", pull_request.clone(), source.clone()));
                    }
                    match signals.review_decision {
                        nia_proto::ChangeRequestReviewDecision::ChangesRequested => events.push(make_event("review_changes_requested", "PR 有 review 修改意见", pull_request.clone(), source.clone())),
                        nia_proto::ChangeRequestReviewDecision::Approved => events.push(make_event("review_approved", "PR review 已通过", pull_request.clone(), source.clone())),
                        _ => {}
                    }
                    match signals.ci {
                        nia_proto::change_request_assessment::CiState::Failed => events.push(make_event("ci_failed", "PR CI 失败", pull_request.clone(), source.clone())),
                        nia_proto::change_request_assessment::CiState::Passed => events.push(make_event("ci_passed", "PR CI 已通过", pull_request, source)),
                        _ => {}
                    }
                }
                events
            }
        }
    }
}

#[cfg(test)]
fn delivery_event_from_status(
    previous: Option<nia_bot::DeliveryRecord>,
    ticket_id: &str,
    status: &nia_proto::CheckoutChangeRequestStatus,
) -> Option<nia_bot::DeliveryEvent> {
    delivery_events_from_status(previous, ticket_id, status)
        .into_iter()
        .find(|event| event.kind != "pr_created")
}

async fn monitor_workers(
    deps: &BotDeps,
    nudged_at: &mut HashMap<String, chrono::DateTime<Utc>>,
) {
    let now = Utc::now();
    let Ok(dispatches) = deps.bot.store().live_dispatches() else { return; };
    for dispatch in dispatches {
        let Ok(Some(ticket)) = deps.bot.store().ticket(&dispatch.ticket_id) else { continue; };
        if ticket.paused || ticket.archived || ticket.status != TicketStatus::Running {
            continue;
        }
        let Some(chat_id) = dispatch.worker_chat_id else { continue; };
        let last_activity = deps.bot.store().worker_snapshot(&dispatch.ticket_id)
            .ok().flatten().and_then(|snapshot| snapshot.last_activity_at)
            .unwrap_or(ticket.updated_at)
            .max(ticket.updated_at);
        if now.signed_duration_since(last_activity) < QUIET_NUDGE_AFTER {
            continue;
        }
        if super::verified::enabled(&ticket) {
            let _ = deps.bot.store().queue_quiet_worker_notice(&dispatch.attempt_key);
            continue;
        }
        if nudged_at.get(&chat_id).is_some_and(|at| now.signed_duration_since(*at) < QUIET_NUDGE_COOLDOWN) {
            continue;
        }
        let prompt = "请汇报当前 Issue 进展、最近完成的步骤、下一步计划和是否遇到阻塞。不要停止正在运行的测试或编译。";
        match deps.sessions.steer(&chat_id, prompt, None).await {
            Ok(_) => {
                nudged_at.insert(chat_id, now);
                tracing::info!(target: "nia::bot", ticket = %dispatch.ticket_id, "sent quiet-worker progress nudge");
            }
            Err(error) => tracing::debug!(target: "nia::bot", ticket = %dispatch.ticket_id, %error, "quiet-worker nudge failed"),
        }
    }
}

fn restore_watchers(deps: &BotDeps) {
    let mut bound = std::collections::HashSet::new();
    if let Ok(dispatches) = deps.bot.store().live_dispatches() {
        for dispatch in dispatches {
            if dispatch.is_outcome_action() {
                continue;
            }
            let Some(chat_id) = dispatch.worker_chat_id else { continue; };
            bound.insert(dispatch.ticket_id.clone());
            super::watcher::spawn(
                deps.clone(),
                dispatch.ticket_id,
                chat_id,
                dispatch.attempt_key,
                None,
                None,
            );
        }
    }
    // Open tickets keep a resident binding even after their lease ended (the
    // worker finished a turn and the ticket waits on review / a new round).
    let Ok(tickets) = deps.bot.store().all_tickets() else { return; };
    for ticket in tickets {
        if ticket.status.is_closed()
            || ticket.control_stage != nia_proto::bot::ControlStage::Open
            || bound.contains(&ticket.id)
        {
            continue;
        }
        let Some(chat_id) = ticket
            .worker_chat_id
            .as_deref()
            .map(str::trim)
            .filter(|chat_id| !chat_id.is_empty())
        else {
            continue;
        };
        super::watcher::spawn_binder(deps.clone(), ticket.id.clone(), chat_id.to_string());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nia_proto::{ChangeRequestReviewDecision, ChangeRequestSignals, ChangeRequestState, ChangeRequestSummary};

    fn status(change_request: Option<ChangeRequestSummary>) -> nia_proto::CheckoutChangeRequestStatus {
        nia_proto::CheckoutChangeRequestStatus {
            checkout_id: "checkout".into(), device_id: "device".into(), cwd: "/tmp/wt".into(),
            branch: "nia/NIA-1".into(), change_request, updated_at: Utc::now(),
        }
    }

    fn pr(signals: Option<ChangeRequestSignals>, state: ChangeRequestState) -> ChangeRequestSummary {
        ChangeRequestSummary {
            provider: "github".into(), number: 7, title: "Bot work".into(),
            url: "https://github.com/blankPen/Nia/pull/7".into(), state,
            base_ref: "main".into(), head_ref: "nia/NIA-1".into(), signals,
        }
    }

    #[test]
    fn provider_status_becomes_stable_idempotent_delivery_events() {
        let event = delivery_event_from_status(None, "NIA-1", &status(Some(pr(
            Some(ChangeRequestSignals { review_decision: ChangeRequestReviewDecision::ChangesRequested, ..Default::default() }),
            ChangeRequestState::Open,
        )))).expect("review event");
        assert_eq!(event.kind, "review_changes_requested");
        let duplicate = delivery_event_from_status(None, "NIA-1", &status(Some(pr(
            Some(ChangeRequestSignals { review_decision: ChangeRequestReviewDecision::ChangesRequested, ..Default::default() }),
            ChangeRequestState::Open,
        )))).expect("duplicate review event");
        assert_eq!(event.event_id, duplicate.event_id);
    }

    #[test]
    fn a_closed_provider_request_is_reported_when_previous_delivery_exists() {
        let previous = nia_bot::DeliveryRecord {
            ticket_id: "NIA-1".into(), stage: nia_bot::DeliveryStage::Delivery,
            pull_request: Some("https://github.com/blankPen/Nia/pull/7".into()),
            ci_passed: false, review_pending: false, merged: false, updated_at: Utc::now(),
        };
        let event = delivery_event_from_status(Some(previous), "NIA-1", &status(None)).expect("closed event");
        assert_eq!(event.kind, "pr_closed");
        assert!(event.pull_request.is_some());
    }

    #[test]
    fn one_provider_snapshot_emits_all_independent_delivery_facts() {
        let events = delivery_events_from_status(None, "NIA-1", &status(Some(pr(
            Some(ChangeRequestSignals {
                review_decision: ChangeRequestReviewDecision::Approved,
                ci: nia_proto::change_request_assessment::CiState::Passed,
                ..Default::default()
            }),
            ChangeRequestState::Open,
        ))));
        assert_eq!(events.iter().map(|event| event.kind.as_str()).collect::<Vec<_>>(), vec!["pr_created", "review_approved", "ci_passed"]);
    }
}
