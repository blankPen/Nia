use std::{path::Path, sync::Arc, time::Duration};

use nia_proto::bot::{ControlStage, Ticket, TicketCompletionPolicy};
use tokio::sync::Semaphore;

use crate::source_control::{
    ChangeRequestError, CiClassification, DeliveryObservation, DeliveryReading,
};
use crate::EngineError;

use super::{BotDeps, binder, follow_up, lease, watcher};

const CHECK_INTERVAL: Duration = Duration::from_secs(15);
const OBSERVATION_LIFETIME: Duration = Duration::from_secs(10);

pub(super) fn enabled(ticket: &Ticket) -> bool {
    ticket.completion_policy == TicketCompletionPolicy::VerifiedPullRequest
}

fn conflict_authorized(deps: &BotDeps, ticket: &Ticket) -> bool {
    deps.bot.store().conflict_authorized(ticket).unwrap_or(false)
}

fn eligible(deps: &BotDeps, ticket: &Ticket) -> bool {
    enabled(ticket)
        && ticket.control_stage == ControlStage::Open
        && !ticket.status.is_closed()
        && !ticket.paused
        && !ticket.archived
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
    let mut changes = deps.bot.watch_tickets();
    let mut delivery_hints = crate::change_requests::subscribe_delivery_hints();
    loop {
        let store = deps.bot.store();
        let ticket = match store.ticket(&ticket_id) {
            Ok(Some(ticket)) if enabled(&ticket) && !ticket.status.is_closed() => ticket,
            _ => break,
        };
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
        let result = match reading {
            Ok(reading) => apply_reading(&deps, &ticket, reading, conflict_authorized(&deps, &ticket)).await,
            Err(error) => {
                tracing::debug!(target: "nia::bot", %ticket_id, %error, "verified delivery unavailable");
                wait(&deps, &ticket, "暂时无法核验 PR，等待重新查询；未确认交付", false)
            }
        };
        probes.complete(token, outcome, std::time::Instant::now());
        if let Err(error) = result {
            tracing::debug!(target: "nia::bot", %ticket_id, %error, "verified delivery changed or unavailable");
        }
        flush_notices(&deps).await;
        if store.ticket(&ticket_id).ok().flatten().is_some_and(|ticket| ticket.status.is_closed()) {
            break;
        }
    }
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
    authorized: bool,
) -> Result<(), EngineError> {
    use crate::bot::follow_up::{
        EvidenceSource, FollowUpAction, FollowUpDecision, Freshness, Observation,
    };
    match reading.ci {
        CiClassification::StaleRevision => {
            // A green check for an old commit never proves this commit is green.
            return wait(deps, ticket, "CI 结果属于旧提交，等待当前提交的检查；未确认交付", false);
        }
        CiClassification::InfrastructureFailure
        | CiClassification::Missing
        | CiClassification::CodeFailure => {
            let store = deps.bot.store();
            let repository = repository_from_ticket(ticket);
            let grant = store.outcome_grant(&ticket.bot_id, &ticket.project.space_id)?;
            let prior = store.outcome_attempt_count(&ticket.id, ticket.goal_revision, "checks")?;
            let observation = Observation {
                ticket_id: ticket.id.clone(),
                goal_revision: ticket.goal_revision,
                result_revision: ticket.result_revision,
                source: EvidenceSource::Checks,
                freshness: Freshness::Fresh,
                observed_at: chrono::Utc::now(),
                delivery: Some(reading.observation.clone()),
                ci: reading.ci,
            };
            let decision = follow_up::decide(
                ticket,
                &observation,
                prior,
                grant.as_ref(),
                repository.as_deref(),
                chrono::Utc::now(),
            );
            match decision {
                FollowUpDecision::Propose(FollowUpAction::RepairChecks) => {
                    return apply_check_repair(deps, ticket, &reading).await;
                }
                FollowUpDecision::Propose(FollowUpAction::RerunChecks) => {
                    return wait(
                        deps,
                        ticket,
                        "CI 被取消或超时，属于环境/偶发失败；没有 provider 条件重跑能力，未自动重跑",
                        true,
                    );
                }
                FollowUpDecision::NeedDecision(note) | FollowUpDecision::Triage(note) => {
                    return wait(deps, ticket, note, true);
                }
                _ => {}
            }
        }
        _ => {}
    }
    apply(deps, ticket, reading.observation, authorized).await
}

fn repository_from_ticket(ticket: &Ticket) -> Option<String> {
    ticket
        .result
        .as_ref()?
        .pull_request
        .as_deref()?
        .strip_prefix("https://github.com/")
        .map(|rest| rest.split('/').take(2).collect::<Vec<_>>().join("/"))
        .filter(|repository| repository.contains('/'))
}

async fn apply_check_repair(
    deps: &BotDeps,
    ticket: &Ticket,
    reading: &DeliveryReading,
) -> Result<(), EngineError> {
    if !eligible(deps, ticket) {
        return Ok(());
    }
    let store = deps.bot.store();
    let (Some(head), Some(base)) = (reading.head.as_deref(), reading.base.as_deref()) else {
        return Ok(());
    };
    let previous: Vec<_> = store.dispatches_for_ticket(&ticket.id)?
        .into_iter().filter(|action| action.event_id.starts_with("delivery-checks:")).collect();
    if previous.iter().any(|action| action.state != nia_bot::DISPATCH_FINISHED) {
        return wait(deps, ticket, "上次 CI 修复的结果尚未确认；未自动重发", true);
    }
    let Some(chat_id) = ticket.worker_chat_id.as_ref() else { return Ok(()); };
    if deps.sessions.session_status(chat_id).is_some_and(|session| {
        session.status == nia_proto::SessionStatus::Errored
    }) {
        return wait(deps, ticket, "原 worker 未正常结束，需要重试或取消；未发出 CI 修复", true);
    }
    let Some(worktree) = ticket.worktree.as_ref() else { return Ok(()); };
    let Some(url) = ticket.result.as_ref().and_then(|result| result.pull_request.as_ref())
        else { return Ok(()); };
    let observed = tokio::time::Instant::now();
    let Some(action) = store.claim_check_continuation(
        ticket, head, base, deps.bot.owner(), lease::LEASE,
    )? else {
        return wait(deps, ticket, "CI 仍失败，自动修复预算已用完或当前不允许", true);
    };
    let baseline = deps.sessions.journal_seq(chat_id);
    let message_id = format!("bot-delivery-action-{}", action.attempt_key);
    let prompt = format!(
        "当前 PR {url} 的提交 {head}（目标 `{target}` 的 base={base}）已有用户授权的 CI 失败修复。\
         继续使用当前工作树和分支 `{branch}`。先确认远端仍指向该提交且本地没有未归属改动，\
         只修复导致项目既有检查失败的代码或测试，然后运行同一个既有检查并普通 push 到本分支。\
         不得修改 CI 工作流来掩盖结果、跳过或禁用测试、伪造绿色、强推、合并 PR、开新 PR 或扩大需求；\
         语义不清或权限不足就停下说明。最后记录 PR 地址和验证结果。",
        branch = worktree.branch, target = ticket.project.base_branch,
    );
    let sent = deps.doc_host.deliver_wake_if(chat_id, &message_id, &prompt, || {
        observed.elapsed() <= OBSERVATION_LIFETIME
            && !binder::worker_is_active(deps, ticket)
            && store.begin_outcome_action(ticket, &action.attempt_key).unwrap_or(false)
    }).await;
    if matches!(sent, Ok(true)) {
        store.mark_outcome_action_sent(&action.attempt_key)?;
        watcher::spawn(deps.clone(), ticket.id.clone(), chat_id.clone(),
            action.attempt_key, None, Some(baseline));
        if store.ticket(&ticket.id)?.is_some_and(|current| {
            current.worker_chat_id.as_ref() == Some(chat_id)
                && (current.paused || current.status == nia_proto::bot::TicketStatus::Cancelled)
        }) {
            let _ = deps.sessions.interrupt(chat_id).await;
        }
        deps.bot.notify();
    } else {
        store.end_dispatch(&action.attempt_key, nia_bot::DISPATCH_LOST)?;
        wait(deps, ticket, "上次 CI 修复的结果尚未确认；未自动重发", true)?;
        sent?;
    }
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
            let event_id = format!("delivery-conflict:{head}:{base}");
            let actions = store.dispatches_for_ticket(&ticket.id)?;
            let previous: Vec<_> = actions.iter()
                .filter(|action| action.event_id.starts_with("delivery-conflict:")).collect();
            if previous.iter().any(|action| action.state != nia_bot::DISPATCH_FINISHED) {
                return wait(deps, ticket, "上次冲突续作的结果尚未确认；未自动重发", true);
            }
            if previous.len() >= 2 || previous.iter().any(|action| action.event_id == event_id) {
                return wait(deps, ticket, "PR 仍有冲突，已达到自动处理上限", true);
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
            let Some(action) = store.claim_delivery_continuation(
                ticket, &head, &base, deps.bot.owner(), lease::LEASE,
            )? else { return Ok(()); };
            let baseline = deps.sessions.journal_seq(chat_id);
            let message_id = format!("bot-delivery-action-{}", action.attempt_key);
            let prompt = format!(
                "只处理现有 PR {url} 的普通合并冲突。继续使用当前工作树和分支 `{branch}`。\
                 预期 PR head={head}，目标 `{target}` 的 base={base}。动手前确认远端版本仍一致、\
                 本地没有未归属改动；否则停下说明原因。解决后运行项目检查，普通 push 到同一分支。\
                 不得强推、合并 PR、开新 PR、修改目标分支或扩大需求范围。语义有歧义就停下说明，\
                 最后记录现有 PR 地址和验证结果。",
                branch = worktree.branch, target = ticket.project.base_branch,
            );
            let sent = deps.doc_host.deliver_wake_if(chat_id, &message_id, &prompt, || {
                observed.elapsed() <= OBSERVATION_LIFETIME
                    && !binder::worker_is_active(deps, ticket)
                    && store.begin_outcome_action(ticket, &action.attempt_key)
                        .unwrap_or(false)
            }).await;
            if matches!(sent, Ok(true)) {
                store.mark_outcome_action_sent(&action.attempt_key)?;
                watcher::spawn(deps.clone(), ticket.id.clone(), chat_id.clone(),
                    action.attempt_key, None, Some(baseline));
                if store.ticket(&ticket.id)?.is_some_and(|current| {
                    current.worker_chat_id.as_ref() == Some(chat_id)
                        && (current.paused || current.status == nia_proto::bot::TicketStatus::Cancelled)
                }) {
                    let _ = deps.sessions.interrupt(chat_id).await;
                }
                deps.bot.notify();
            } else {
                store.end_dispatch(&action.attempt_key, nia_bot::DISPATCH_LOST)?;
                wait(deps, ticket, "上次冲突续作的结果尚未确认；未自动重发", true)?;
                sent?;
            }
        }
        DeliveryObservation::Conflict { .. } => {
            wait(deps, ticket, "PR 有冲突；该项目未授权自动续作和推送", true)?;
        }
        DeliveryObservation::Waiting(note) => wait(deps, ticket, note, false)?,
        DeliveryObservation::Blocked(note) => wait(deps, ticket, note, true)?,
    }
    Ok(())
}

fn wait(deps: &BotDeps, ticket: &Ticket, note: &str, decision: bool) -> Result<(), EngineError> {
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
    use nia_proto::bot::{OutcomeAutomation, OutcomeGrant, TicketStatus};
    use nia_proto::{AgentEvent, DoneStatus};
    use serde_json::{Value, json};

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
        let bot = super::super::host::create_bot(&deps, super::super::host::NewBot {
            name: "Verified Delivery".into(), soul: String::new(), harness: HarnessId::Mock,
            model: None, policy: Default::default(),
            projects: vec![serde_json::from_value(json!({
                "spaceId": "repo", "alias": "repo", "baseBranch": "main", "checkout": "worktree",
            })).unwrap()],
        }).unwrap();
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
        deps.bot.store().set_outcome_grant(0, &OutcomeGrant {
            bot_id: bot.id.clone(), space_id: "repo".into(), repository: "acme/nia".into(),
            base_branch: "main".into(), mode: OutcomeAutomation::RepairConflicts,
            revision: 0, expires_at: Some(chrono::Utc::now() + chrono::Duration::hours(1)),
        }).unwrap();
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
        let head = "a".repeat(40);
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
        deps.sessions.stop_turn(stale.worker_chat_id.as_deref().unwrap()).await.unwrap();
        apply(&deps, &stale, conflict(), true).await.unwrap();
        assert!(deps.bot.store().ticket(stale_id).unwrap().unwrap().paused);
        assert_eq!(deps.bot.store().dispatches_for_ticket(stale_id).unwrap().len(), 1);
        let reply = rpc.call("CancelTicket", json!({"ticketId": stale_id})).await.unwrap();
        assert_eq!(reply["status"], Value::String("cancelled".into()));
        apply(&deps, &stale, DeliveryObservation::Ready { head: "c".repeat(40), base: "b".repeat(40) }, true).await.unwrap();
        assert_eq!(deps.bot.store().ticket(stale_id).unwrap().unwrap().status, TicketStatus::Cancelled);
        core.shutdown().await;
    }
}
