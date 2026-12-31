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
use std::path::Path;
use std::process::Command;

use nia_proto::agent::{DoneStatus, ToolCall};
use nia_proto::bot::{
    ControlStage, Need, NeedKind, NeedSource, TicketResult,
};
use crate::JournaledEvent;
use nia_proto::{AgentEvent, ChatIndicator, SessionStatus};
use tokio::sync::broadcast;

use crate::bot::binder;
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

/// How long a held completion waits for a wake turn once the background work
/// it depended on has ended.
const HELD_FALLBACK_GRACE: std::time::Duration = std::time::Duration::from_secs(15);

/// Minimum gap between activity syncs driven by token/tool events.
///
/// Every sync re-projects the ticket, rewrites the worker snapshot and
/// notifies the Bot. Doing that for every token made the watcher fall behind
/// the journal broadcast (1024 events) and, while it replayed the gap, miss
/// its own lease heartbeats — the lease then expired under a worker that was
/// still running.
const ACTIVITY_SYNC_INTERVAL: std::time::Duration = std::time::Duration::from_millis(500);

/// What one worker event asks of the watch loop.
enum Watched {
    /// Keep watching.
    Continue,
    /// The worker's turn was interrupted while its lease is still alive:
    /// keep watching, and give it [`INTERRUPT_GRACE`] to pick up again.
    Interrupted,
    /// The turn reported Completed while the session still has background
    /// work (or a parked wait on it): hold the completion and keep watching
    /// for the wake turn's own Done.
    Held(Option<String>),
    /// This watcher's binding is over: the ticket closed, moved to another
    /// chat, or a fresh attempt took over.
    Stop,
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
    /// Pull request URLs seen in tool output.
    pull_requests: Vec<String>,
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
                output,
                ..
            } => {
                if !*is_error
                    && let Some(output) = output.as_deref()
                    && let Some(url) = pull_request_url(output)
                    && !self.pull_requests.contains(&url)
                {
                    self.pull_requests.push(url);
                }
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
        let previous = ticket.result.as_ref().map(|result| result.sanitized());
        let mut changed_files = self.changed_files_in(ticket);
        for path in git_changed_files(ticket) {
            if !changed_files.contains(&path) {
                changed_files.push(path);
            }
        }
        TicketResult {
            // The ledger is the full record; only the message into the main
            // chat is shortened (see reporter.rs).
            summary,
            changed_files,
            worktree: ticket.worktree.as_ref().map(|worktree| worktree.path.clone()),
            branch: ticket.worktree.as_ref().map(|worktree| worktree.branch.clone()),
            commands: self.commands.clone(),
            checks: self.checks.clone(),
            // Delivery evidence already observed for this ticket (a PR opened
            // by an earlier attempt, CI, merge) stays on the result when the
            // worker's final report replaces the rest. When none was observed,
            // fall back to a PR URL the worker itself reported or printed.
            pull_request: previous
                .as_ref()
                .and_then(|result| result.pull_request.clone())
                .or_else(|| self.pull_request_in(report)),
            ci_passed: previous.as_ref().is_some_and(|result| result.ci_passed),
            merged: previous.as_ref().is_some_and(|result| result.merged),
            ..Default::default()
        }
    }

    fn pull_request_in(&self, report: Option<&str>) -> Option<String> {
        report
            .and_then(pull_request_url)
            .or_else(|| pull_request_url(&self.text))
            .or_else(|| self.pull_requests.last().cloned())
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
            review_pending: false,
        }
    }
}

/// Files changed in the ticket's worktree, found through git rather than only
/// through file-edit tool calls. Workers often edit through shell commands
/// (`python3`, `cat >`, `sed`), which never show up as a Write/Edit call.
fn git_changed_files(ticket: &nia_proto::bot::Ticket) -> Vec<String> {
    let Some(root) = ticket
        .worktree
        .as_ref()
        .map(|worktree| worktree.path.trim_end_matches('/'))
        .filter(|root| !root.is_empty() && Path::new(root).is_dir())
    else {
        return Vec::new();
    };
    git_changed_files_in(root, &ticket.project.base_branch)
}

fn git_changed_files_in(root: &str, base: &str) -> Vec<String> {
    let mut files = Vec::new();
    let base = base.trim();
    let base_ref = [base.to_owned(), format!("origin/{base}")]
        .into_iter()
        .filter(|name| !name.is_empty() && name != "origin/")
        .find(|name| git_ok(root, &["rev-parse", "--verify", "--quiet", name]));
    if let Some(base_ref) = base_ref {
        files.extend(git_lines(root, &["diff", "--name-only", &format!("{base_ref}...HEAD")]));
    }
    // Staged and unstaged edits in the working tree, plus untracked files.
    files.extend(git_lines(root, &["diff", "--name-only", "HEAD"]));
    files.extend(git_lines(root, &["ls-files", "--others", "--exclude-standard"]));
    let mut out: Vec<String> = Vec::new();
    for path in files {
        let path = normalize_changed_file(root, &path);
        if !path.is_empty() && !out.contains(&path) {
            out.push(path);
        }
    }
    out
}

fn normalize_changed_file(root: &str, path: &str) -> String {
    let root = root.trim_end_matches('/');
    path.strip_prefix(root)
        .filter(|rest| !rest.is_empty())
        .map(|rest| rest.trim_start_matches('/').to_owned())
        .unwrap_or_else(|| path.trim_start_matches("./").to_owned())
}

fn git_ok(root: &str, args: &[&str]) -> bool {
    Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .output()
        .is_ok_and(|output| output.status.success())
}

fn git_lines(root: &str, args: &[&str]) -> Vec<String> {
    Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|output| {
            String::from_utf8_lossy(&output.stdout)
                .lines()
                .map(|line| line.trim().to_owned())
                .filter(|line| !line.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

/// The last pull request URL in `text`, if any. Recognizes GitHub/Gitea
/// `/pull/<n>`, GitLab `/-/merge_requests/<n>` and Bitbucket
/// `/pull-requests/<n>` links.
fn pull_request_url(text: &str) -> Option<String> {
    let mut found = None;
    let mut rest = text;
    while let Some(start) = [rest.find("http://"), rest.find("https://")]
        .into_iter()
        .flatten()
        .min()
    {
        let candidate = &rest[start..];
        let end = candidate
            .char_indices()
            .find(|(_, ch)| {
                ch.is_whitespace()
                    || !ch.is_ascii()
                    || matches!(
                        ch,
                        ')' | ']' | '>' | '"' | '\'' | '`' | ',' | ';'
                    )
            })
            .map(|(index, _)| index)
            .unwrap_or(candidate.len());
        let url = candidate[..end].trim_end_matches(['.', ',', ';', ':', '!', '?']);
        if is_pull_request_url(url) {
            found = Some(url.to_owned());
        }
        rest = &candidate[end.min(candidate.len()).max(1)..];
    }
    found
}

fn is_pull_request_url(url: &str) -> bool {
    nia_proto::bot::real_pull_request_url(url).is_some()
}

/// Backfill a ticket's `result.pullRequest` from a real PR link that appears
/// in its worker chat after the dispatch watcher has finished — e.g. a person
/// continuing the worker conversation by hand ("继续提交、推送、创建 PR").
/// Placeholder links never count, and an active dispatch is left to its
/// watcher.
pub(crate) fn backfill_pull_request(
    host: &crate::bot::BotHost,
    chat_id: &str,
    event: &AgentEvent,
) {
    let candidate = match event {
        AgentEvent::ToolResult {
            is_error: false,
            output: Some(output),
            ..
        } => pull_request_url(output),
        AgentEvent::Done {
            result: Some(result),
            ..
        } => pull_request_url(result),
        _ => None,
    };
    let Some(url) = candidate else { return; };
    let store = host.store();
    let Ok(Some(ticket)) = store.ticket_for_worker_chat(chat_id) else {
        return;
    };
    if store.live_dispatch(&ticket.id).ok().flatten().is_some() {
        return;
    }
    let verified = super::verified::enabled(&ticket);
    let current = ticket
        .result
        .as_ref()
        .map(|result| result.sanitized())
        .unwrap_or_default();
    if current.has_real_pull_request() {
        return;
    }
    let mut updated = current;
    updated.pull_request = Some(url.clone());
    if updated.summary.trim().is_empty() {
        updated.summary = format!("PR 已创建：{url}");
    }
    updated.merged = false;
    updated.ci_passed = false;
    let recorded = if verified {
        // The dispatch lease is gone and the resident binder may have
        // stopped: the journal still carries the PR link, so record it
        // against the snapshot the ticket has now.
        store.record_resident_worker_result(&ticket, &updated)
    } else {
        store.record_result(&ticket.id, &updated, "worker")
    };
    if recorded.is_ok() {
        if !verified {
            let _ = store.upsert_delivery(&nia_bot::DeliveryRecord {
                ticket_id: ticket.id.clone(),
                stage: nia_bot::DeliveryStage::Delivery,
                pull_request: Some(url),
                ci_passed: false,
                review_pending: false,
                merged: false,
                updated_at: chrono::Utc::now(),
            });
        }
        host.notify();
    }
}

/// Watch one worker chat for a dispatch attempt (with a lease).
///
/// The binding outlives the lease: once the worker finishes a turn and the
/// ticket stays open (waiting for review / another round), the watcher turns
/// into a resident binder and keeps following the session's status and
/// journal. Only a closed ticket or a different worker chat ends it.
pub fn spawn(
    deps: BotDeps,
    ticket_id: String,
    chat_id: String,
    attempt_key: String,
    claimed_at: Option<std::time::Instant>,
    apply_after: Option<u64>,
) {
    spawn_inner(
        deps,
        ticket_id,
        chat_id,
        Some(attempt_key),
        claimed_at,
        apply_after,
    );
}

/// Rebuild the resident binding for an open ticket from the journal cursor.
pub fn spawn_binder(deps: BotDeps, ticket_id: String, chat_id: String) {
    let cursor = deps
        .bot
        .store()
        .ticket(&ticket_id)
        .ok()
        .flatten()
        .map(|ticket| ticket.last_seq)
        .unwrap_or(0);
    spawn_inner(deps, ticket_id, chat_id, None, None, Some(cursor));
}

#[derive(Default)]
struct WatchState {
    evidence: Evidence,
    pending_need: Option<Need>,
    last_error: Option<String>,
    user_stop_baseline: u64,
    interrupted_at: Option<tokio::time::Instant>,
    held_done: Option<(Option<String>, tokio::time::Instant)>,
    last_seq: u64,
    active: Option<String>,
    turn_settled: bool,
    last_activity_sync: Option<tokio::time::Instant>,
    stop: bool,
}

fn spawn_inner(
    deps: BotDeps,
    ticket_id: String,
    chat_id: String,
    active: Option<String>,
    claimed_at: Option<std::time::Instant>,
    apply_after: Option<u64>,
) {
    let trace = super::dispatch::ticket_trace(deps.bot.store(), &ticket_id);
    tokio::spawn(crate::activity::in_trace(trace, async move {
        let cursor = apply_after.unwrap_or(0);
        let (replay, mut rx) = match deps.sessions.subscribe(&chat_id, cursor) {
            Ok(subscription) => subscription,
            Err(error) => {
                tracing::warn!(target: "nia::bot", %chat_id, %error, "watch: cannot subscribe");
                if let Some(attempt_key) = active.as_deref() {
                    let _ = crate::bot::dispatch::note_worker_failure(
                        &deps, &ticket_id, Some(&chat_id), Some(attempt_key), "无法订阅 worker 会话",
                    );
                }
                return;
            }
        };
        let mut state = WatchState {
            last_seq: cursor,
            active,
            user_stop_baseline: deps.sessions.user_stop_count(&chat_id),
            ..Default::default()
        };
        let mut claimed_at = claimed_at;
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
                crate::activity::info("bot", "worker.started", "执行器已开始产生会话事件")
                    .ticket(&ticket_id)
                    .chat(&chat_id)
                    .duration(started.elapsed())
                    .ok(true)
                    .emit();
            }
        };
        let mut replayed = false;
        let mut replay_heartbeat = tokio::time::Instant::now();
        for event in &replay {
            if event.seq <= state.last_seq {
                continue;
            }
            replayed = true;
            state.last_seq = event.seq;
            observe_start(&event.event);
            process(&deps, &ticket_id, &chat_id, &mut state, event, "replay");
            renew_during_replay(&deps, &mut state, &mut replay_heartbeat);
            if state.stop {
                break;
            }
        }
        if state.stop {
            return;
        }
        // A freshly claimed dispatch may not have produced its first journal
        // event yet: keep it running while the packet is being accepted
        // instead of projecting a transient waiting/Review gate.
        let force_working = state.active.is_some() && !replayed;
        sync_state_as(&deps, &ticket_id, &chat_id, &mut state, "bind", force_working);
        state.last_activity_sync = Some(tokio::time::Instant::now());
        let Some(ticket) = deps.bot.store().ticket(&ticket_id).ok().flatten() else {
            return;
        };
        let _ = deps
            .bot
            .store()
            .upsert_worker_snapshot(&state.snapshot(&ticket, &chat_id, "running"));
        let mut ticker = tokio::time::interval(lease::HEARTBEAT);
        ticker.tick().await;
        let mut status_rx = deps.sessions.watch_sessions();
        loop {
            if state.stop {
                break;
            }
            tokio::select! {
                event = rx.recv() => {
                    let event = match event {
                        Ok(event) => event,
                        Err(broadcast::error::RecvError::Lagged(skipped)) => {
                            tracing::warn!(target: "nia::bot", %ticket_id, %chat_id, skipped, "watch: event stream lagged, replaying from last sequence");
                            let (gap, new_rx) = match deps.sessions.subscribe(&chat_id, state.last_seq) {
                                Ok(subscription) => subscription,
                                Err(error) => {
                                    let reason = format!("worker 事件流丢失，无法恢复：{error}");
                                    fail_attempt(&deps, &ticket_id, &chat_id, &mut state, &reason);
                                    break;
                                }
                            };
                            rx = new_rx;
                            let mut caught_up = false;
                            for missed in gap {
                                if missed.seq <= state.last_seq { continue; }
                                caught_up = true;
                                state.last_seq = missed.seq;
                                observe_start(&missed.event);
                                process(&deps, &ticket_id, &chat_id, &mut state, &missed, "replay");
                                renew_during_replay(&deps, &mut state, &mut replay_heartbeat);
                                if state.stop { break; }
                            }
                            if caught_up && !state.stop {
                                // Replay skips the per-token activity syncs;
                                // project the state the gap ended in once.
                                sync_state(&deps, &ticket_id, &chat_id, &mut state, "replay");
                                state.last_activity_sync = Some(tokio::time::Instant::now());
                            }
                            continue;
                        }
                        Err(broadcast::error::RecvError::Closed) => {
                            // Stream ended. An active attempt lost its worker
                            // (failure + retry); a resident binder whose ticket
                            // finished waiting simply stops and lets the
                            // supervisor rebuild if the ticket stays open.
                            if state.active.is_some() {
                                tracing::warn!(target: "nia::bot", %ticket_id, %chat_id, "watch: worker stream ended");
                                fail_attempt(&deps, &ticket_id, &chat_id, &mut state, "worker 会话结束了，但没有结果");
                            } else {
                                tracing::debug!(target: "nia::bot", %ticket_id, %chat_id, "watch: resident stream ended");
                            }
                            break;
                        }
                    };
                    if event.seq <= state.last_seq {
                        continue;
                    }
                    state.last_seq = event.seq;
                    observe_start(&event.event);
                    process(&deps, &ticket_id, &chat_id, &mut state, &event, "event");
                }
                changed = status_rx.changed() => {
                    if changed.is_err() { break; }
                    let ticket = deps.bot.store().ticket(&ticket_id).ok().flatten();
                    match ticket {
                        Some(ticket) if ticket.status.is_closed() => {
                            let _ = deps.bot.store().advance_worker_cursor(&ticket_id, &chat_id, state.last_seq);
                            break;
                        }
                        Some(ticket) if ticket.worker_chat_id.as_deref() != Some(chat_id.as_str()) => {
                            break;
                        }
                        None => break,
                        _ => {}
                    }
                    if state.user_stopped(&deps, &chat_id) && !deps.sessions.turn_in_flight(&chat_id) {
                        settle_user_stop(&deps, &ticket_id, &chat_id, &mut state);
                    } else {
                        sync_state(&deps, &ticket_id, &chat_id, &mut state, "status");
                    }
                }
                _ = ticker.tick() => {
                    if let Some((result, since)) = state.held_done.clone()
                        && since.elapsed() >= HELD_FALLBACK_GRACE
                        && !deps.sessions.holds_background_work(&chat_id)
                        && !deps.sessions.waiting_on_background(&chat_id)
                        && !deps.sessions.turn_in_flight(&chat_id)
                    {
                        let event = JournaledEvent {
                            seq: state.last_seq,
                            event: AgentEvent::Done {
                                status: DoneStatus::Completed,
                                result,
                                error: None,
                                session_id: None,
                            },
                        };
                        process(&deps, &ticket_id, &chat_id, &mut state, &event, "held-fallback");
                    }
                    if state.active.is_some()
                        && state
                            .interrupted_at
                            .is_some_and(|at| at.elapsed() >= INTERRUPT_GRACE)
                    {
                        tracing::warn!(target: "nia::bot", %ticket_id, %chat_id, "watch: worker did not come back after an interrupt");
                        fail_attempt(&deps, &ticket_id, &chat_id, &mut state, "worker 被中断后没有回来");
                        break;
                    }
                    if state.user_stopped(&deps, &chat_id) && !deps.sessions.turn_in_flight(&chat_id) {
                        settle_user_stop(&deps, &ticket_id, &chat_id, &mut state);
                    } else if let Some(attempt_key) = state.active.clone() {
                        match deps.bot.store().heartbeat(&attempt_key, lease::LEASE) {
                            Ok(true) => {}
                            Ok(false) => {
                                // Lease gone: ticket closed, cancelled, or
                                // recovered. Closed/rebound ends the binder;
                                // otherwise keep following the session.
                                state.active = None;
                                state.interrupted_at = None;
                                let ticket = deps.bot.store().ticket(&ticket_id).ok().flatten();
                                match ticket {
                                    Some(ticket)
                                        if !ticket.status.is_closed()
                                            && ticket.worker_chat_id.as_deref()
                                                == Some(chat_id.as_str()) => {
                                        sync_state(&deps, &ticket_id, &chat_id, &mut state, "lease-end");
                                    }
                                    _ => break,
                                }
                            }
                            Err(error) => {
                                tracing::warn!(target: "nia::bot", %ticket_id, %error, "watch: heartbeat");
                            }
                        }
                    }
                    if state.stop { break; }
                }
            }
        }
    }));
}

impl WatchState {
    fn user_stopped(&self, deps: &BotDeps, chat_id: &str) -> bool {
        deps.sessions.user_stop_count(chat_id) > self.user_stop_baseline
    }

    fn snapshot(
        &self,
        ticket: &nia_proto::bot::Ticket,
        chat_id: &str,
        status: &str,
    ) -> nia_bot::WorkerSnapshot {
        let mut snapshot = self.evidence.snapshot(ticket, chat_id, status);
        snapshot.waiting = self.pending_need.clone().or_else(|| ticket.need.clone());
        snapshot
    }
}

fn settle_user_stop(deps: &BotDeps, ticket_id: &str, chat_id: &str, state: &mut WatchState) {
    state.pending_need = None;
    state.held_done = None;
    state.interrupted_at = None;
    sync_state(deps, ticket_id, chat_id, state, "user-stop");
    let store = deps.bot.store();
    let stopped = store.ticket(ticket_id).ok().flatten().is_some_and(|ticket| {
        ticket.status.is_closed() || (ticket.worker_chat_id.as_deref() == Some(chat_id) && ticket.paused)
    });
    if stopped && let Some(attempt_key) = state.active.take() {
        let _ = store.end_dispatch(&attempt_key, nia_bot::DISPATCH_FAILED);
        tracing::info!(target: "nia::bot", %ticket_id, "watch: user stopped the worker; waiting for a person");
    }
}

/// Project and persist the ticket's state from the live session facts.
fn sync_state(
    deps: &BotDeps,
    ticket_id: &str,
    chat_id: &str,
    state: &mut WatchState,
    trigger: &str,
) -> Option<binder::Applied> {
    sync_state_as(deps, ticket_id, chat_id, state, trigger, false)
}

fn sync_state_as(
    deps: &BotDeps,
    ticket_id: &str,
    chat_id: &str,
    state: &mut WatchState,
    trigger: &str,
    force_working: bool,
) -> Option<binder::Applied> {
    let store = deps.bot.store();
    let ticket = store.ticket(ticket_id).ok().flatten()?;
    if ticket.status.is_closed() || ticket.control_stage == ControlStage::Closed {
        let _ = store.advance_worker_cursor(ticket_id, chat_id, state.last_seq);
        state.stop = true;
        return None;
    }
    if ticket.worker_chat_id.as_deref() != Some(chat_id) {
        state.stop = true;
        return None;
    }
    if ticket.control_stage == ControlStage::Queued {
        // Manually requeued (retry) or reset: this resident watcher no longer
        // owns the ticket; the scheduler will spawn a fresh dispatch watcher.
        if let Some(attempt_key) = state.active.take() {
            let _ = deps
                .bot
                .store()
                .end_dispatch(&attempt_key, nia_bot::DISPATCH_FAILED);
        }
        state.stop = true;
        return None;
    }
    let count = deps.sessions.user_stop_count(chat_id);
    let mut fact = binder::session_fact(
        deps,
        &ticket,
        chat_id,
        state.pending_need.as_ref(),
        false,
        state.last_error.clone(),
    );
    if force_working && !fact.working() && !fact.awaiting_input() && !fact.errored() {
        fact.turn_in_flight = true;
        fact.status = Some(SessionStatus::Working);
        fact.indicator = Some(ChatIndicator::Working);
        fact.background_work = false;
    }
    if count > state.user_stop_baseline {
        if fact.working() {
            // The worker resumed after a stop: the stop is spent.
            state.user_stop_baseline = count;
            state.pending_need = None;
        } else {
            fact.user_stopped = true;
        }
    }
    if let Some(need) = state.pending_need.as_ref() {
        match need.kind {
            NeedKind::Input => fact.input_pending = true,
            NeedKind::Approval => fact.approval_pending = true,
            _ => {}
        }
    }
    let applied = binder::sync(
        deps,
        ticket_id,
        Some(&fact),
        Some(state.last_seq),
        "binder",
        trigger,
    );
    if let Some(applied) = &applied
        && (applied.ticket.status != ticket.status || applied.ticket.control_stage != ticket.control_stage)
    {
        crate::activity::info("bot", "worker.state_changed", "会话事实触发工单状态更新")
            .bot(&ticket.bot_id)
            .ticket(ticket_id)
            .chat(chat_id)
            .ok(true)
            .data(serde_json::json!({
                "trigger": trigger,
                "statusBefore": ticket.status,
                "statusAfter": applied.ticket.status,
                "stageBefore": ticket.control_stage,
                "stageAfter": applied.ticket.control_stage,
                "workerStatus": fact.status_label(),
                "attemptKey": state.active.as_deref(),
                "journalSeq": state.last_seq,
            }))
            .emit();
    }
    if let Some(applied) = &applied
        && applied.ticket.status.is_closed()
    {
        state.stop = true;
    }
    if let Some(ticket) = store.ticket(ticket_id).ok().flatten() {
        let status = fact.status_label();
        let _ = store.upsert_worker_snapshot(&state.snapshot(&ticket, chat_id, status));
    }
    deps.bot.notify();
    applied
}

/// Keep the dispatch lease alive while replaying a journal gap.
///
/// Replay runs synchronously inside the select loop, so the ticker cannot
/// fire until it is done. A lease that runs out mid-replay is released by
/// recovery; dropping it here too makes the rest of the replay run as a
/// resident binder instead of writing under a dead attempt key.
fn renew_during_replay(
    deps: &BotDeps,
    state: &mut WatchState,
    last: &mut tokio::time::Instant,
) {
    if last.elapsed() < lease::HEARTBEAT / 2 {
        return;
    }
    *last = tokio::time::Instant::now();
    let Some(attempt_key) = state.active.clone() else {
        return;
    };
    if matches!(
        deps.bot.store().heartbeat(&attempt_key, lease::LEASE),
        Ok(false)
    ) {
        state.active = None;
        state.interrupted_at = None;
    }
}

/// Record a verified ticket's worker report.
///
/// The lease-fenced write is tried first while an attempt key is held. When
/// it does not land — the lease was released while the session kept running,
/// the attempt was superseded, or the watcher is already resident — the
/// report is recorded as the resident binder, which is fenced on the ticket
/// snapshot and on no live dispatch. A dead attempt key is dropped so the
/// rest of the turn runs as the resident binder instead of writing under a
/// lease that no longer exists.
fn record_verified_outcome(
    store: &nia_bot::BotStore,
    ticket: &nia_proto::bot::Ticket,
    active: &mut Option<String>,
    outcome: &TicketResult,
) -> std::result::Result<nia_proto::bot::Ticket, nia_bot::StoreError> {
    let keyed = match active.as_deref() {
        Some(key) => store.record_outcome_worker_result(ticket, key, outcome),
        None => Ok(ticket.clone()),
    };
    match keyed {
        Ok(updated) if updated.result_revision > ticket.result_revision => Ok(updated),
        Ok(_) => {
            *active = None;
            store.record_resident_worker_result(ticket, outcome)
        }
        Err(error) => Err(error),
    }
}

/// Project running state from token/tool activity, throttled.
///
/// Replay never syncs per event (the caller syncs once when the replay is
/// done), and live activity syncs at most every [`ACTIVITY_SYNC_INTERVAL`].
/// The exception is a ticket that is not `running` yet: the first token of
/// a new turn must flip it right away.
fn sync_activity(
    deps: &BotDeps,
    ticket_id: &str,
    chat_id: &str,
    state: &mut WatchState,
    trigger: &str,
) {
    if trigger == "replay" {
        return;
    }
    if state
        .last_activity_sync
        .is_some_and(|at| at.elapsed() < ACTIVITY_SYNC_INTERVAL)
    {
        let running = deps
            .bot
            .store()
            .ticket(ticket_id)
            .ok()
            .flatten()
            .is_some_and(|ticket| ticket.status == nia_proto::bot::TicketStatus::Running);
        if running {
            return;
        }
    }
    state.last_activity_sync = Some(tokio::time::Instant::now());
    sync_state_as(deps, ticket_id, chat_id, state, trigger, true);
}

/// A system failure on the active attempt: record it and let the scheduler
/// decide between a same-worker continuation and a waiting Unblock.
fn fail_attempt(deps: &BotDeps, ticket_id: &str, chat_id: &str, state: &mut WatchState, reason: &str) {
    let store = deps.bot.store();
    let attempt_key = state.active.take();
    let _ = crate::bot::dispatch::note_worker_failure(
        deps, ticket_id, Some(chat_id), attempt_key.as_deref(), reason,
    );
    if !store.ticket(ticket_id).ok().flatten().is_some_and(|ticket| super::verified::enabled(&ticket)) {
        crate::bot::reporter::report_failure(deps, ticket_id, chat_id, reason);
    }
    state.stop = true;
    let deps_for_tick = deps.clone();
    tokio::spawn(async move {
        crate::bot::scheduler::dispatch_queued(&deps_for_tick).await;
    });
}

fn process(
    deps: &BotDeps,
    ticket_id: &str,
    chat_id: &str,
    state: &mut WatchState,
    event: &JournaledEvent,
    trigger: &str,
) {
    let watched = apply_event(deps, ticket_id, chat_id, state, event, trigger);
    match watched {
        Watched::Continue => {
            state.interrupted_at = None;
        }
        Watched::Interrupted => {
            state.held_done = None;
            state.interrupted_at = Some(tokio::time::Instant::now());
        }
        Watched::Held(result) => {
            state.interrupted_at = None;
            state.held_done = Some((result, tokio::time::Instant::now()));
        }
        Watched::Stop => {
            state.stop = true;
        }
    }
}

/// Whether an event begins a fresh worker turn (meaning a held Done is no
/// longer the latest word; the new turn will end with its own Done).
fn starts_new_turn(event: &AgentEvent) -> bool {
    match event {
        AgentEvent::TextDelta { text } => !text.trim().is_empty(),
        AgentEvent::ToolCall { .. } | AgentEvent::Steered { .. } => true,
        _ => false,
    }
}

fn apply_event(
    deps: &BotDeps,
    ticket_id: &str,
    chat_id: &str,
    state: &mut WatchState,
    event: &JournaledEvent,
    trigger: &str,
) -> Watched {
    let store = deps.bot.store();
    // A ticket the person closed stays closed: a late question from a worker
    // that is still winding down must not drag it back into waiting.
    let Some(ticket) = store.ticket(ticket_id).ok().flatten() else {
        return Watched::Stop;
    };
    if ticket.status.is_closed() || ticket.control_stage == ControlStage::Closed {
        let _ = store.advance_worker_cursor(ticket_id, chat_id, state.last_seq);
        return Watched::Stop;
    }
    if ticket.worker_chat_id.as_deref() != Some(chat_id) {
        return Watched::Stop;
    }
    if super::verified::enabled(&ticket) && state.active.is_none()
        && store.live_dispatch(ticket_id).ok().flatten().is_some()
    {
        return Watched::Stop;
    }
    if starts_new_turn(&event.event) {
        state.held_done = None;
        state.interrupted_at = None;
        // A fresh turn after a finished one starts new evidence: the old
        // round's text is already on the ticket result. Text and tool events
        // inside the same turn accumulate normally.
        if state.turn_settled {
            let last_activity = state.evidence.last_activity_at;
            state.evidence = Evidence::default();
            state.evidence.last_activity_at = last_activity;
            state.turn_settled = false;
        }
        if state.pending_need.is_some() {
            state.pending_need = None;
        }
        state.last_error = None;
        state.evidence.observe(&event.event);
        sync_activity(deps, ticket_id, chat_id, state, trigger);
        return Watched::Continue;
    }
    state.evidence.observe(&event.event);
    match &event.event {
        AgentEvent::InputRequested { questions, .. } => {
            let first = questions.first();
            let note = first
                .map(|question| question.header.clone())
                .filter(|header| !header.trim().is_empty())
                .or_else(|| first.map(|question| truncate(&question.question, 200)))
                .unwrap_or_else(|| "worker 在等你回答".into());
            state.pending_need = Some(Need {
                kind: NeedKind::Input,
                source: NeedSource::Session,
                note,
                question: first.map(|question| question.question.clone()),
                options: first
                    .map(|question| question.options.clone())
                    .unwrap_or_default(),
                responsible: "owner".into(),
                wake_condition: "收到回答后恢复 worker".into(),
                expires_at: None,
            });
            sync_state(deps, ticket_id, chat_id, state, "input");
            Watched::Continue
        }
        AgentEvent::InputResolved { .. } => {
            state.pending_need = None;
            sync_state(deps, ticket_id, chat_id, state, "input-resolved");
            Watched::Continue
        }
        AgentEvent::ToolReviewed { id, .. } => {
            state.pending_need = Some(Need {
                kind: NeedKind::Approval,
                source: NeedSource::Session,
                note: truncate(&format!("worker 要求批准 {id}"), 200),
                question: None,
                options: Vec::new(),
                responsible: "owner".into(),
                wake_condition: "人工批准或拒绝后恢复".into(),
                expires_at: None,
            });
            sync_state(deps, ticket_id, chat_id, state, "approval");
            Watched::Continue
        }
        AgentEvent::Done {
            status,
            result,
            error,
            ..
        } => {
            state.pending_need = None;
            state.turn_settled = true;
            match status {
                DoneStatus::Completed => {
                    // A turn that reports Completed while its session still
                    // holds background work (a running shell, subagent) is
                    // only pausing: the runtime will wake the agent with
                    // another turn. Hold the completion instead of failing
                    // the delivery and dispatching a second worker.
                    if deps.sessions.holds_background_work(chat_id)
                        || deps.sessions.waiting_on_background(chat_id)
                    {
                        return Watched::Held(result.clone());
                    }
                    let ticket = store
                        .ticket(ticket_id)
                        .ok()
                        .flatten()
                        .filter(|ticket| !ticket.status.is_closed());
                    if let Some(ticket) = ticket {
                        let mut outcome = state.evidence.into_result(&ticket, result.as_deref());
                        if super::verified::enabled(&ticket) {
                            outcome.ci_passed = false;
                            outcome.merged = false;
                        }
                        if ticket.worktree.is_none()
                            && ticket.project.checkout == nia_proto::bot::CheckoutMode::Shared
                            && let Ok(Some(space)) = deps.workspace.space(&ticket.project.space_id)
                        {
                            for path in git_changed_files_in(&space.path, &ticket.project.base_branch) {
                                if !outcome.changed_files.contains(&path) {
                                    outcome.changed_files.push(path);
                                }
                            }
                        }
                        // The worker may have landed the work by merging its
                        // pull request itself (or the provider watcher may be
                        // unavailable): local Git history then proves the PR
                        // merged, and the ticket must close instead of asking
                        // the worker to review an already-merged PR again.
                        if !super::verified::enabled(&ticket) && !outcome.merged
                            && let Some(url) = outcome.pull_request.as_deref()
                            && crate::bot::reconcile::pr_merged_evidence(deps, &ticket, url)
                        {
                            outcome.merged = true;
                        }
                        if !outcome.is_empty() {
                            let has_pull_request = outcome.pull_request.is_some();
                            let needs_delivery_gate = has_pull_request || matches!(ticket.completion_policy,
                                nia_proto::bot::TicketCompletionPolicy::PullRequestCreated
                                | nia_proto::bot::TicketCompletionPolicy::VerifiedPullRequest
                                | nia_proto::bot::TicketCompletionPolicy::PullRequestMerged);
                            if needs_delivery_gate && !super::verified::enabled(&ticket) {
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
                            if needs_delivery_gate
                                && ticket.completion_policy != nia_proto::bot::TicketCompletionPolicy::VerifiedPullRequest
                                && let Err(reason) = nia_bot::delivery::before_delivery(&ticket, &outcome)
                            {
                                if let Err(error) = store.record_result(ticket_id, &outcome, "worker") {
                                    tracing::warn!(target: "nia::bot", %ticket_id, %error, "watch: before-delivery result");
                                } else {
                                    tracing::info!(target: "nia::bot", %ticket_id, reason, "watch: before-delivery blocked completion");
                                }
                                let failure = format!("before-delivery 检查失败：{reason}");
                                let attempt_key = state.active.take();
                                let _ = crate::bot::dispatch::note_worker_failure(
                                    deps, ticket_id, Some(chat_id), attempt_key.as_deref(), &failure,
                                );
                                crate::bot::reporter::report_failure(deps, ticket_id, chat_id, &failure);
                                state.stop = true;
                                let deps = deps.clone();
                                tokio::spawn(async move {
                                    crate::bot::scheduler::dispatch_queued(&deps).await;
                                });
                                return Watched::Stop;
                            }
                            let recorded = if super::verified::enabled(&ticket) {
                                record_verified_outcome(store, &ticket, &mut state.active, &outcome)
                            } else {
                                store.record_result(ticket_id, &outcome, "worker")
                            };
                            if let Err(error) = recorded {
                                tracing::warn!(target: "nia::bot", %ticket_id, %error, "watch: result");
                            }
                        }
                        // The projection decides: done when the result
                        // satisfies the policy, otherwise waiting on the
                        // delivery gate (review / merge / external).
                        sync_state(deps, ticket_id, chat_id, state, "done");
                        match store.ticket(ticket_id).ok().flatten() {
                            Some(ticket) if ticket.status.is_closed() => {
                                if let Some(attempt_key) = state.active.take() {
                                    let _ = store.end_dispatch(&attempt_key, nia_bot::DISPATCH_FINISHED);
                                }
                                return Watched::Stop;
                            }
                            _ => {}
                        }
                    }
                    // Turn over: the lease is done, the binding stays.
                    if let Some(attempt_key) = state.active.take() {
                        let _ = store.end_dispatch(&attempt_key, nia_bot::DISPATCH_FINISHED);
                    }
                    if !deps.sessions.turn_in_flight(chat_id) {
                        sync_state(deps, ticket_id, chat_id, state, "done-settled");
                    }
                    Watched::Continue
                }
                DoneStatus::Errored => {
                    if state.user_stopped(deps, chat_id) && !deps.sessions.turn_in_flight(chat_id) {
                        settle_user_stop(deps, ticket_id, chat_id, state);
                        return Watched::Continue;
                    }
                    let reason = error.clone().unwrap_or_else(|| "worker 报错结束".into());
                    state.last_error = Some(reason.clone());
                    fail_attempt(deps, ticket_id, chat_id, state, &reason);
                    Watched::Stop
                }
                DoneStatus::Interrupted => {
                    if state.user_stopped(deps, chat_id) && !deps.sessions.turn_in_flight(chat_id) {
                        settle_user_stop(deps, ticket_id, chat_id, state);
                        return Watched::Continue;
                    }
                    // An interrupted turn is not proof the worker stopped: the
                    // engine's own progress nudge aborts a turn exactly like a
                    // person stopping the chat does, and the worker carries on
                    // with its next turn. While the lease is still alive the
                    // worker is still there, so the ticket stays where it is
                    // and the watcher keeps watching.
                    if lease_is_alive(store, ticket_id, &state.active) {
                        return Watched::Interrupted;
                    }
                    if state.active.is_none() {
                        // Resident binding: a turn ended without a lease; the
                        // projection decides from the result and policy.
                        sync_state(deps, ticket_id, chat_id, state, "interrupted");
                        return Watched::Continue;
                    }
                    fail_attempt(deps, ticket_id, chat_id, state, "worker 被中断");
                    Watched::Stop
                }
            }
        }
        _ => {
            // Token/tool activity while working: project the running state.
            let working = deps.sessions.turn_in_flight(chat_id)
                || deps.sessions.session_status(chat_id).is_some_and(|session| {
                    session.status == nia_proto::SessionStatus::Working
                });
            if working {
                sync_activity(deps, ticket_id, chat_id, state, trigger);
            }
            Watched::Continue
        }
    }
}

/// Whether this watcher's worker still holds a live lease.
///
/// The watcher is the one saying the worker is there (it heartbeats the lease
/// every [`lease::HEARTBEAT`]), so a lease that is still ours and has not run
/// out means the worker is still around and must not be dispatched over.
fn lease_is_alive(store: &nia_bot::BotStore, ticket_id: &str, attempt_key: &Option<String>) -> bool {
    let Some(attempt_key) = attempt_key.as_deref() else {
        return false;
    };
    store
        .live_dispatch(ticket_id)
        .ok()
        .flatten()
        .is_some_and(|lease| {
            lease.attempt_key == attempt_key && !lease.is_expired(chrono::Utc::now())
        })
}

/// Settle the ticket after its worker reported a finished result: close it
/// when its completion policy is satisfied, otherwise keep the evidence and
/// hand the ticket to a person for review instead of leaving it `running`.
/// Returns the review need when the ticket moved to waiting.
#[cfg(test)]
fn settle_worker_result(
    store: &nia_bot::BotStore,
    ticket: &nia_proto::bot::Ticket,
    outcome: &TicketResult,
) -> Option<Need> {
    use nia_proto::bot::TicketStatus;
    if !outcome.is_empty() {
        // An open, unmerged PR is a delivery workflow even when the ticket
        // kept the permissive worker-report policy. Keep it open for provider
        // observations instead of silently closing on the worker text.
        let awaits_merge = outcome.pull_request.is_some()
            && !outcome.merged
            && matches!(
                ticket.completion_policy,
                nia_proto::bot::TicketCompletionPolicy::WorkerReport
                    | nia_proto::bot::TicketCompletionPolicy::PullRequestMerged
            );
        if awaits_merge {
            if let Err(error) = store.record_result(&ticket.id, outcome, "worker") {
                tracing::warn!(target: "nia::bot", ticket = %ticket.id, %error, "watch: review result");
            }
        } else if let Err(error) = store.complete_ticket(&ticket.id, outcome, "worker") {
            // The policy wants more than the worker gave (a check that
            // passed, a person's word). Keep the evidence so the Bot can
            // still decide.
            if let Err(error) = store.record_result(&ticket.id, outcome, "worker") {
                tracing::warn!(target: "nia::bot", ticket = %ticket.id, %error, "watch: result");
            } else {
                tracing::info!(target: "nia::bot", ticket = %ticket.id, %error, "watch: result recorded, ticket left open");
            }
        }
    }
    let updated = store.ticket(&ticket.id).ok().flatten()?;
    if updated.status.is_closed() || updated.status == TicketStatus::Waiting {
        return None;
    }
    let need = match updated
        .result
        .as_ref()
        .and_then(|result| result.pull_request.as_deref())
    {
        Some(pull_request) => nia_bot::state::pr_review_need(
            Some(pull_request),
            updated.result.as_ref().is_some_and(|result| result.merged),
        ),
        None => nia_bot::state::review_need(review_wait_note(updated.completion_policy)),
    };
    match store.set_ticket_status(&updated.id, TicketStatus::Waiting, Some(need.clone()), "worker") {
        Ok(_) => Some(need),
        Err(error) => {
            tracing::warn!(target: "nia::bot", ticket = %updated.id, %error, "watch: review wait");
            None
        }
    }
}

#[cfg(test)]
fn review_wait_note(policy: nia_proto::bot::TicketCompletionPolicy) -> &'static str {
    use nia_proto::bot::TicketCompletionPolicy as Policy;
    match policy {
        Policy::HumanReview => "等待人工审核 worker 的回报",
        Policy::CommandPass => "等待检查通过后关闭",
        Policy::PullRequestMerged | Policy::PullRequestCreated => "PR 已创建，等待审核合入",
        Policy::VerifiedPullRequest => "正在核对 PR、冲突和当前提交的 CI",
        Policy::WorkerReport => "worker 已回报完成，等待人工确认",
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

#[cfg(test)]
mod tests {
    use super::*;
    use nia_proto::bot::TicketStatus;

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

    fn running_ticket(
        policy: nia_proto::bot::TicketCompletionPolicy,
    ) -> (nia_bot::BotStore, nia_proto::bot::Ticket) {
        use nia_bot::{Bot, BotPolicy, CheckoutMode, NewTicket, ProjectBinding};
        use nia_proto::HarnessId;
        let store = nia_bot::BotStore::open_in_memory().unwrap();
        let now = chrono::Utc::now();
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
        let ticket = store
            .set_ticket_status(&ticket.id, TicketStatus::Running, None, "bot")
            .unwrap();
        (store, ticket)
    }

    #[test]
    fn a_worker_report_with_an_open_pr_waits_for_review_instead_of_running() {
        let (store, ticket) = running_ticket(nia_proto::bot::TicketCompletionPolicy::WorkerReport);
        let outcome = TicketResult {
            summary: "改好了，PR 已创建".into(),
            pull_request: Some("https://github.com/blankPen/Nia/pull/7".into()),
            ..Default::default()
        };
        let need = settle_worker_result(&store, &ticket, &outcome).expect("review need");
        assert_eq!(need.kind, NeedKind::Review);
        assert!(need.note.contains("https://github.com/blankPen/Nia/pull/7"), "{}", need.note);
        let updated = store.ticket(&ticket.id).unwrap().unwrap();
        assert_eq!(updated.status, TicketStatus::Waiting);
        assert_eq!(updated.need, Some(need));
        assert_eq!(updated.result.as_ref().map(|result| result.summary.as_str()), Some("改好了，PR 已创建"));
        assert_eq!(store.inbox_items().unwrap().len(), 1);
    }

    #[test]
    fn a_worker_report_closes_without_a_pr_and_with_a_merged_pr() {
        let (store, ticket) = running_ticket(nia_proto::bot::TicketCompletionPolicy::WorkerReport);
        let outcome = TicketResult {
            summary: "改好了".into(),
            ..Default::default()
        };
        assert!(settle_worker_result(&store, &ticket, &outcome).is_none());
        assert_eq!(store.ticket(&ticket.id).unwrap().unwrap().status, TicketStatus::Done);

        let (store, ticket) = running_ticket(nia_proto::bot::TicketCompletionPolicy::WorkerReport);
        let outcome = TicketResult {
            summary: "改好了，PR 已合并".into(),
            pull_request: Some("https://github.com/blankPen/Nia/pull/8".into()),
            merged: true,
            ..Default::default()
        };
        assert!(settle_worker_result(&store, &ticket, &outcome).is_none());
        assert_eq!(store.ticket(&ticket.id).unwrap().unwrap().status, TicketStatus::Done);
    }

    #[test]
    fn pull_request_merged_policy_waits_for_review_until_the_pr_merges() {
        let (store, ticket) = running_ticket(nia_proto::bot::TicketCompletionPolicy::PullRequestMerged);
        let outcome = TicketResult {
            summary: "改好了".into(),
            pull_request: Some("https://github.com/blankPen/Nia/pull/9".into()),
            ..Default::default()
        };
        let need = settle_worker_result(&store, &ticket, &outcome).expect("review need");
        assert_eq!(need.kind, NeedKind::Review);
        let updated = store.ticket(&ticket.id).unwrap().unwrap();
        assert_eq!(updated.status, TicketStatus::Waiting);
        assert_eq!(updated.result.as_ref().and_then(|result| result.pull_request.clone()), Some("https://github.com/blankPen/Nia/pull/9".into()));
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
    fn the_ledger_reads_a_pull_request_url_the_worker_reported() {
        let mut evidence = Evidence::default();
        evidence.text.push_str("已完成，PR 链接：https://github.com/blankPen/Nia/pull/158。");
        let result = evidence.into_result(&ticket(), None);
        assert_eq!(
            result.pull_request.as_deref(),
            Some("https://github.com/blankPen/Nia/pull/158")
        );

        let mut from_output = Evidence::default();
        from_output.observe(&AgentEvent::ToolResult {
            id: "t1".into(),
            is_error: false,
            output: Some("https://github.com/blankPen/Nia/pull/159\n".into()),
            diff: None,
            preview_paths: Vec::new(),
            image_payloads: Vec::new(),
            exit_code: Some(0),
        });
        let result = from_output.into_result(&ticket(), None);
        assert_eq!(
            result.pull_request.as_deref(),
            Some("https://github.com/blankPen/Nia/pull/159")
        );

        let report = "见 [PR](https://gitlab.com/group/proj/-/merge_requests/42)";
        assert_eq!(
            pull_request_url(report).as_deref(),
            Some("https://gitlab.com/group/proj/-/merge_requests/42")
        );
        assert_eq!(
            pull_request_url("https://github.com/a/b/pull/3，完成").as_deref(),
            Some("https://github.com/a/b/pull/3")
        );
        assert_eq!(pull_request_url("https://github.com/a/b/issues/3"), None);
    }

    #[test]
    fn the_ledger_finds_changes_made_through_the_shell() {
        let repo = tempfile::tempdir().expect("temp dir");
        let git = |args: &[&str]| {
            let output = std::process::Command::new("git")
                .current_dir(repo.path())
                .args(args)
                .env("GIT_AUTHOR_NAME", "Nia")
                .env("GIT_AUTHOR_EMAIL", "nia@example.com")
                .env("GIT_COMMITTER_NAME", "Nia")
                .env("GIT_COMMITTER_EMAIL", "nia@example.com")
                .output()
                .expect("git runs");
            assert!(
                output.status.success(),
                "git {args:?}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        };
        git(&["init", "-b", "main"]);
        std::fs::write(repo.path().join("README.md"), "base\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-m", "base"]);
        git(&["checkout", "-b", "nia/tk-1-shell"]);
        std::fs::create_dir_all(repo.path().join("src")).unwrap();
        std::fs::write(repo.path().join("src/shell.py"), "print('hi')\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-m", "shell edit"]);
        std::fs::write(repo.path().join("README.md"), "changed\n").unwrap();
        std::fs::write(repo.path().join("notes.txt"), "untracked\n").unwrap();

        let mut ticket = ticket();
        ticket.project.base_branch = "main".into();
        ticket.worktree = Some(nia_proto::bot::WorktreeRef {
            path: repo.path().to_string_lossy().into_owned(),
            branch: "nia/tk-1-shell".into(),
        });
        let evidence = Evidence::default();
        let result = evidence.into_result(&ticket, Some("改了文件"));
        assert!(result.changed_files.contains(&"src/shell.py".to_owned()), "{:?}", result.changed_files);
        assert!(result.changed_files.contains(&"README.md".to_owned()), "{:?}", result.changed_files);
        assert!(result.changed_files.contains(&"notes.txt".to_owned()), "{:?}", result.changed_files);
    }

    #[test]
    fn the_ledger_result_keeps_delivery_evidence_already_on_the_ticket() {
        let mut ticket = ticket();
        ticket.result = Some(serde_json::from_value(serde_json::json!({
            "pullRequest": "https://github.com/blankPen/Nia/pull/9",
            "ciPassed": true,
            "merged": false,
        })).expect("previous result"));
        let mut evidence = Evidence::default();
        evidence.text.push_str("新的结论");
        let result = evidence.into_result(&ticket, Some("新的结论"));
        assert_eq!(result.summary, "新的结论");
        assert_eq!(
            result.pull_request.as_deref(),
            Some("https://github.com/blankPen/Nia/pull/9")
        );
        assert!(result.ci_passed);
        assert!(!result.merged);
    }

    #[test]
    fn placeholder_pull_request_links_are_ignored_and_drop_their_flags() {
        let mut evidence = Evidence::default();
        evidence.text.push_str("PR 链接：https://github.com/example/repo/pull/7");
        evidence.observe(&AgentEvent::ToolResult {
            id: "t1".into(),
            is_error: false,
            output: Some("https://github.com/example/repo/pull/8\n".into()),
            diff: None,
            preview_paths: Vec::new(),
            image_payloads: Vec::new(),
            exit_code: Some(0),
        });
        let result = evidence.into_result(&ticket(), None);
        assert_eq!(result.pull_request, None);

        let mut ticket = ticket();
        ticket.result = Some(serde_json::from_value(serde_json::json!({
            "pullRequest": "https://github.com/example/repo/pull/7",
            "ciPassed": true,
            "merged": true,
        })).expect("previous result"));
        let result = Evidence::default().into_result(&ticket, Some("新的结论"));
        assert_eq!(result.pull_request, None);
        assert!(!result.ci_passed);
        assert!(!result.merged);
    }

    #[test]
    fn a_manual_worker_turn_backfills_a_real_pull_request() {
        use nia_bot::{Bot, BotPolicy, CheckoutMode, NewTicket, ProjectBinding};
        use nia_proto::HarnessId;
        let dir = tempfile::tempdir().unwrap();
        let host = crate::bot::BotHost::open(dir.path()).unwrap();
        let store = host.store();
        let now = chrono::Utc::now();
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
        let new = NewTicket {
            bot_id: "bot_1".into(),
            title: "fix".into(),
            branch_slug: String::new(),
            brief: "b".into(),
            done_means: "tests pass".into(),
            request: "r".into(),
            project: bot.projects[0].clone(),
            requester: None,
            completion_policy: nia_proto::bot::TicketCompletionPolicy::WorkerReport,
        };
        let ticket = store.create_ticket(&new).unwrap();
        store
            .record_result(
                &ticket.id,
                &TicketResult {
                    summary: "完成".into(),
                    pull_request: Some("https://github.com/example/repo/pull/7".into()),
                    merged: true,
                    ..Default::default()
                },
                "worker",
            )
            .unwrap();
        store
            .set_ticket_dispatch(&ticket.id, "chat-worker", None, 1)
            .unwrap();

        // The placeholder from the first turn is gone from the ledger.
        let current = store.ticket(&ticket.id).unwrap().unwrap().result.unwrap();
        assert_eq!(current.pull_request, None);
        assert!(!current.merged);

        // A manual continuation creates the real PR; its link backfills.
        backfill_pull_request(
            &host,
            "chat-worker",
            &AgentEvent::Done {
                status: DoneStatus::Completed,
                result: Some("PR 已创建：https://github.com/blankPen/Nia/pull/189".into()),
                error: None,
                session_id: None,
            },
        );
        let updated = store.ticket(&ticket.id).unwrap().unwrap();
        let result = updated.result.expect("result");
        assert_eq!(
            result.pull_request.as_deref(),
            Some("https://github.com/blankPen/Nia/pull/189")
        );
        assert!(!result.merged);
        assert!(!result.ci_passed);
        assert_eq!(
            store
                .delivery_record(&ticket.id)
                .unwrap()
                .and_then(|record| record.pull_request)
                .as_deref(),
            Some("https://github.com/blankPen/Nia/pull/189")
        );

        // A placeholder in a later manual turn never backfills.
        let other = store.create_ticket(&new).unwrap();
        store
            .record_result(
                &other.id,
                &TicketResult {
                    summary: "完成".into(),
                    ..Default::default()
                },
                "worker",
            )
            .unwrap();
        store
            .set_ticket_dispatch(&other.id, "chat-worker-2", None, 1)
            .unwrap();
        backfill_pull_request(
            &host,
            "chat-worker-2",
            &AgentEvent::ToolResult {
                id: "t1".into(),
                is_error: false,
                output: Some("https://github.com/example/repo/pull/7".into()),
                diff: None,
                preview_paths: Vec::new(),
                image_payloads: Vec::new(),
                exit_code: Some(0),
            },
        );
        let other = store.ticket(&other.id).unwrap().unwrap();
        assert_eq!(other.result.unwrap().pull_request, None);
    }

    #[test]
    fn a_resident_binder_records_a_verified_report_after_the_lease_is_gone() {
        use nia_bot::{Bot, BotPolicy, CheckoutMode, NewTicket, ProjectBinding};
        use nia_proto::HarnessId;
        use nia_proto::bot::{TicketCompletionPolicy, WorktreeRef};
        let dir = tempfile::tempdir().unwrap();
        let host = crate::bot::BotHost::open(dir.path()).unwrap();
        let store = host.store();
        let now = chrono::Utc::now();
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
        let new = NewTicket {
            bot_id: "bot_1".into(),
            title: "fix".into(),
            branch_slug: String::new(),
            brief: "b".into(),
            done_means: "tests pass".into(),
            request: "r".into(),
            project: bot.projects[0].clone(),
            requester: None,
            completion_policy: TicketCompletionPolicy::VerifiedPullRequest,
        };
        let created = store.create_ticket(&new).unwrap();
        let lease = store
            .claim_ticket(&created.id, "evt", host.owner(), std::time::Duration::from_secs(90))
            .unwrap()
            .expect("claim");
        assert!(store
            .bind_dispatch_worker(
                &lease,
                "chat-verified",
                Some(&WorktreeRef {
                    path: "/worktrees/verified".into(),
                    branch: "nia/verified".into(),
                }),
                std::time::Duration::from_secs(90),
            )
            .unwrap());
        let ticket = store.ticket(&created.id).unwrap().unwrap();
        let pr = "https://github.com/blankPen/Nia/pull/220";
        let outcome = TicketResult {
            summary: "完成".into(),
            pull_request: Some(pr.into()),
            ..Default::default()
        };

        // With a live attempt the lease-fenced write records the report.
        let mut active = Some(lease.attempt_key.clone());
        let recorded = record_verified_outcome(store, &ticket, &mut active, &outcome).unwrap();
        assert_eq!(recorded.result_revision, ticket.result_revision + 1);
        assert_eq!(active.as_deref(), Some(lease.attempt_key.as_str()));

        // The lease was released (recovered / finished) while the session
        // kept running. The stale key no longer writes; the resident binder
        // still records the report and its PR evidence instead of dropping
        // them, and drops the dead key.
        let ticket = store.ticket(&created.id).unwrap().unwrap();
        store
            .end_dispatch(&lease.attempt_key, nia_bot::DISPATCH_RELEASED)
            .unwrap();
        let outcome = TicketResult {
            summary: "完成（第二回合）".into(),
            pull_request: Some(pr.into()),
            ..Default::default()
        };
        let mut active = Some(lease.attempt_key.clone());
        let recorded = record_verified_outcome(store, &ticket, &mut active, &outcome).unwrap();
        assert_eq!(recorded.result_revision, ticket.result_revision + 1);
        let result = recorded.result.expect("result");
        assert_eq!(result.summary, "完成（第二回合）");
        assert_eq!(result.pull_request.as_deref(), Some(pr));
        assert_eq!(active, None);
    }
}
