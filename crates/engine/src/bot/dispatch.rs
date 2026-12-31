//! Turning a ticket into a worker: worktree, session, dispatch packet.
//!
//! The worker is an ordinary top-level chat on the project's device — same
//! harness, same permissions, same approval flow as any chat the person
//! starts. What makes it a worker is only that the ticket remembers its chat
//! id and that its first message is the packet below.
//!
//! The order of the steps is the point of this module. The ticket is
//! **claimed** in the ledger before anything is created: one transaction, one
//! conditional write, so two schedulers racing for the same ticket produce
//! one worker between them, and a crash in the middle leaves a lease to
//! recover rather than a worker nobody knows about.

use std::path::Path;

use nia_bot::BotFiles;
use nia_bot::{DISPATCH_FAILED, DispatchLease};
use nia_proto::bot::{CheckoutMode, WorktreeRef};
use nia_proto::Ticket;

use crate::EngineError;
use crate::bot::BotDeps;
use crate::bot::lease;
use crate::repos::BranchName;

/// What a dispatch attempt came to.
#[derive(Debug)]
pub enum DispatchOutcome {
    /// The worker is running.
    Started(Ticket),
    /// Somebody else got the ticket first: another scheduler, or the same
    /// trigger arriving twice. Nothing was created.
    Taken,
    /// There is no worker capacity now. The ticket stays queued untouched.
    Deferred,
}

pub(super) fn ticket_trace(store: &nia_bot::BotStore, ticket_id: &str) -> String {
    if let Ok(Some(request)) = store.request_for_ticket(ticket_id) {
        let incoming = request.incoming;
        return match incoming.origin {
            nia_bot::intake::Origin::Feishu(event) => super::channel::inbound_trace(&event),
            nia_bot::intake::Origin::Desktop { .. } => {
                crate::activity::message_trace(&incoming.chat_id, &incoming.message_id)
            }
        };
    }
    if let Ok(Some(topic)) = store.topic_binding_for_ticket(ticket_id) {
        return crate::activity::channel_trace(&topic.binding_id, &topic.origin_message_id);
    }
    format!("ticket-{ticket_id}")
}

pub(crate) fn attempt_trace(store: &nia_bot::BotStore, attempt_key: &str) -> String {
    match store.dispatch_by_key(attempt_key) {
        Ok(Some(lease)) => ticket_trace(store, &lease.ticket_id),
        _ => crate::activity::dispatch_trace(attempt_key),
    }
}

/// Dispatch one ticket for one trigger.
///
/// `event_id` names the trigger that asked for the dispatch. The same
/// trigger twice is the same dispatch: while the first attempt is alive the
/// second one is refused, so a repeated trigger never makes a second worker.
pub async fn dispatch_ticket_for(
    deps: &BotDeps,
    ticket_id: &str,
    event_id: &str,
) -> Result<DispatchOutcome, EngineError> {
    let trace = ticket_trace(deps.bot.store(), ticket_id);
    let started = std::time::Instant::now();
    let result = crate::activity::in_trace(
        trace.clone(),
        dispatch_ticket_inner(deps, ticket_id, event_id, None),
    )
    .await;
    log_dispatch_result(result, trace, ticket_id, event_id, started)
}

/// Build the worker for a ticket whose claim was already taken in the ledger.
///
/// Creating a ticket can claim it in the same transaction (when a slot is
/// free), then call this directly with that lease instead of waiting for the
/// scheduler to pick it up after a fruitless `todo` stopover.
pub async fn dispatch_with_lease(
    deps: &BotDeps,
    ticket: Ticket,
    lease: DispatchLease,
) -> Result<DispatchOutcome, EngineError> {
    let ticket_id = ticket.id.clone();
    let event_id = lease.event_id.clone();
    let trace = ticket_trace(deps.bot.store(), &ticket_id);
    let started = std::time::Instant::now();
    let result = crate::activity::in_trace(
        trace.clone(),
        dispatch_ticket_inner(deps, &ticket_id, &event_id, Some(lease)),
    )
    .await;
    log_dispatch_result(result, trace, &ticket_id, &event_id, started)
}

fn log_dispatch_result(
    result: Result<DispatchOutcome, EngineError>,
    trace: String,
    ticket_id: &str,
    event_id: &str,
    started: std::time::Instant,
) -> Result<DispatchOutcome, EngineError> {
    let (event, decision) = match &result {
        Ok(DispatchOutcome::Started(_)) => return result,
        Ok(DispatchOutcome::Taken) => (
            crate::activity::debug("bot", "dispatch.skipped", "工单已被领取或不再可执行"),
            "taken",
        ),
        Ok(DispatchOutcome::Deferred) => (
            crate::activity::info("bot", "dispatch.deferred", "没有空闲执行器，工单继续排队"),
            "capacity",
        ),
        Err(error) => (
            crate::activity::error("bot", "dispatch.failed", "工单派发失败").error(error.to_string()),
            "failed",
        ),
    };
    event.trace(trace)
        .ticket(ticket_id)
        .ok(result.is_ok())
        .duration(started.elapsed())
        .data(serde_json::json!({"eventId": event_id, "decision": decision}))
        .emit();
    result
}

async fn dispatch_ticket_inner(
    deps: &BotDeps,
    ticket_id: &str,
    event_id: &str,
    preclaimed: Option<DispatchLease>,
) -> Result<DispatchOutcome, EngineError> {
    let store = deps.bot.store();
    let mut ticket = store
        .ticket(ticket_id)?
        .ok_or_else(|| EngineError::Other(format!("no such ticket: {ticket_id}")))?;
    let bot = store
        .bot(&ticket.bot_id)?
        .ok_or_else(|| EngineError::Other(format!("no such bot: {}", ticket.bot_id)))?;
    let space = deps
        .workspace
        .space(&ticket.project.space_id)?
        .ok_or_else(|| EngineError::Other(format!("no such space: {}", ticket.project.space_id)))?;

    // Claim first. The ticket is `running` in the ledger before anything
    // exists in the world, so a crash from here on leaves a lease behind —
    // something recovery can act on — instead of a worker nobody owns.
    let lease = match preclaimed {
        Some(lease) => lease,
        None => match store.claim_ticket(ticket_id, event_id, deps.bot.owner(), lease::LEASE) {
            Ok(Some(lease)) => lease,
            Ok(None) => return Ok(DispatchOutcome::Taken),
            Err(nia_bot::store::StoreError::DispatchAtCapacity) => {
                return Ok(DispatchOutcome::Deferred);
            }
            Err(error) => return Err(EngineError::Other(error.to_string())),
        },
    };
    crate::activity::info("bot", "dispatch.claimed", "调度器已领取工单，准备执行器")
        .bot(&bot.id)
        .ticket(ticket_id)
        .ok(true)
        .data(serde_json::json!({"eventId": event_id, "attemptKey": lease.attempt_key, "attempt": lease.attempt}))
        .emit();
    let Some(claimed_ticket) = store.ticket(ticket_id)? else {
        return Ok(DispatchOutcome::Taken);
    };
    if ticket.project != claimed_ticket.project {
        give_up(deps, ticket_id, &lease, None, "项目绑定已变化，请重新派发");
        return Ok(DispatchOutcome::Taken);
    }
    ticket = claimed_ticket;

    // A ticket can be opened without a base branch: a project binding not
    // chosen yet (for one picked from this device's spaces) leaves it empty,
    // and empty means the repository's own default branch. Fill it and keep
    // it on the ticket before git is asked anything, so the only failures
    // left are a missing repository or a branch that really vanished.
    if ticket.project.base_branch.trim().is_empty() {
        match deps.repos.default_branch(Path::new(&space.path)).await {
            Some(branch) if !branch.trim().is_empty() => {
                match store.set_dispatch_base_branch(&lease, &branch) {
                    Ok(true) => {}
                    Ok(false) => {
                        release_stopped_claim(store, &lease)?;
                        return Ok(DispatchOutcome::Taken);
                    }
                    Err(error) => {
                        give_up(deps, ticket_id, &lease, None, &error.to_string());
                        return Err(error.into());
                    }
                }
                ticket.project.base_branch = branch;
            }
            _ => {}
        }
    }

    let claimed_at = std::time::Instant::now();
    // A ticket requeued after a before-delivery failure still has its worker
    // session and worktree. Continue in that same worker — same chat, same
    // worktree, same branch — instead of starting a second one. Only when the
    // recorded worker is really gone does this fall through to a fresh worker.
    if let Some(chat_id) = reusable_worker_chat(deps, &ticket) {
        return continue_worker(
            deps,
            &ticket,
            &lease,
            &space.path,
            &chat_id,
            event_id,
            claimed_at,
        );
    }
    // Worktree mode isolates the ticket from every other one; shared mode runs
    // in the project folder itself (and the scheduler keeps it alone there).
    let (path, branch, worktree) = match ticket.project.checkout {
        CheckoutMode::Worktree if super::verified::enabled(&ticket)
            && let Some(worktree) = ticket.worktree.as_ref()
            && Path::new(&worktree.path).is_dir() =>
        {
            (worktree.path.clone(), worktree.branch.clone(), Some(worktree.clone()))
        }
        CheckoutMode::Worktree => {
            let base_sha = match deps.repos.bot_worktree_base(
                Path::new(&space.path), &ticket.project.base_branch,
            ).await {
                Ok(sha) => sha,
                Err(error) => {
                    let note = format!("项目「{}」的基分支「{}」不可用：{error}",
                        ticket.project.alias, ticket.project.base_branch);
                    give_up(deps, ticket_id, &lease, None, &note);
                    return Err(EngineError::Other(note));
                }
            };
            let name = BranchName {
                namespace: "nia".to_string(),
                slug: worker_slug(&ticket),
            };
            let made = match deps
                .repos
                .create_worktree_named(Path::new(&space.path), &base_sha, &name)
                .await
            {
                Ok(made) => made,
                Err(error) => {
                    give_up(deps, ticket_id, &lease, None, &error.to_string());
                    return Err(error);
                }
            };
            let worktree = WorktreeRef {
                path: made.path.clone(),
                branch: made.branch.clone(),
            };
            // Write the checkout down before anything else can use it: a
            // crash from here on leaves a ledger row the cleanup can find.
            if let Err(error) = store.record_worktree(
                ticket_id,
                Some(&lease.attempt_key),
                &space.path,
                &worktree,
                &ticket.project.base_branch,
                Some(&base_sha),
            ) {
                let _ = deps
                    .repos
                    .delete_worktree(Path::new(&space.path), Path::new(&made.path))
                    .await;
                give_up(deps, ticket_id, &lease, None, &error.to_string());
                return Err(EngineError::Other(error.to_string()));
            }
            (made.path, made.branch, Some(worktree))
        }
        CheckoutMode::Shared => (
            space.path.clone(),
            ticket.project.base_branch.clone(),
            None,
        ),
    };

    let config = bot.worker_config();
    let chat_id = uuid::Uuid::new_v4().to_string();
    if let Err(error) = deps.workspace.create_chat_hosted(
        &chat_id,
        Some(&space.id),
        None,
        None,
        Some(config),
        Some(path.clone()),
        None,
        None,
    ) {
        give_up(deps, ticket_id, &lease, worktree.as_ref(), &error.to_string());
        return Err(error);
    }
    let _ = deps
        .workspace
        .rename_chat(&chat_id, &format!("{} · {}", ticket.id, ticket.title));
    let _ = deps.workspace.set_chat_branch(&chat_id, &branch);

    match store.bind_dispatch_worker(&lease, &chat_id, worktree.as_ref(), lease::LEASE) {
        Ok(true) => {}
        Ok(false) => {
            let _ = deps.workspace.delete_chat(&chat_id);
            release_stopped_claim(store, &lease)?;
            return Ok(DispatchOutcome::Taken);
        }
        Err(error) => {
            let _ = deps.workspace.delete_chat(&chat_id);
            give_up(deps, ticket_id, &lease, worktree.as_ref(), &error.to_string());
            return Err(error.into());
        }
    }

    let files = BotFiles::new(deps.bot.folder(&bot.folder));
    // Bots created before `worker.md` existed get the template here, before
    // the packet points the worker at it. A customized file is left alone.
    let _ = files.write_bot_guide();
    let mut packet = crate::bot::prompt::dispatch_packet(&bot, &ticket, &files, &path, &branch);
    let skills = store.active_skill_revisions(&bot.id).unwrap_or_default();
    let skill_refs: Vec<_> = skills
        .iter()
        .map(|skill| serde_json::json!({ "name": skill.name, "revision": skill.revision }))
        .collect();
    if !skills.is_empty() {
        packet.push_str("\n\n[已批准的工作技能：只适用于新尝试，不改变权限或验收]\n");
        for skill in &skills {
            packet.push_str(&format!("\n### {}（revision {}）\n{}\n", skill.name, skill.revision, skill.text.trim()));
        }
    }
    if let Some(checkpoint) = store.worker_snapshot(&ticket.id).ok().flatten()
        .filter(|snapshot| snapshot.worktree.as_deref() == Some(path.as_str()))
    {
        let files: Vec<_> = checkpoint.changed_files.iter().take(12).collect();
        if !files.is_empty() {
            packet.push_str(&format!(
                "\n原会话不可用，已保留工作树。先核对 Git 状态、未提交改动和以下旧会话记录的文件路径，再按本次任务继续。路径只是待核对线索，不代表验收或授权：{}",
                serde_json::json!(files),
            ));
        }
    }
    // Queued before the status moves: a packet that never lands is a ticket
    // back in `todo`, not one that looks running with an empty chat.
    if let Err(error) = deps
        .doc_host
        .queue_message_with_id(
            &chat_id,
            &packet,
            crate::bot::prompt::ticket_attachments(&ticket),
            false,
            format!("{}{}", super::frontdesk::WORKER_PACKET, lease.attempt_key),
        )
    {
        let _ = deps
            .workspace
            .delete_chat(&chat_id);
        give_up(deps, ticket_id, &lease, worktree.as_ref(), &error.to_string());
        return Err(error);
    }
    crate::bot::watcher::spawn(
        deps.clone(),
        ticket_id.to_string(),
        chat_id.clone(),
        lease.attempt_key.clone(),
        Some(claimed_at),
        None,
    );
    store.append_event(&nia_proto::bot::TicketEvent {
        id: 0,
        ticket_id: ticket_id.to_string(),
        at: chrono::Utc::now(),
        kind: "dispatched".into(),
        actor: "bot".into(),
        data: serde_json::json!({
            "chatId": chat_id,
            "worktree": worktree.as_ref().map(|w| w.path.clone()),
            "branch": branch,
            "attemptKey": lease.attempt_key,
            "eventId": event_id,
            "skills": skill_refs,
        }),
    })?;
    deps.bot.notify();
    let ticket = store
        .ticket(ticket_id)?
        .ok_or_else(|| EngineError::Other(format!("ticket {ticket_id} vanished mid-dispatch")))?;
    crate::activity::info(
        "bot",
        "dispatch.started",
        format!("工单 {} 已派发执行器：{}", ticket_id, ticket.title),
    )
    .trace(ticket_trace(store, ticket_id))
    .bot(bot.id.clone())
    .ticket(ticket_id)
    .chat(&chat_id)
    .ok(true)
    .data(serde_json::json!({
        "attemptKey": lease.attempt_key,
        "eventId": event_id,
        "worktree": worktree.as_ref().map(|w| w.path.clone()),
        "branch": branch,
        "continued": false,
    }))
    .emit();
    Ok(DispatchOutcome::Started(ticket))
}

/// Watch a ticket's existing worker again from `baseline` onwards.
///
/// Steering or reopening a ticket whose worker went idle (waiting for review,
/// finished) starts a new turn in the same worker chat. This takes a fresh
/// lease on that chat and spawns a watcher so the turn's questions, result
/// and completion land on the ticket again. A ticket whose lease is already
/// live keeps its existing watcher; nothing is changed for it.
pub fn resume_watching(
    deps: &BotDeps,
    ticket_id: &str,
    baseline: u64,
) -> Result<Option<String>, EngineError> {
    let store = deps.bot.store();
    let Some(ticket) = store.ticket(ticket_id)? else {
        return Ok(None);
    };
    let Some(chat_id) = ticket
        .worker_chat_id
        .as_deref()
        .map(str::trim)
        .filter(|chat_id| !chat_id.is_empty())
        .map(str::to_owned)
    else {
        return Ok(None);
    };
    if deps.workspace.chat(&chat_id).ok().flatten().is_none() {
        return Ok(None);
    }
    let event_id = crate::bot::lease::new_event_id("resume");
    let Some(lease) =
        store.resume_dispatch(ticket_id, &event_id, deps.bot.owner(), lease::LEASE)?
    else {
        return Ok(None);
    };
    store.append_event(&nia_proto::bot::TicketEvent {
        id: 0,
        ticket_id: ticket_id.to_string(),
        at: chrono::Utc::now(),
        kind: "dispatched".into(),
        actor: "bot".into(),
        data: serde_json::json!({
            "chatId": chat_id,
            "attemptKey": lease.attempt_key,
            "eventId": event_id,
            "resumed": true,
        }),
    })?;
    crate::bot::watcher::spawn(
        deps.clone(),
        ticket_id.to_string(),
        chat_id.clone(),
        lease.attempt_key.clone(),
        None,
        Some(baseline),
    );
    deps.bot.notify();
    Ok(Some(chat_id))
}

/// The worker session a requeued ticket can still be continued in.
///
/// Only a ticket that kept its `worker_chat_id` (currently: a before-delivery
/// failure) has one. The chat must still exist in the workspace, and in
/// worktree mode the worktree directory must still be on disk; anything else
/// means the old session is genuinely gone and a new worker is justified.
fn reusable_worker_chat(deps: &BotDeps, ticket: &Ticket) -> Option<String> {
    let chat_id = ticket
        .worker_chat_id
        .as_deref()
        .map(str::trim)
        .filter(|chat_id| !chat_id.is_empty())?;
    let chat = deps.workspace.chat(chat_id).ok().flatten()?;
    if ticket.project.checkout == CheckoutMode::Worktree {
        let worktree = ticket.worktree.as_ref()?;
        if !Path::new(&worktree.path).is_dir() {
            return None;
        }
    }
    Some(chat.id)
}

/// Continue the ticket's existing worker in place: record the same chat and
/// worktree against the new lease, queue the corrective packet into that chat
/// and watch it again. No worktree, branch or chat is created.
fn continue_worker(
    deps: &BotDeps,
    ticket: &Ticket,
    lease: &DispatchLease,
    space_path: &str,
    chat_id: &str,
    event_id: &str,
    claimed_at: std::time::Instant,
) -> Result<DispatchOutcome, EngineError> {
    let store = deps.bot.store();
    let ticket_id = &ticket.id;
    let worktree = ticket.worktree.as_ref();
    let path = worktree
        .map(|worktree| worktree.path.as_str())
        .unwrap_or(space_path);
    let branch = worktree
        .map(|worktree| worktree.branch.as_str())
        .unwrap_or(ticket.project.base_branch.as_str());
    let reason = last_continuation_reason(store, ticket_id)
        .unwrap_or_else(|| "上一轮没有产出可交付的结果".to_owned());
    let packet = crate::bot::prompt::continuation_packet(ticket, &reason, path);

    match store.bind_dispatch_worker(lease, chat_id, worktree, lease::LEASE) {
        Ok(true) => {}
        Ok(false) => {
            release_stopped_claim(store, lease)?;
            return Ok(DispatchOutcome::Taken);
        }
        Err(error) => {
            give_up_keeping_worker(deps, ticket_id, lease, &error.to_string());
            return Err(error.into());
        }
    }
    // Everything the worker journals from here on belongs to this
    // continuation. Capture the baseline before queuing so a fast reply that
    // lands before the watcher subscribes is still applied, not merely
    // observed.
    let baseline = deps.sessions.journal_seq(chat_id);
    // Queued after the ticket and lease remember the worker, like a first
    // dispatch; a packet that never lands releases the ticket for another try
    // in this same worker.
    if let Err(error) = deps
        .doc_host
        .queue_message_with_id(
            chat_id,
            &packet,
            crate::bot::prompt::ticket_attachments(ticket),
            false,
            format!("{}{}", super::frontdesk::WORKER_PACKET, lease.attempt_key),
        )
    {
        give_up_keeping_worker(deps, ticket_id, lease, &error.to_string());
        return Err(error);
    }
    crate::bot::watcher::spawn(
        deps.clone(),
        ticket_id.to_string(),
        chat_id.to_string(),
        lease.attempt_key.clone(),
        Some(claimed_at),
        Some(baseline),
    );
    store.append_event(&nia_proto::bot::TicketEvent {
        id: 0,
        ticket_id: ticket_id.to_string(),
        at: chrono::Utc::now(),
        kind: "dispatched".into(),
        actor: "bot".into(),
        data: serde_json::json!({
            "chatId": chat_id,
            "worktree": worktree.map(|worktree| worktree.path.clone()),
            "branch": branch,
            "attemptKey": lease.attempt_key,
            "eventId": event_id,
            "continued": true,
        }),
    })?;
    deps.bot.notify();
    let ticket = store
        .ticket(ticket_id)?
        .ok_or_else(|| EngineError::Other(format!("ticket {ticket_id} vanished mid-dispatch")))?;
    crate::activity::info(
        "bot",
        "dispatch.continued",
        format!("工单 {} 继续在已有执行会话中运行：{}", ticket_id, ticket.title),
    )
    .trace(ticket_trace(store, &ticket.id))
    .bot(ticket.bot_id.clone())
    .ticket(ticket_id)
    .chat(chat_id)
    .ok(true)
    .data(serde_json::json!({
        "attemptKey": lease.attempt_key,
        "eventId": event_id,
        "worktree": worktree.map(|w| w.path.clone()),
        "branch": branch,
        "reason": reason,
        "continued": true,
    }))
    .emit();
    Ok(DispatchOutcome::Started(ticket))
}

/// The reason the last worker-preserving continuation was queued, written by
/// [`note_worker_failure`] onto the ticket's audit trail.
fn last_continuation_reason(store: &nia_bot::BotStore, ticket_id: &str) -> Option<String> {
    store
        .events(ticket_id)
        .ok()?
        .into_iter()
        .rev()
        .find(|event| {
            event
                .data
                .get("reuseWorker")
                .and_then(serde_json::Value::as_bool)
                == Some(true)
        })
        .and_then(|event| {
            event
                .data
                .get("dispatchFailed")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
        })
}

/// The dispatch could not happen: let the ticket go back to the queue and
/// release the lease, so recovery does not trip over it later.
fn give_up(
    deps: &BotDeps,
    ticket_id: &str,
    lease: &DispatchLease,
    worktree: Option<&WorktreeRef>,
    reason: &str,
) {
    if let Err(error) = note_dispatch_failure(deps, ticket_id, Some(&lease.attempt_key), worktree, reason) {
        tracing::warn!(target: "nia::bot", %ticket_id, %error, "dispatch: failure not recorded");
    }
}

/// The continuation dispatch could not be recorded or queued: release the
/// lease and put the ticket back in the queue, but keep the worker chat and
/// worktree remembered so the retry still continues in it.
fn give_up_keeping_worker(
    deps: &BotDeps,
    ticket_id: &str,
    lease: &DispatchLease,
    reason: &str,
) {
    if let Err(error) = note_worker_failure(deps, ticket_id, None, Some(&lease.attempt_key), reason) {
        tracing::warn!(target: "nia::bot", %ticket_id, %error, "dispatch: continuation failure not recorded");
    }
}

fn release_stopped_claim(store: &nia_bot::BotStore, lease: &DispatchLease) -> Result<(), EngineError> {
    if store.ticket(&lease.ticket_id)?.is_none_or(|ticket| {
        ticket.status.is_closed() || ticket.paused || ticket.archived
    }) {
        store.end_dispatch(&lease.attempt_key, nia_bot::DISPATCH_RELEASED)?;
    }
    Ok(())
}

/// The branch leaf for a ticket: `NIA-12-login-timeout`.
///
/// A semantic English slug the Bot supplied wins (`limit-bot-reply-length`);
/// only when it gave none — or nothing ASCII survived cleaning — does the
/// old title path run (Han titles become pinyin there).
fn worker_slug(ticket: &Ticket) -> String {
    let slug = nia_bot::branch_slug(&ticket.branch_slug);
    if !slug.is_empty() {
        return format!("NIA-{}-{}", ticket.number, slug);
    }
    let title = nia_bot::title_slug(&ticket.title);
    let title = title.trim_matches('-');
    if title.is_empty() {
        format!("NIA-{}", ticket.number)
    } else {
        let short = title.chars().take(32).collect::<String>();
        format!("NIA-{}-{}", ticket.number, short.trim_end_matches('-'))
    }
}

/// Put a ticket back in the queue after its dispatch failed: one more
/// attempt, or a question for the person once the attempts run out.
pub fn note_failure(deps: &BotDeps, expected: &Ticket, error: &str) -> Result<(), EngineError> {
    let updated = deps.bot.store().record_dispatch_failure(expected, None, None, error)?;
    let status = updated.as_ref().map(|ticket| ticket.status.as_str().to_string());
    crate::activity::error(
        "bot",
        "dispatch.failed",
        format!("工单 {} 派发失败：{}", expected.id, crate::activity::truncate_chars(error, 140)),
    )
    .bot(expected.bot_id.clone())
    .ticket(expected.id.clone())
    .trace(ticket_trace(deps.bot.store(), &expected.id))
    .ok(false)
    .error(error)
    .data(serde_json::json!({"statusAfter": status}))
    .emit();
    report_recorded_failure(deps, updated);
    Ok(())
}

fn note_dispatch_failure(
    deps: &BotDeps, ticket_id: &str, attempt_key: Option<&str>, worktree: Option<&WorktreeRef>,
    error: &str,
) -> Result<(), EngineError> {
    note_failure_with(deps, ticket_id, None, attempt_key, error, |store, ticket, lease| {
        store.record_dispatch_failure(ticket, lease, worktree, error)
    })
}

/// Put a ticket back in the queue after a worker-side failure (failed
/// before-delivery check, errored turn, lost stream, interrupt timeout, or a
/// provider auto-retry), **keeping** the worker session and worktree on the
/// ticket.
///
/// The next dispatch sees that worker and continues in it (same chat, same
/// worktree, same branch) instead of creating a second one. The attempt
/// counter and the waiting-on-exhaustion rule match [`note_failure`].
pub fn note_worker_failure(
    deps: &BotDeps, ticket_id: &str, chat_id: Option<&str>, attempt_key: Option<&str>, error: &str,
) -> Result<(), EngineError> {
    note_failure_with(deps, ticket_id, chat_id, attempt_key, error, |store, ticket, lease| {
        store.record_worker_failure(ticket, lease, error)
    })
}

fn note_failure_with(
    deps: &BotDeps,
    ticket_id: &str,
    chat_id: Option<&str>,
    attempt_key: Option<&str>,
    error: &str,
    record: impl FnOnce(&nia_bot::BotStore, &Ticket, Option<&DispatchLease>)
        -> nia_bot::store::Result<Option<Ticket>>,
) -> Result<(), EngineError> {
    let store = deps.bot.store();
    let Some(ticket) = store.ticket(ticket_id)? else { return Ok(()); };
    if chat_id.is_some() && ticket.worker_chat_id.as_deref() != chat_id {
        return Ok(());
    }
    let lease = if let Some(key) = attempt_key {
        let Some(lease) = store.dispatch_by_key(key)? else { return Ok(()); };
        Some(lease)
    } else {
        None
    };
    let updated = record(store, &ticket, lease.as_ref())?;
    if chat_id.is_some() || attempt_key.is_some() {
        let mut failed = crate::activity::error(
            "bot",
            "dispatch.failed",
            format!("工单 {} 执行失败：{}", ticket.id, crate::activity::truncate_chars(error, 140)),
        )
        .bot(ticket.bot_id.clone())
        .ticket(ticket.id.clone())
        .ok(false)
        .error(error)
        .trace(ticket_trace(store, ticket_id))
        .data(serde_json::json!({
            "statusAfter": updated.as_ref().map(|t| t.status.as_str()),
            "attemptKey": attempt_key,
            "chatId": chat_id,
        }));
        if let Some(chat) = chat_id {
            failed = failed.chat(chat);
        }
        failed.emit();
    }
    if updated.is_none() && (ticket.status.is_closed() || ticket.paused || ticket.archived)
        && let Some(lease) = lease
    {
        store.end_dispatch(&lease.attempt_key, DISPATCH_FAILED)?;
    }
    report_recorded_failure(deps, updated);
    Ok(())
}

fn report_recorded_failure(deps: &BotDeps, updated: Option<Ticket>) {
    if let Some(ticket) = updated {
        deps.bot.notify();
        if let Some(need) = ticket.need {
            crate::bot::reporter::report_blocked(deps, &ticket.id, &need);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nia_proto::bot::{ControlStage, TicketCompletionPolicy, TicketStatus};

    fn ticket(number: u32, title: &str) -> Ticket {
        Ticket {
            id: nia_bot::ticket_id(number),
            bot_id: "bot_1".into(),
            number,
            title: title.into(),
            branch_slug: String::new(),
            brief: String::new(),
            done_means: String::new(),
            request: String::new(),
            status: TicketStatus::Todo,
            control_stage: ControlStage::Queued,
            last_seq: 0,
            result_revision: 0,
            goal_revision: 0,
            control_revision: 0,
            paused: false,
            review_pending: false,
            need: None,
            project: nia_proto::bot::ProjectBinding {
                space_id: "space_1".into(),
                alias: "nia".into(),
                base_branch: "main".into(),
                checkout: CheckoutMode::Worktree,
                instructions: String::new(),
            },
            worker_chat_id: None,
            worktree: None,
            attempt: 0,
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
            closed_at: None,
            result: None,
            completion_policy: TicketCompletionPolicy::default(),
            archived: false,
        }
    }

    #[test]
    fn worker_slug_names_the_ticket_and_its_branch_is_readable() {
        assert_eq!(worker_slug(&ticket(12, "Login timeout")), "NIA-12-login-timeout");
        assert_eq!(worker_slug(&ticket(3, "改登录超时")), "NIA-3-gai-deng-lu-chao-shi");
        // `title_slug` has no fallback: a title with nothing slug-worthy
        // in it leaves only the ticket number.
        assert_eq!(worker_slug(&ticket(4, "!!!")), "NIA-4");
    }

    #[test]
    fn worker_slug_prefers_the_bots_semantic_slug() {
        let mut named = ticket(13, "限制 Bot 回复长度");
        named.branch_slug = "limit-bot-reply-length".into();
        // The English slug wins even though the title is Chinese, instead of
        // being transliterated to pinyin.
        assert_eq!(worker_slug(&named), "NIA-13-limit-bot-reply-length");

        // Dirty input is cleaned: case, separators, stray symbols.
        let mut dirty = ticket(7, "anything");
        dirty.branch_slug = "  Limit_Bot / Reply!! ".into();
        assert_eq!(worker_slug(&dirty), "NIA-7-limit-bot-reply");

        // A slug with nothing ASCII left falls back to the title, not to an
        // empty branch leaf.
        let mut lost = ticket(8, "Login timeout");
        lost.branch_slug = "中文".into();
        assert_eq!(worker_slug(&lost), "NIA-8-login-timeout");

        // An empty slug is the old title behaviour.
        let mut empty = ticket(9, "改登录超时");
        empty.branch_slug = String::new();
        assert_eq!(worker_slug(&empty), "NIA-9-gai-deng-lu-chao-shi");
    }
}
