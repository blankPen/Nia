//! The engine-owned Bot reconciliation loop.
//!
//! Existing RPC paths still trigger an immediate scheduler pass. This loop is
//! the durable safety net: it recovers stale leases and starts queued work
//! after a restart, and periodically reconciles tickets when no UI is open.

use std::time::Duration;
use std::collections::HashMap;
use chrono::{Duration as ChronoDuration, Utc};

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
    start_enabled_channels(&deps).await;
    // Recover and reconcile before accepting the next scheduler pass.
    // This is the restart boundary that prevents duplicate workers.
    super::reconcile::reconcile(&deps);
    restore_watchers(&deps);
    let pr_tracker = tokio::spawn(super::pr_tracker::run(deps.clone(), cancel.clone()));
    scheduler::dispatch_queued(&deps).await;
    super::outbox::flush(deps.bot.store(), &deps.channels, &deps.doc_host).await;
    let mut ticker = tokio::time::interval(RECONCILE_INTERVAL);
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
                super::outbox::flush(deps.bot.store(), &deps.channels, &deps.doc_host).await;
            }
        }
    }
    // The tracker shares the cancellation token; await it so no task keeps
    // holding `deps` (and `doc_host`) once shutdown returns.
    let _ = pr_tracker.await;
}

async fn start_enabled_channels(deps: &BotDeps) {
    if let Ok(bindings) = deps.bot.store().all_channel_bindings() {
        for binding in bindings.into_iter().filter(|binding| binding.enabled) {
            if let Err(error) = deps.channels.start_binding(binding).await {
                tracing::warn!(target: "nia::bot", %error, "channel startup failed");
            }
        }
    }
}

async fn monitor_workers(
    deps: &BotDeps,
    nudged_at: &mut HashMap<String, chrono::DateTime<Utc>>,
) {
    let now = Utc::now();
    let Ok(dispatches) = deps.bot.store().live_dispatches() else { return; };
    for dispatch in dispatches {
        let Some(chat_id) = dispatch.worker_chat_id else { continue; };
        let Some(last_activity) = deps.bot.store().worker_snapshot(&dispatch.ticket_id)
            .ok().flatten().and_then(|snapshot| snapshot.last_activity_at) else { continue; };
        if now.signed_duration_since(last_activity) < QUIET_NUDGE_AFTER {
            continue;
        }
        if nudged_at.get(&chat_id).is_some_and(|at| now.signed_duration_since(*at) < QUIET_NUDGE_COOLDOWN) {
            continue;
        }
        let prompt = "请汇报当前工单进展、最近完成的步骤、下一步计划和是否遇到阻塞。不要停止正在运行的测试或编译。";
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
    let Ok(dispatches) = deps.bot.store().live_dispatches() else { return; };
    for dispatch in dispatches {
        let Some(chat_id) = dispatch.worker_chat_id else { continue; };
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
