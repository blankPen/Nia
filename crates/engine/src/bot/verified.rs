use std::{path::Path, sync::Arc, time::Duration};

use nia_bot::{MergeReviewClaim, MergeReviewRecord};
use nia_proto::bot::{ControlStage, NeedKind, NeedSource, Ticket, TicketCompletionPolicy, TicketEvent, TicketStatus};
use tokio::sync::Semaphore;

use crate::source_control::{
    ChangeRequestError, CiClassification, DeliveryObservation, DeliveryReading,
};
use crate::EngineError;

use super::{BotDeps, binder, follow_up, lease};

const CHECK_INTERVAL: Duration = Duration::from_secs(15);
const MERGE_REVIEW_TIMEOUT: Duration = Duration::from_secs(30);

pub(super) fn enabled(ticket: &Ticket) -> bool {
    ticket.completion_policy == TicketCompletionPolicy::VerifiedPullRequest
}

/// A verified ticket whose delivery gate is waiting for a person: retries
/// were exhausted and escalated, CI needs a decision, or a repair grant is
/// missing. Heartbeat and patrol must see these instead of skipping every
/// verified ticket as engine-driven.
pub(super) fn awaiting_person(ticket: &Ticket) -> bool {
    enabled(ticket)
        && ticket.status == TicketStatus::Waiting
        && !ticket.paused
        && !ticket.archived
        && ticket.need.as_ref().is_some_and(|need| {
            need.kind == NeedKind::Review && need.source == NeedSource::Delivery
        })
}

fn eligible(deps: &BotDeps, ticket: &Ticket) -> bool {
    enabled(ticket)
        && ticket.control_stage == ControlStage::Open
        && !ticket.status.is_closed()
        && !ticket.paused
        && !ticket.archived
        && !ticket.need.as_ref().is_some_and(|need| {
            need.kind == nia_proto::bot::NeedKind::Unblock && need.source == nia_proto::bot::NeedSource::Policy
        })
        && !binder::worker_is_active(deps, ticket)
        && matches!(deps.bot.store().live_dispatch(&ticket.id), Ok(None))
        && ticket.worker_chat_id.as_deref().is_some_and(|chat| {
            deps.workspace.chat(chat).ok().flatten().is_some_and(|chat| {
                chat.device_id == deps.workspace.device_id()
                    && chat.cwd.as_deref() == ticket.worktree.as_ref().map(|tree| tree.path.as_str())
            })
        })
}

pub(super) async fn watch(deps: BotDeps, ticket_id: String, slots: Arc<Semaphore>) {
    let mut probes = follow_up::ProbeTracker::new();
    let mut last_reading: Option<DeliveryReading> = None;
    let mut retries: Option<nia_bot::VerifyRetryState> = None;
    let mut restored = false;
    let mut changes = deps.bot.watch_tickets();
    let mut delivery_hints = crate::change_requests::subscribe_delivery_hints();
    loop {
        let store = deps.bot.store();
        let ticket = match store.ticket(&ticket_id) {
            Ok(Some(ticket)) if enabled(&ticket) && !ticket.status.is_closed() => ticket,
            _ => {
                let _ = store.clear_verify_retry(&ticket_id, "closed");
                break;
            }
        };
        if !restored {
            restored = true;
            // A restart resumes the durable streak and pacing instead of
            // starting a fresh retry budget or a fresh backoff.
            match store.verify_retry_state(&ticket_id) {
                Ok(Some(state))
                    if state.goal_revision == ticket.goal_revision
                        && ticket.status == TicketStatus::Waiting =>
                {
                    let delay = if state.escalated {
                        follow_up::VERIFY_PATROL_INTERVAL
                    } else {
                        state
                            .next_retry_at
                            .map(|at| (at - chrono::Utc::now()).to_std().unwrap_or(Duration::ZERO))
                            .unwrap_or(Duration::ZERO)
                    };
                    probes.defer_until(std::time::Instant::now() + delay);
                    retries = Some(state);
                }
                Ok(Some(_)) => {
                    let _ = store.clear_verify_retry(&ticket_id, "stale");
                }
                _ => {}
            }
        }
        if let Some(state) = retries.as_ref() {
            if state.goal_revision != ticket.goal_revision {
                let _ = store.clear_verify_retry(&ticket_id, "goal-changed");
                retries = None;
            } else if ticket.status != TicketStatus::Waiting {
                let _ = store.clear_verify_retry(&ticket_id, "left-waiting");
                retries = None;
            }
        }
        let due = probes.due_in(std::time::Instant::now());
        if let Some(due) = due.filter(|due| !due.is_zero()) {
            let ready = match ticket.result.as_ref().and_then(|result| result.pull_request.as_deref()) {
                Some(url) => wait_for_ticket_or_delivery_hint(
                    &mut changes, &ticket_id, &mut delivery_hints, url, due,
                ).await,
                None => wait_for_change(&mut changes, &ticket_id, due).await,
            };
            if !ready { break; }
            continue;
        }
        let worktree = ticket.worktree.as_ref();
        let url = ticket.result.as_ref().and_then(|result| result.pull_request.as_deref());
        if !eligible(&deps, &ticket) || worktree.is_none() || url.is_none() {
            let ready = match url {
                Some(url) => wait_for_ticket_or_delivery_hint(
                    &mut changes, &ticket_id, &mut delivery_hints, url, CHECK_INTERVAL,
                ).await,
                None => wait_for_change(&mut changes, &ticket_id, CHECK_INTERVAL).await,
            };
            if !ready { break; }
            continue;
        }
        if let Ok(Some((attempt_key, delivered))) = store.unresolved_outcome_action(&ticket.id) {
            let detail = if delivered {
                "命令已出现在 worker 会话中，但执行结果不明"
            } else {
                "无法确认命令是否送达 worker"
            };
            let note = format!("{detail}（{attempt_key}）。请核对会话和远端结果；确认前不重发，也不结单。");
            let _ = wait(&deps, &ticket, &note, true);
            flush_notices(&deps).await;
            if !wait_for_change(&mut changes, &ticket_id, CHECK_INTERVAL).await { break; }
            continue;
        }
        let (Some(worktree), Some(url)) = (worktree, url) else { unreachable!() };
        let Ok(slot) = slots.acquire().await else { break; };
        if !eligible(&deps, &ticket) {
            drop(slot);
            continue;
        }
        let Some(token) = probes.try_begin(std::time::Instant::now()) else {
            drop(slot);
            continue;
        };
        let project = delivery_project(&deps, url);
        let reading = deps.change_requests.read_bound_delivery(
            &project, Path::new(&worktree.path), url, &worktree.branch,
            &ticket.project.base_branch, true,
        ).await;
        drop(slot);
        let outcome = match &reading {
            Err(ChangeRequestError::RateLimited) => follow_up::ProbeOutcome::RateLimited,
            Err(_) => follow_up::ProbeOutcome::Failed,
            Ok(reading) if last_reading.as_ref() == Some(reading) => follow_up::ProbeOutcome::Unchanged,
            Ok(_) => follow_up::ProbeOutcome::Changed,
        };
        if let Ok(reading) = &reading {
            last_reading = Some(reading.clone());
        }
        let mut delay_override: Option<Duration> = None;
        let mut apply_error: Option<EngineError> = None;
        match &reading {
            Err(error) => {
                tracing::debug!(target: "nia::bot", %ticket_id, %error, "verified delivery unavailable");
                match follow_up::classify_verify_failure(error) {
                    follow_up::VerifyDisposition::Retry { hold, rate_limited } => {
                        delay_override = Some(record_retry_attempt(
                            &deps, &ticket, &mut retries, &hold, rate_limited, chrono::Utc::now(),
                        ));
                    }
                    follow_up::VerifyDisposition::Human { reason, detail } => {
                        block_for_person(&deps, &ticket, &mut retries, reason, detail);
                    }
                    follow_up::VerifyDisposition::Settled => {}
                }
            }
            Ok(reading) => match follow_up::classify_verify_reading(reading) {
                follow_up::VerifyDisposition::Retry { hold, rate_limited } => {
                    delay_override = Some(record_retry_attempt(
                        &deps, &ticket, &mut retries, &hold, rate_limited, chrono::Utc::now(),
                    ));
                }
                _ => {
                    // A concrete observation ends the retry streak: the
                    // follow-up table now decides complete, repair or ask.
                    if retries.take().is_some() || store.verify_retry_state(&ticket_id).ok().flatten().is_some() {
                        let _ = store.clear_verify_retry(&ticket_id, "recovered");
                    }
                    if let Err(error) = apply_reading(&deps, &ticket, reading.clone()).await {
                        apply_error = Some(error);
                    }
                }
            },
        }
        match delay_override {
            Some(delay) => {
                probes.complete_after(token, outcome, delay, std::time::Instant::now());
            }
            None => {
                probes.complete(token, outcome, std::time::Instant::now());
            }
        }
        if let Some(error) = apply_error {
            tracing::debug!(target: "nia::bot", %ticket_id, %error, "verified delivery changed or unavailable");
        }
        flush_notices(&deps).await;
        if store.ticket(&ticket_id).ok().flatten().is_some_and(|ticket| ticket.status.is_closed()) {
            let _ = store.clear_verify_retry(&ticket_id, "closed");
            break;
        }
    }
}

const RETRY_RESPONSIBLE: &str = "engine";
const RETRY_WAKE_CONDITION: &str = "下次自动重查、PR observation 或 supervisor patrol";
const ESCALATED_RESPONSIBLE: &str = "owner";
const ESCALATED_WAKE_CONDITION: &str = "owner 重试、PR 状态变化或 supervisor patrol 自动重查";

/// What one retryable probe result means for the ticket's wait gate.
struct RetryPlan {
    streak: u32,
    escalated: bool,
    event_outcome: &'static str,
    note: String,
    decision_needed: bool,
    responsible: &'static str,
    wake_condition: &'static str,
    delay: Duration,
}

fn escalation_note(hold: &follow_up::VerifyHold, shown: u32) -> String {
    format!(
        "暂时无法核验 PR：{}；已连续重查 {shown} 次仍无法确认，已停止自动重查，改为每 {} 分钟由巡逻复查。请检查 GitHub 连接、PR 状态或 CI 结果后重试或取消；未确认交付",
        hold.detail,
        follow_up::VERIFY_PATROL_INTERVAL.as_secs() / 60,
    )
}

/// Pure retry policy: grow the consecutive streak, retry with backoff below
/// the cap, escalate to a person at the cap, then keep only the slow patrol
/// re-check while escalated.
fn plan_retry(
    goal_revision: u64,
    previous: Option<&nia_bot::VerifyRetryState>,
    hold: &follow_up::VerifyHold,
    rate_limited: bool,
    now: chrono::DateTime<chrono::Utc>,
) -> RetryPlan {
    let same_goal = previous.filter(|state| state.goal_revision == goal_revision);
    let streak = same_goal.map(|state| state.streak).unwrap_or(0).saturating_add(1);
    let shown = streak.min(follow_up::VERIFY_MAX_ATTEMPTS);
    if same_goal.is_some_and(|state| state.escalated) {
        return RetryPlan {
            streak,
            escalated: true,
            event_outcome: "patrol-recheck-failed",
            note: escalation_note(hold, shown),
            decision_needed: true,
            responsible: ESCALATED_RESPONSIBLE,
            wake_condition: ESCALATED_WAKE_CONDITION,
            delay: follow_up::VERIFY_PATROL_INTERVAL,
        };
    }
    if streak >= follow_up::VERIFY_MAX_ATTEMPTS {
        return RetryPlan {
            streak,
            escalated: true,
            event_outcome: "escalated",
            note: escalation_note(hold, shown),
            decision_needed: true,
            responsible: ESCALATED_RESPONSIBLE,
            wake_condition: ESCALATED_WAKE_CONDITION,
            delay: follow_up::VERIFY_PATROL_INTERVAL,
        };
    }
    let delay = follow_up::verify_retry_delay(streak, rate_limited);
    let next = now + chrono::Duration::from_std(delay).unwrap_or_else(|_| chrono::Duration::zero());
    RetryPlan {
        streak,
        escalated: false,
        event_outcome: "retrying",
        note: format!(
            "暂时无法核验 PR：{}（第 {streak}/{} 次重查，下次 {}）；未确认交付",
            hold.detail,
            follow_up::VERIFY_MAX_ATTEMPTS,
            nia_proto::local_time::local_display(next),
        ),
        decision_needed: false,
        responsible: RETRY_RESPONSIBLE,
        wake_condition: RETRY_WAKE_CONDITION,
        delay,
    }
}

/// Persist one retryable attempt (state, wait note and event) and return the
/// delay until the next probe.
fn record_retry_attempt(
    deps: &BotDeps,
    ticket: &Ticket,
    retries: &mut Option<nia_bot::VerifyRetryState>,
    hold: &follow_up::VerifyHold,
    rate_limited: bool,
    now: chrono::DateTime<chrono::Utc>,
) -> Duration {
    let plan = plan_retry(ticket.goal_revision, retries.as_ref(), hold, rate_limited, now);
    let next_retry_at =
        Some(now + chrono::Duration::from_std(plan.delay).unwrap_or_else(|_| chrono::Duration::zero()));
    let update = nia_bot::VerifyRetryUpdate {
        goal_revision: ticket.goal_revision,
        streak: plan.streak,
        escalated: plan.escalated,
        reason: hold.reason.to_string(),
        detail: hold.detail.to_string(),
        next_retry_at,
        event_outcome: plan.event_outcome.to_string(),
        note: plan.note,
        decision_needed: plan.decision_needed,
        responsible: plan.responsible.to_string(),
        wake_condition: plan.wake_condition.to_string(),
    };
    let store = deps.bot.store();
    match store.record_verify_retry(ticket, &update) {
        Ok(Some(state)) => {
            *retries = Some(state);
            deps.bot.notify();
        }
        Ok(None) => {
            if let Ok(state) = store.verify_retry_state(&ticket.id) {
                *retries = state;
            }
        }
        Err(error) => {
            tracing::debug!(target: "nia::bot", ticket = %ticket.id, %error, "verified retry state not recorded");
        }
    }
    plan.delay
}

/// A configuration/credential/binding failure a retry cannot fix: hand the
/// wait straight to a person with an explicit reason, owner and wake
/// condition instead of burning the retry budget.
fn block_for_person(
    deps: &BotDeps,
    ticket: &Ticket,
    retries: &mut Option<nia_bot::VerifyRetryState>,
    reason: &'static str,
    detail: &'static str,
) {
    let store = deps.bot.store();
    *retries = None;
    let _ = store.clear_verify_retry(&ticket.id, "blocked-human");
    let note = format!("无法核验 PR：{detail}；需要先修复后再重试或取消；未确认交付");
    let responsible = "owner";
    let wake_condition = "owner 修复 GitHub 连接或认证后重试，或 supervisor patrol 重新评估";
    let Ok(changed) = store.record_verified_gate(ticket, &note, true, responsible, wake_condition) else {
        return;
    };
    if !changed {
        return;
    }
    let _ = store.append_event(&TicketEvent {
        id: 0,
        ticket_id: ticket.id.clone(),
        at: chrono::Utc::now(),
        kind: "verified-retry".into(),
        actor: "engine".into(),
        data: serde_json::json!({
            "outcome": "blocked-human",
            "attempt": 0,
            "reason": reason,
            "detail": detail,
            "escalated": true,
            "responsible": responsible,
            "wakeCondition": wake_condition,
            "note": note,
            "goalRevision": ticket.goal_revision,
        }),
    });
    deps.bot.notify();
}

fn delivery_project(deps: &BotDeps, url: &str) -> Arc<tokio::sync::Mutex<tokio::time::Instant>> {
    let repository = url.strip_prefix("https://github.com/")
        .map(|rest| rest.split('/').take(2).collect::<Vec<_>>().join("/"))
        .unwrap_or_else(|| url.to_string());
    deps.change_requests.delivery_project(&repository)
}

async fn wait_for_ticket_or_delivery_hint(
    changes: &mut tokio::sync::watch::Receiver<Vec<nia_proto::bot::TicketSummary>>,
    ticket_id: &str,
    delivery_hints: &mut tokio::sync::broadcast::Receiver<String>,
    url: &str,
    delay: Duration,
) -> bool {
    let hint = async {
        loop {
            match delivery_hints.recv().await {
                Ok(target) if target == url.to_ascii_lowercase() => return true,
                Ok(_) => {}
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                Err(_) => return false,
            }
        }
    };
    tokio::select! {
        _ = tokio::time::sleep(delay) => true,
        changed = wait_for_change(changes, ticket_id, delay) => changed,
        _ = hint => true,
    }
}

/// Wait for a ticket-list change (a cheap wakeup from any Nia-side write) or
/// the due time. False means the watch stream is gone.
async fn wait_for_change(
    changes: &mut tokio::sync::watch::Receiver<Vec<nia_proto::bot::TicketSummary>>,
    ticket_id: &str,
    delay: Duration,
) -> bool {
    let changed = async {
        while changes.changed().await.is_ok() {
            if changes.borrow_and_update().iter().any(|row| row.id == ticket_id) {
                return true;
            }
        }
        false
    };
    tokio::select! {
        _ = tokio::time::sleep(delay) => true,
        changed = changed => changed,
    }
}

async fn apply_reading(
    deps: &BotDeps,
    ticket: &Ticket,
    reading: DeliveryReading,
) -> Result<(), EngineError> {
    use crate::bot::follow_up::{
        EvidenceSource, FollowUpAction, FollowUpDecision, Freshness, Observation,
    };
    let store = deps.bot.store();
    let auto_merge = store.bot(&ticket.bot_id)?.is_some_and(|bot| bot.policy.auto_merge_pr);
    let prior = store.outcome_attempt_count(&ticket.id, ticket.goal_revision)?;
    let now = chrono::Utc::now();
    let observation = Observation {
        ticket_id: ticket.id.clone(),
        goal_revision: ticket.goal_revision,
        control_revision: ticket.control_revision,
        result_revision: ticket.result_revision,
        source: if reading.ci.is_some() { EvidenceSource::Checks } else { EvidenceSource::PullRequest },
        freshness: Freshness::Fresh,
        observed_at: now,
        delivery: Some(reading.observation.clone()),
        ci: reading.ci.unwrap_or(CiClassification::Unknown),
    };
    match follow_up::decide(ticket, &observation, prior, auto_merge) {
        FollowUpDecision::Propose(FollowUpAction::RepairConflicts) =>
            apply(deps, ticket, reading.observation, true).await,
        FollowUpDecision::NeedDecision(note) => {
            let note = super::triage::with_signals(note, &reading.check_signals);
            wait(deps, ticket, &note, true)
        }
        FollowUpDecision::Triage(note) => {
            let (Some(head), Some(base)) = (reading.head.as_deref(), reading.base.as_deref()) else {
                return wait(deps, ticket, note, true);
            };
            super::triage::run(deps, ticket, head, base, reading.check_counts, &reading.check_signals).await
        }
        FollowUpDecision::Verify => match reading.observation {
            DeliveryObservation::Waiting(note) => wait(deps, ticket, note, false),
            _ => Ok(()),
        },
        FollowUpDecision::Complete { head, base } => {
            if auto_merge {
                merge_delivery(deps, ticket, &reading, &head, &base).await
            } else {
                apply(deps, ticket, DeliveryObservation::Ready { head, base }, false).await
            }
        }
        FollowUpDecision::Wait => Ok(()),
    }
}

/// The Bot allows auto-merging PRs: before calling `gh pr merge --merge`,
/// have the Bot's pinned model judge the PR for risk. A risky PR, an
/// unavailable model or an unreadable answer all report to the user and
/// leave the PR unmerged. The verdict is persisted per (ticket, head, base)
/// so repeated probes neither re-ask the model nor merge without review.
async fn merge_delivery(
    deps: &BotDeps,
    ticket: &Ticket,
    reading: &DeliveryReading,
    head: &str,
    base: &str,
) -> Result<(), EngineError> {
    let store = deps.bot.store();
    let bot = store.bot(&ticket.bot_id)?;
    if !bot.as_ref().is_some_and(|bot| bot.policy.auto_merge_pr) {
        return apply(deps, ticket, DeliveryObservation::Ready { head: head.to_owned(), base: base.to_owned() }, false).await;
    }
    if reading.head.as_deref() != Some(head) || reading.base.as_deref() != Some(base) {
        return Ok(());
    }
    if !eligible(deps, ticket) || super::scheduler::foreground_busy(deps, 1) {
        return Ok(());
    }
    let Some(url) = ticket.result.as_ref().and_then(|result| result.pull_request.clone()) else {
        return Ok(());
    };
    let Some(worktree) = ticket.worktree.as_ref() else { return Ok(()); };
    let Some(bot) = bot.filter(|bot| !bot.paused) else { return Ok(()); };
    let Some(model) = super::native::pinned_model_for_bot(&bot, &deps.bot) else {
        return wait(deps, ticket, "已允许自动合并 PR，但当前没有可用的模型进行合并前风险判断，未自动合并。", true);
    };
    let Ok(slot) = deps.bot.triage_slot.try_acquire() else { return Ok(()); };
    let record = match store.claim_merge_review(ticket, head, base, model.name())? {
        MergeReviewClaim::Started => {
            let material = deps.change_requests.delivery_review_material(Path::new(&worktree.path), &url).await;
            let verdict = match material {
                Ok(material) if material.head == head => {
                    tokio::time::timeout(
                        MERGE_REVIEW_TIMEOUT,
                        super::merge_risk::assess(model.as_ref(), &material),
                    ).await.ok().flatten()
                }
                _ => None,
            };
            let (verdict, concerns) = match verdict {
                Some(super::merge_risk::RiskVerdict::Safe) => ("safe", String::new()),
                Some(super::merge_risk::RiskVerdict::Risky { concerns }) => ("risky", concerns.join("；")),
                None => (
                    "risky",
                    "无法完成合并前风险判断（模型未返回有效结论或无法读取 PR 内容），未自动合并。".to_string(),
                ),
            };
            if !store.finish_merge_review(ticket, head, base, verdict, &concerns)? {
                return Ok(());
            }
            MergeReviewRecord {
                verdict: Some(verdict.to_string()),
                concerns,
                merge_state: None,
                merge_note: String::new(),
            }
        }
        MergeReviewClaim::Existing(record) => record,
        MergeReviewClaim::InFlight | MergeReviewClaim::Stale => return Ok(()),
    };
    drop(slot);
    act_on_review(deps, ticket, &url, &worktree.path, head, base, record).await
}

/// Carry out a stored merge risk review: report risky findings, merge once
/// when the verdict is safe, and never retry a failed merge automatically.
async fn act_on_review(
    deps: &BotDeps,
    ticket: &Ticket,
    url: &str,
    worktree_path: &str,
    head: &str,
    base: &str,
    record: MergeReviewRecord,
) -> Result<(), EngineError> {
    let store = deps.bot.store();
    if !eligible(deps, ticket) {
        return Ok(());
    }
    if record.verdict.as_deref() != Some("safe") {
        let concerns = if record.concerns.trim().is_empty() {
            "模型认为该 PR 存在风险"
        } else {
            record.concerns.trim()
        };
        let note = format!("自动合并前的风险判断认为有风险，未自动合并：{concerns}");
        return wait(deps, ticket, &note, true);
    }
    if record.merge_state.as_deref() == Some("merged") {
        return complete_merged(deps, ticket, head, base);
    }
    if record.merge_state.as_deref() == Some("failed") {
        let note = format!(
            "自动合并 PR 失败：{}。未自动合并，请检查分支保护、权限或冲突后手动处理。",
            record.merge_note.trim()
        );
        return wait(deps, ticket, &note, true);
    }
    // The switch may have been turned off while the risk review ran.
    let enabled = store.bot(&ticket.bot_id)?
        .is_some_and(|bot| bot.policy.auto_merge_pr && !bot.paused);
    if !enabled {
        return apply(deps, ticket, DeliveryObservation::Ready { head: head.to_owned(), base: base.to_owned() }, false).await;
    }
    if !store.ticket(&ticket.id)?.as_ref().is_some_and(|current| eligible(deps, current)) {
        return Ok(());
    }
    match deps.change_requests.merge_delivery(Path::new(worktree_path), url, head).await {
        Ok(()) => {
            store.record_merge_result(&ticket.id, ticket.result_revision, head, base, true, "")?;
            complete_merged(deps, ticket, head, base)
        }
        Err(error) => {
            let note = merge_error_note(error);
            store.record_merge_result(&ticket.id, ticket.result_revision, head, base, false, &note)?;
            let message = format!("自动合并 PR 失败：{note}。未自动合并，请检查分支保护、权限或冲突后手动处理。");
            wait(deps, ticket, &message, true)
        }
    }
}

fn merge_error_note(error: ChangeRequestError) -> &'static str {
    match error {
        ChangeRequestError::Authentication | ChangeRequestError::CliUnavailable =>
            "gh 未登录或没有合并权限",
        ChangeRequestError::RateLimited => "GitHub API 限流",
        ChangeRequestError::Timeout => "请求超时",
        ChangeRequestError::Decode => "GitHub 返回无法解析的结果",
        _ => "gh pr merge 执行失败（可能是分支保护、权限或新的冲突）",
    }
}

fn complete_merged(
    deps: &BotDeps,
    ticket: &Ticket,
    head: &str,
    base: &str,
) -> Result<(), EngineError> {
    let Some(mut result) = ticket.result.clone() else { return Ok(()); };
    result.ci_passed = true;
    result.merged = true;
    deps.bot.store().complete_verified_merged_pull_request(ticket, &result, (head, base))?;
    deps.bot.notify();
    Ok(())
}

async fn apply(
    deps: &BotDeps,
    ticket: &Ticket,
    observation: DeliveryObservation,
    authorized: bool,
) -> Result<(), EngineError> {
    if !eligible(deps, ticket) {
        return Ok(());
    }
    let store = deps.bot.store();
    if !store.ticket(&ticket.id)?.as_ref().is_some_and(|current| eligible(deps, current)) {
        return Ok(());
    }
    match observation {
        DeliveryObservation::Ready { head, base } => {
            let Some(mut result) = ticket.result.clone() else { return Ok(()); };
            result.ci_passed = true;
            result.merged = false;
            store.complete_verified_pull_request(ticket, &result, (&head, &base))?;
            deps.bot.notify();
        }
        DeliveryObservation::Conflict { head, base } if authorized => {
            if super::scheduler::foreground_busy(deps, 2) {
                return Ok(());
            }
            let Some(chat_id) = ticket.worker_chat_id.as_ref() else { return Ok(()); };
            if deps.sessions.session_status(chat_id).is_some_and(|session| {
                session.status == nia_proto::SessionStatus::Errored
            }) {
                return wait(deps, ticket, "原 worker 未正常结束，需要重试或取消；未发出冲突续作", true);
            }
            let Some(worktree) = ticket.worktree.as_ref() else { return Ok(()); };
            let Some(url) = ticket.result.as_ref().and_then(|result| result.pull_request.as_ref())
                else { return Ok(()); };
            let observed = tokio::time::Instant::now();
            if !super::outcome_action::checkout_allows_automatic_edit(deps, ticket, &head).await? {
                return Ok(());
            }
            let action = match store.claim_delivery_continuation(
                ticket, &head, &base, deps.bot.owner(), lease::LEASE,
            ) {
                Ok(action) => action,
                Err(nia_bot::store::StoreError::DispatchAtCapacity) => return Ok(()),
                Err(error) => return Err(error.into()),
            };
            let Some(action) = action else {
                return wait(deps, ticket, "PR 仍有冲突；已达到自动修复上限，或自动合并已被关闭", true);
            };
            let prompt = format!(
                "用户已允许自动合并 PR，这个 PR 目前在自动合并前出现了普通合并冲突。\
                 只处理现有 PR {url} 的合并冲突。继续使用当前工作树和分支 `{branch}`。\
                 预期 PR head={head}，目标 `{target}` 的 base={base}。动手前确认远端版本仍一致、\
                 本地没有未归属改动；否则停下说明原因。解决后运行项目检查，普通 push 到同一分支。\
                 不得强推、合并 PR、开新 PR、修改目标分支或扩大需求范围。语义有歧义就停下说明，\
                 最后记录现有 PR 地址和验证结果。",
                branch = worktree.branch, target = ticket.project.base_branch,
            );
            super::outcome_action::deliver(deps, ticket, chat_id, action, observed, &prompt).await?;
        }
        DeliveryObservation::Conflict { .. } => {
            wait(deps, ticket, "PR 有冲突；未允许自动合并 PR，未自动续作", true)?;
        }
        DeliveryObservation::Waiting(note) => wait(deps, ticket, note, false)?,
        DeliveryObservation::Blocked(note) => wait(deps, ticket, note, true)?,
    }
    Ok(())
}

pub(super) fn wait(deps: &BotDeps, ticket: &Ticket, note: &str, decision: bool) -> Result<(), EngineError> {
    if eligible(deps, ticket) && deps.bot.store().record_verified_wait(ticket, note, decision)? {
        deps.bot.notify();
    }
    Ok(())
}

pub(super) async fn flush_notices(deps: &BotDeps) {
    super::reporter::flush_verified_notices(deps).await;
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::{EngineCore, HarnessId};
    use nia_proto::bot::TicketStatus;
    use nia_proto::{AgentEvent, DoneStatus};
    use serde_json::{Value, json};

    #[test]
    fn retry_plan_backs_off_escalates_at_the_cap_and_then_only_patrols() {
        let now = chrono::Utc::now();
        let timeout = follow_up::VerifyHold { reason: "github-timeout", detail: "GitHub 请求超时" };
        let state = |streak: u32, escalated: bool| nia_bot::VerifyRetryState {
            ticket_id: "NIA-1".into(),
            goal_revision: 3,
            streak,
            escalated,
            last_reason: "github-timeout".into(),
            last_detail: "GitHub 请求超时".into(),
            next_retry_at: None,
            escalated_at: None,
        };

        // Below the cap: retryable external wait owned by the engine, with a
        // note that names the reason, the attempt count and the next probe.
        let first = plan_retry(3, None, &timeout, false, now);
        assert_eq!(first.streak, 1);
        assert!(!first.escalated);
        assert_eq!(first.event_outcome, "retrying");
        assert!(!first.decision_needed);
        assert_eq!(first.responsible, RETRY_RESPONSIBLE);
        assert_eq!(first.delay, Duration::from_secs(30));
        assert!(first.note.contains("GitHub 请求超时"));
        assert!(first.note.contains("第 1/8 次重查"));
        assert!(first.note.contains("未确认交付"));

        let second = plan_retry(3, Some(&state(1, false)), &timeout, false, now);
        assert_eq!(second.streak, 2);
        assert_eq!(second.delay, Duration::from_secs(60));
        assert!(!second.escalated);

        // A different goal revision starts a fresh budget.
        let fresh = plan_retry(4, Some(&state(7, false)), &timeout, false, now);
        assert_eq!(fresh.streak, 1);
        assert!(!fresh.escalated);

        // At the cap: stop automatic retrying, wait on a person with an
        // explicit owner and wake condition, and notify.
        let capped = plan_retry(3, Some(&state(7, false)), &timeout, false, now);
        assert_eq!(capped.streak, 8);
        assert!(capped.escalated);
        assert_eq!(capped.event_outcome, "escalated");
        assert!(capped.decision_needed);
        assert_eq!(capped.responsible, ESCALATED_RESPONSIBLE);
        assert_eq!(capped.wake_condition, ESCALATED_WAKE_CONDITION);
        assert_eq!(capped.delay, follow_up::VERIFY_PATROL_INTERVAL);
        assert!(capped.note.contains("已连续重查 8 次"));
        assert!(capped.note.contains("停止自动重查"));
        assert!(capped.note.contains("巡逻复查"));

        // Escalated: the patrol re-check stays escalated with the same note
        // and only records the failed recheck, never restarting fast retries.
        let patrol = plan_retry(3, Some(&state(8, true)), &timeout, false, now);
        assert_eq!(patrol.streak, 9);
        assert!(patrol.escalated);
        assert_eq!(patrol.event_outcome, "patrol-recheck-failed");
        assert_eq!(patrol.note, capped.note);
        assert!(patrol.decision_needed);
        assert_eq!(patrol.delay, follow_up::VERIFY_PATROL_INTERVAL);

        // Rate limiting waits out the provider cooldown but still counts.
        let limited = plan_retry(3, None, &timeout, true, now);
        assert_eq!(limited.delay, follow_up::PROBE_RATE_LIMITED);
        assert!(!limited.escalated);
    }

    async fn settled(deps: &BotDeps, id: &str, revision: u64) -> Ticket {
        tokio::time::timeout(Duration::from_secs(15), async {
            loop {
                let ticket = deps.bot.store().ticket(id).unwrap().unwrap();
                if ticket.result_revision >= revision && ticket.status == TicketStatus::Waiting
                    && eligible(deps, &ticket)
                {
                    return ticket;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }).await.unwrap_or_else(|_| panic!("worker did not settle: {:?}", deps.bot.store().events(id)))
    }

    #[tokio::test]
    async fn verified_delivery_runs_one_turn_in_the_original_worktree_and_reports_without_a_model() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        for args in [
            &["init", "-b", "main"][..],
            &["-c", "user.name=Bot Test", "-c", "user.email=test@acme.invalid",
                "commit", "--allow-empty", "-m", "fixture"][..],
        ] {
            let output = std::process::Command::new("git").current_dir(&repo).args(args).output().unwrap();
            assert!(output.status.success(), "{:?}", output);
        }
        let runtime = dir.path().join("engine");
        let core = EngineCore::assemble(
            &runtime, Arc::new(crate::default_registry()), HarnessId::Mock, None,
        ).unwrap();
        core.bot_supervisor.shutdown().await;
        core.registry.register(Arc::new(nia_harness::mock::MockHarness {
            script: vec![
                AgentEvent::TextDelta { text: "PR: https://github.com/acme/nia/pull/7".into() },
                AgentEvent::Done { status: DoneStatus::Completed, result: None, error: None, session_id: None },
            ],
        }));
        core.repos.set_worktree_settings(nia_proto::WorktreeSettings {
            use_custom_directory: true,
            custom_directory: Some(dir.path().join("worktrees").to_string_lossy().into_owned()),
        }).await.unwrap();
        core.workspace.create_space("repo", &core.device_id, repo.to_str().unwrap(), None, true).unwrap();
        let deps = BotDeps {
            bot: core.bot.clone(), workspace: core.workspace.clone(), repos: core.repos.clone(),
            doc_host: core.doc_host.clone(), sessions: core.sessions.clone(),
            channels: Arc::new(super::super::channel_host::from_env()),
            change_requests: core.change_requests.clone(),
        };
        let mut bot = super::super::host::create_bot(&deps, super::super::host::NewBot {
            name: "Verified Delivery".into(), soul: String::new(), harness: HarnessId::Mock,
            model: None, policy: Default::default(),
            projects: vec![serde_json::from_value(json!({
                "spaceId": "repo", "alias": "repo", "baseBranch": "main", "checkout": "worktree",
            })).unwrap()],
        }).unwrap();
        bot.policy.auto_merge_pr = true;
        deps.bot.store().upsert_bot(&bot).unwrap();
        let home = bot.home_chat_id.as_deref().unwrap();
        let rpc = nia_rpc::memory_client(core.rpc_service());
        let ticket_reply = rpc.call("CreateTicket", json!({
            "botId": bot.id,
            "spaceId": "repo",
            "title": "修复并交付 PR",
            "request": "修复并交付 CI 通过的 PR，不要合并",
            "doneMeans": "开 PR 且当前提交 CI 通过",
            "completionPolicy": "verified-pull-request",
        })).await.unwrap();
        let ticket: Ticket = serde_json::from_value(ticket_reply).unwrap();
        let first = settled(&deps, &ticket.id, 1).await;
        let home_seq = tokio::time::timeout(Duration::from_secs(15), async {
            loop {
                let seq = deps.sessions.journal_seq(home);
                if seq > 0 && !deps.sessions.turn_in_flight(home) {
                    break seq;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }).await.expect("opening turn settles");
        assert_eq!(first.status, TicketStatus::Waiting);
        assert_eq!(first.result.as_ref().unwrap().pull_request.as_deref(), Some("https://github.com/acme/nia/pull/7"));
        let chat = first.worker_chat_id.as_deref().unwrap();
        let path = Path::new(&first.worktree.as_ref().unwrap().path);
        let head = deps.repos.git(&["rev-parse", "HEAD"], Some(path)).await.unwrap().trim().to_owned();
        let base = "b".repeat(40);
        let conflict = || DeliveryObservation::Conflict { head: head.clone(), base: base.clone() };
        apply(&deps, &first, DeliveryObservation::Waiting("等 CI"), true).await.unwrap();
        assert!(deps.bot.store().inbox_items().unwrap().is_empty());
        apply(&deps, &first, conflict(), true).await.unwrap();
        let next = settled(&deps, &ticket.id, first.result_revision + 1).await;
        assert_eq!(next.worker_chat_id, first.worker_chat_id);
        assert_eq!(next.worktree, first.worktree);
        apply(&deps, &next, conflict(), true).await.unwrap();
        let dispatches = deps.bot.store().dispatches_for_ticket(&ticket.id).unwrap();
        assert_eq!(dispatches.len(), 2, "{dispatches:?}");
        let worker = deps.doc_host.open(chat).unwrap();
        let worker_entries = worker.doc().read_entries_shared().unwrap();
        assert_eq!(worker_entries.iter().filter(|row| row.id.starts_with("bot-delivery-action-")).count(), 1);

        apply(&deps, &next, DeliveryObservation::Ready { head: "c".repeat(40), base: base.clone() }, true).await.unwrap();
        let done = deps.bot.store().ticket(&ticket.id).unwrap().unwrap();
        assert_eq!(done.status, TicketStatus::Done);
        assert!(!done.result.as_ref().unwrap().merged);
        let view = binder::ticket_view(&deps, &done).outcome.unwrap();
        assert_eq!(view.kind, "verified");
        assert_eq!(view.evidence.unwrap().freshness, "fresh");
        flush_notices(&deps).await;
        flush_notices(&deps).await;
        let entries = deps.doc_host.open(home).unwrap().doc().read_entries_shared().unwrap();
        assert_eq!(entries.iter().filter(|row| row.id.starts_with("bot-verified-notice-")).count(), 1);
        assert!(!deps.sessions.turn_in_flight(home));
        assert_eq!(deps.sessions.journal_seq(home), home_seq);
        assert!(deps.bot.store().pending_verified_notices().unwrap().is_empty());

        let stale_reply = rpc.call("CreateTicket", json!({
            "botId": bot.id, "spaceId": "repo", "title": "会被停止的任务",
            "request": "开 PR", "doneMeans": "当前 CI 通过", "completionPolicy": "verified-pull-request",
        })).await.unwrap();
        let stale_id = stale_reply["id"].as_str().unwrap();
        let stale = settled(&deps, stale_id, 1).await;
        let stale_path = Path::new(&stale.worktree.as_ref().unwrap().path);
        let stale_head = deps.repos.git(&["rev-parse", "HEAD"], Some(stale_path)).await.unwrap().trim().to_owned();
        std::fs::write(stale_path.join("human-edit.txt"), "手工改动").unwrap();
        apply(&deps, &stale, DeliveryObservation::Conflict { head: stale_head, base: base.clone() }, true).await.unwrap();
        let paused = deps.bot.store().ticket(stale_id).unwrap().unwrap();
        assert!(paused.paused);
        assert_eq!(paused.control_revision, stale.control_revision + 1);
        assert!(paused.need.unwrap().note.contains("工作树有改动"));
        assert_eq!(std::fs::read_to_string(stale_path.join("human-edit.txt")).unwrap(), "手工改动");
        assert_eq!(deps.bot.store().dispatches_for_ticket(stale_id).unwrap().len(), 1);

        std::fs::remove_file(stale_path.join("human-edit.txt")).unwrap();
        let resumed = rpc.call("ControlOutcome", json!({
            "ticketId": stale_id, "goalRevision": paused.goal_revision, "controlRevision": paused.control_revision,
            "command": { "kind": "resume" },
        })).await.unwrap();
        assert_eq!(resumed["paused"], false);
        deps.sessions.stop_turn(stale.worker_chat_id.as_deref().unwrap()).await.unwrap();
        apply(&deps, &stale, conflict(), true).await.unwrap();
        assert!(deps.bot.store().ticket(stale_id).unwrap().unwrap().paused);
        assert_eq!(deps.bot.store().dispatches_for_ticket(stale_id).unwrap().len(), 1);
        let reply = rpc.call("CancelTicket", json!({"ticketId": stale_id})).await.unwrap();
        assert_eq!(reply["status"], Value::String("cancelled".into()));
        apply(&deps, &stale, DeliveryObservation::Ready { head: "c".repeat(40), base: "b".repeat(40) }, true).await.unwrap();
        assert_eq!(deps.bot.store().ticket(stale_id).unwrap().unwrap().status, TicketStatus::Cancelled);

        let recovery_reply = rpc.call("CreateTicket", json!({
            "botId": bot.id, "spaceId": "repo", "title": "重启前已经写入会话",
            "request": "开 PR", "doneMeans": "当前 CI 通过", "completionPolicy": "verified-pull-request",
        })).await.unwrap();
        let recovery_id = recovery_reply["id"].as_str().unwrap();
        let recovery = settled(&deps, recovery_id, 1).await;
        let recovery_chat = recovery.worker_chat_id.as_deref().unwrap();
        let store = deps.bot.store();
        let action = store.claim_delivery_continuation(&recovery, &head, &base, deps.bot.owner(), lease::LEASE)
            .unwrap().unwrap();
        assert!(store.begin_outcome_action(&recovery, &action.attempt_key).unwrap());
        let message_id = format!("{}{}", super::super::frontdesk::OUTCOME_WAKE, action.attempt_key);
        let worker_doc = deps.doc_host.open(recovery_chat).unwrap();
        worker_doc.doc().push_message(&nia_doc::SessionMessageEntry {
            id: message_id.clone(),
            role: nia_doc::MessageRole::User,
            parts: vec![nia_doc::MessagePart::Text { id: "repair".into(), text: "自动修复 PR".into() }],
            created_at: chrono::Utc::now().timestamp_millis(),
            device_id: core.device_id.clone(),
            status: None,
            continuation_of: None,
            duration_ms: None,
        }).unwrap();
        deps.doc_host.flush_all();
        store.recover_leases(std::slice::from_ref(&action)).unwrap();
        assert_eq!(store.unresolved_outcome_action(recovery_id).unwrap(), Some((action.attempt_key.clone(), false)));

        core.shutdown().await;
        drop(worker_doc);
        drop(worker);
        drop(rpc);
        drop(deps);
        drop(core);
        let restarted = EngineCore::assemble(
            &runtime, Arc::new(crate::default_registry()), HarnessId::Mock, None,
        ).unwrap();
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if restarted.bot.store().unresolved_outcome_action(recovery_id).unwrap()
                    == Some((action.attempt_key.clone(), true))
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }).await.expect("restart reconciles the persisted worker message");
        let restarted_rpc = nia_rpc::memory_client(restarted.rpc_service());
        let details = restarted_rpc.call("GetTicket", json!({"ticketId": recovery_id})).await.unwrap();
        assert_eq!(details["unresolvedAction"]["delivered"], true);
        assert_eq!(details["unresolvedAction"]["canResolve"], true);
        let current = restarted.bot.store().ticket(recovery_id).unwrap().unwrap();
        assert_eq!(current.status, TicketStatus::Waiting);
        assert!(restarted.bot.store().complete_verified_pull_request(
            &current, current.result.as_ref().unwrap(), (&head, &base),
        ).is_err());
        assert!(restarted.bot.store().claim_delivery_continuation(&current, &base, &head, restarted.bot.owner(), lease::LEASE).unwrap().is_none());
        assert_eq!(restarted.doc_host.open(recovery_chat).unwrap().doc().read_entries_shared().unwrap()
            .iter().filter(|row| row.id == message_id).count(), 1);
        let resolved = restarted_rpc.call("ControlOutcome", json!({
            "ticketId": recovery_id, "goalRevision": current.goal_revision, "controlRevision": current.control_revision,
            "command": { "kind": "resolve-action", "attemptKey": action.attempt_key, "note": "核对 PR，没有新的提交" },
        })).await.unwrap();
        assert_eq!(resolved["status"], "waiting");
        assert_eq!(resolved["paused"], true);
        assert_eq!(resolved["controlRevision"], current.control_revision + 1);
        restarted.shutdown().await;
    }

    struct FakeMergeLookup {
        calls: std::sync::Mutex<Vec<(String, String, String)>>,
        result: Result<(), ChangeRequestError>,
    }

    #[async_trait::async_trait]
    impl crate::source_control::CheckoutChangeRequestLookup for FakeMergeLookup {
        async fn inspect_checkout(
            &self,
            _cwd: &Path,
        ) -> Result<crate::source_control::CheckoutSourceContext, ChangeRequestError> {
            Err(ChangeRequestError::UnsupportedRepository)
        }

        async fn resolve_github_source(
            &self,
            _source: &crate::source_control::CheckoutSourceContext,
        ) -> Result<Option<nia_proto::ChangeRequestSummary>, ChangeRequestError> {
            Ok(None)
        }

        async fn merge_bound_delivery(
            &self,
            cwd: &Path,
            url: &str,
            head: &str,
        ) -> Result<(), ChangeRequestError> {
            self.calls.lock().unwrap().push((
                cwd.to_string_lossy().into_owned(),
                url.to_owned(),
                head.to_owned(),
            ));
            self.result
        }
    }

    #[tokio::test]
    async fn risky_review_reports_without_merging_and_safe_review_merges_once() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        for args in [
            &["init", "-b", "main"][..],
            &["-c", "user.name=Bot Test", "-c", "user.email=test@acme.invalid",
                "commit", "--allow-empty", "-m", "fixture"][..],
        ] {
            let output = std::process::Command::new("git").current_dir(&repo).args(args).output().unwrap();
            assert!(output.status.success(), "{:?}", output);
        }
        let runtime = dir.path().join("engine");
        let core = EngineCore::assemble(
            &runtime, Arc::new(crate::default_registry()), HarnessId::Mock, None,
        ).unwrap();
        core.bot_supervisor.shutdown().await;
        core.registry.register(Arc::new(nia_harness::mock::MockHarness {
            script: vec![
                AgentEvent::TextDelta { text: "PR: https://github.com/acme/nia/pull/8".into() },
                AgentEvent::Done { status: DoneStatus::Completed, result: None, error: None, session_id: None },
            ],
        }));
        core.repos.set_worktree_settings(nia_proto::WorktreeSettings {
            use_custom_directory: true,
            custom_directory: Some(dir.path().join("worktrees").to_string_lossy().into_owned()),
        }).await.unwrap();
        core.workspace.create_space("repo", &core.device_id, repo.to_str().unwrap(), None, true).unwrap();
        let fake = Arc::new(FakeMergeLookup {
            calls: std::sync::Mutex::new(Vec::new()),
            result: Ok(()),
        });
        let deps = BotDeps {
            bot: core.bot.clone(), workspace: core.workspace.clone(), repos: core.repos.clone(),
            doc_host: core.doc_host.clone(), sessions: core.sessions.clone(),
            channels: Arc::new(super::super::channel_host::from_env()),
            change_requests: crate::change_requests::CheckoutChangeRequests::new(
                core.repos.clone(), &core.device_id, fake.clone(),
            ),
        };
        let mut bot = super::super::host::create_bot(&deps, super::super::host::NewBot {
            name: "Auto Merge".into(), soul: String::new(), harness: HarnessId::Mock,
            model: None, policy: Default::default(),
            projects: vec![serde_json::from_value(json!({
                "spaceId": "repo", "alias": "repo", "baseBranch": "main", "checkout": "worktree",
            })).unwrap()],
        }).unwrap();
        bot.policy.auto_merge_pr = true;
        deps.bot.store().upsert_bot(&bot).unwrap();
        let rpc = nia_rpc::memory_client(core.rpc_service());
        let ticket_reply = rpc.call("CreateTicket", json!({
            "botId": bot.id,
            "spaceId": "repo",
            "title": "修复并自动合并 PR",
            "request": "修复并交付 CI 通过的 PR",
            "doneMeans": "开 PR 且当前提交 CI 通过",
            "completionPolicy": "verified-pull-request",
        })).await.unwrap();
        let ticket: Ticket = serde_json::from_value(ticket_reply).unwrap();
        let ticket = settled(&deps, &ticket.id, 1).await;
        let url = ticket.result.as_ref().unwrap().pull_request.clone().unwrap();
        let path = ticket.worktree.as_ref().unwrap().path.clone();
        let head = deps.repos.git(&["rev-parse", "HEAD"], Some(Path::new(&path))).await.unwrap().trim().to_owned();
        let base = "b".repeat(40);
        let store = deps.bot.store();

        let risky = MergeReviewRecord {
            verdict: Some("risky".into()),
            concerns: "修改了发布脚本且没有回滚方案".into(),
            merge_state: None,
            merge_note: String::new(),
        };
        act_on_review(&deps, &ticket, &url, &path, &head, &base, risky).await.unwrap();
        assert!(fake.calls.lock().unwrap().is_empty());
        let waiting = store.ticket(&ticket.id).unwrap().unwrap();
        assert_eq!(waiting.status, TicketStatus::Waiting);
        assert!(waiting.result.as_ref().is_some_and(|result| !result.merged));
        assert!(waiting.need.as_ref().unwrap().note.contains("修改了发布脚本且没有回滚方案"));

        assert!(matches!(
            store.claim_merge_review(&ticket, &head, &base, "model").unwrap(),
            MergeReviewClaim::Started
        ));
        assert!(store.finish_merge_review(&ticket, &head, &base, "safe", "").unwrap());
        let MergeReviewClaim::Existing(safe) =
            store.claim_merge_review(&ticket, &head, &base, "model").unwrap()
        else {
            panic!("expected the stored safe review");
        };
        assert_eq!(safe.verdict.as_deref(), Some("safe"));
        act_on_review(&deps, &ticket, &url, &path, &head, &base, safe).await.unwrap();
        let calls = fake.calls.lock().unwrap().clone();
        assert_eq!(calls, vec![(path.clone(), url.clone(), head.clone())]);
        let done = store.ticket(&ticket.id).unwrap().unwrap();
        assert_eq!(done.status, TicketStatus::Done);
        assert!(done.result.as_ref().unwrap().merged);
        let view = binder::ticket_view(&deps, &done).outcome.unwrap();
        assert_eq!(view.kind, "verified");
        assert_eq!(view.label, "已核验并合并");

        assert_eq!(fake.calls.lock().unwrap().len(), 1);
        core.shutdown().await;
    }
}
