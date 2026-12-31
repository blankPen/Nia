//! Telling the Bot's main session what happened.
//!
//! A finished worker wakes the Bot once, as a message in its own chat, so the
//! Bot's next turn knows the result and can close or reopen the ticket. The
//! ticket — not the message — stays the record; the message is only a prompt.
//!
//! The home wake stays short. Full evidence remains on the ticket, in
//! the worker conversation and in the channel delivery; the wake carries
//! only the status, a short summary, and the `bot_ticket_get` pointer.

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use nia_doc::MessagePart;
use sha2::{Digest, Sha256};

use nia_proto::bot::{
    Need, NeedSource, ReportPolicy, TICKET_NOTICE_BLOCKED, TICKET_NOTICE_FAILURE,
    TICKET_NOTICE_PROGRESS, TICKET_NOTICE_RECEIPT, TICKET_NOTICE_WAITING, Ticket, TicketResult,
    TicketStatus, TicketView,
};

use crate::bot::BotDeps;

/// How much of the worker's conclusion reaches the Bot main chat. The main
/// chat is told only the status and a sentence or two; the ticket keeps the
/// complete result for `bot_ticket_get`.
pub const MAX_REPORT_SUMMARY_CHARS: usize = 180;

/// 同一 Issue 的进度/渠道通知的节流窗口（毫秒）。普通进度远多于完成/失败，
/// 更长的窗口避免飞书等渠道被刷屏。
const PROGRESS_WINDOW_MS: u64 = 15_000;

fn recent_emits() -> &'static Mutex<HashMap<String, Instant>> {
    static RECENT: OnceLock<Mutex<HashMap<String, Instant>>> = OnceLock::new();
    RECENT.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 合并/节流闸门：同一 key 在 `window_ms` 内只放行一次；`merge_window_ms`
/// 为 0 表示不合并。抽成纯函数方便单测注入时间。
fn merge_gate_at(
    state: &mut HashMap<String, Instant>,
    now: Instant,
    key: &str,
    window_ms: u64,
) -> bool {
    if window_ms == 0 {
        return true;
    }
    if let Some(last) = state.get(key)
        && now.saturating_duration_since(*last) < Duration::from_millis(window_ms)
    {
        return false;
    }
    if state.len() > 512 {
        state.retain(|_, at| now.saturating_duration_since(*at) < Duration::from_secs(600));
    }
    state.insert(key.to_string(), now);
    true
}

fn merge_gate(key: &str, window_ms: u64) -> bool {
    let mut guard = recent_emits()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    merge_gate_at(&mut guard, Instant::now(), key, window_ms)
}

/// 开工与普通进度：默认只静默更新任务板/快照（由 watcher 负责），不唤醒
/// 主会话模型；当策略关闭 `silent_progress` 时才按节流发事件回合。
/// 渠道若开启 `notify_progress`，按较长窗口合并后投递一条简短进展。
pub fn report_progress(deps: &BotDeps, ticket_id: &str, worker_chat_id: &str) {
    // 流式文本增量会高频触发；先做一次进程内轻量节流，避免每个 delta 都查库。
    if !merge_gate(&format!("progress-tick:{}", ticket_id), 1000) {
        return;
    }
    let store = deps.bot.store();
    let Ok(Some(ticket)) = store.ticket(ticket_id) else { return; };
    if super::verified::enabled(&ticket) {
        return;
    }
    let Ok(Some(bot)) = store.bot(&ticket.bot_id) else { return; };
    let policy = &bot.policy.report_policy;
    let message = format!(
        "{TICKET_NOTICE_PROGRESS} {} · {}\nworker 会话 `{worker_chat_id}` 正在执行。\n进展与最终结论见 Issue：bot_ticket_get {}",
        ticket.id, ticket.title, ticket.id
    );
    if !policy.silent_progress {
        let window = policy.merge_window_ms.max(PROGRESS_WINDOW_MS);
        if merge_gate(&format!("progress:{}", ticket.id), window)
            && let Some(home_chat_id) = bot.home_chat_id.clone()
            && let Err(error) = deps.doc_host.queue_bot_notice(&home_chat_id, &message)
        {
            tracing::warn!(target: "nia::bot", %ticket_id, %error, "reporter: cannot reach main chat for progress");
        }
    } else {
        tracing::debug!(target: "bot.report", ticket = %ticket.id, "silent progress");
    }
    if merge_gate(&format!("channel-progress:{}", ticket.id), PROGRESS_WINDOW_MS) {
        queue_channel_updates(deps, &ticket, &message, "ticket-progress");
    }
}

/// Compress a worker result into at most two sentences and a short line.
fn brief_summary(text: &str) -> String {
    let flat: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.is_empty() {
        return String::new();
    }
    let mut out = String::new();
    let mut sentences = 0;
    let mut truncated = false;
    for ch in flat.chars() {
        if out.chars().count() >= MAX_REPORT_SUMMARY_CHARS {
            truncated = true;
            break;
        }
        out.push(ch);
        if matches!(ch, '。' | '.' | '!' | '！' | '?' | '？') {
            sentences += 1;
            if sentences >= 2 {
                break;
            }
        }
    }
    let mut out = out.trim_end().to_string();
    if truncated {
        if let Some((index, _)) = out.char_indices().next_back()
            && out.chars().count() >= MAX_REPORT_SUMMARY_CHARS
        {
            out.truncate(index);
        }
        out.push('…');
    }
    out
}

/// Post a worker's result into the Bot's main chat.
pub fn report_result(
    deps: &BotDeps,
    ticket_id: &str,
    worker_chat_id: &str,
    result: Option<&str>,
) {
    let store = deps.bot.store();
    let Ok(Some(ticket)) = store.ticket(ticket_id) else {
        return;
    };
    if super::verified::enabled(&ticket) {
        return;
    }
    let Ok(Some(bot)) = store.bot(&ticket.bot_id) else {
        return;
    };
    let Some(home_chat_id) = bot.home_chat_id.clone() else {
        return;
    };
    let message = compose_message(
        &ticket.id,
        &ticket.title,
        ticket.status == TicketStatus::Done,
        worker_chat_id,
        ticket.result.as_ref(),
        result,
    );
    let policy = &bot.policy.report_policy;
    if !merge_gate(&format!("done:{}", ticket.id), policy.merge_window_ms) {
        tracing::debug!(target: "bot.report", ticket = %ticket.id, kind = "done", "duplicate result merged");
        return;
    }
    if policy.wake_on_done {
        if let Err(error) = deps.doc_host.queue_bot_notice(&home_chat_id, &message) {
            tracing::warn!(target: "nia::bot", %ticket_id, %error, "reporter: cannot reach main chat");
        }
        share_report_images(deps, &ticket, worker_chat_id, &home_chat_id, result);
    } else {
        tracing::debug!(target: "bot.report", ticket = %ticket.id, kind = "done", "wake disabled");
    }
    queue_channel_updates(deps, &ticket, &message, "ticket-update");
}

/// Tell the Bot main chat and every bound Channel that a worker needs a human.
/// Waiting is high priority and therefore bypasses ordinary progress merging.
pub fn report_waiting(deps: &BotDeps, ticket_id: &str, worker_chat_id: &str, need: &Need) {
    let store = deps.bot.store();
    let Ok(Some(ticket)) = store.ticket(ticket_id) else { return; };
    if super::verified::enabled(&ticket) {
        queue_verified_decision(store, &ticket, need);
        return;
    }
    let Ok(Some(bot)) = store.bot(&ticket.bot_id) else { return; };
    let message = format!(
        "{TICKET_NOTICE_WAITING} {} · {}\nworker 会话 `{worker_chat_id}` 需要你处理。\n原因：{}\nIssue 状态变化，请主动查看 Issue：bot_ticket_get {}。\n请在 Bot 主会话中回答，或使用 Issue 操作继续。",
        ticket.id, ticket.title, need.note.trim(), ticket.id
    );
    let policy = &bot.policy.report_policy;
    // 等待是唯一会阻塞 worker 的状态：不参与合并，立即唤醒（除非策略关闭）。
    if policy.wake_on_waiting {
        if let Some(home_chat_id) = bot.home_chat_id {
            if let Err(error) = deps.doc_host.queue_bot_notice(&home_chat_id, &message) {
                tracing::warn!(target: "nia::bot", %ticket_id, %error, "reporter: cannot reach main chat for waiting state");
            }
        }
    } else {
        tracing::debug!(target: "bot.report", ticket = %ticket.id, kind = "waiting", "wake disabled");
    }
    queue_channel_updates(deps, &ticket, &message, "ticket-waiting");
}

/// Tell the Bot main chat and every bound Channel that a ticket stopped
/// retrying and is waiting on a person before any worker could run (a
/// dispatch failure: missing base branch, worktree, chat or packet). The
/// reason is the full question the need carries, not its 160-char summary.
pub fn report_blocked(deps: &BotDeps, ticket_id: &str, need: &Need) {
    let store = deps.bot.store();
    let Ok(Some(ticket)) = store.ticket(ticket_id) else { return; };
    if super::verified::enabled(&ticket) {
        queue_verified_decision(store, &ticket, need);
        return;
    }
    let Ok(Some(bot)) = store.bot(&ticket.bot_id) else { return; };
    let detail = need
        .question
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| need.note.trim());
    let message = format!(
        "{TICKET_NOTICE_BLOCKED} {} · {}\nIssue 没能开工：{}\n已在 Issue 面板标记为等你决定。修正后可以让我重试这个 Issue。\nIssue 状态变化，请主动查看 Issue：bot_ticket_get {}。",
        ticket.id, ticket.title, detail, ticket.id
    );
    let policy = &bot.policy.report_policy;
    if policy.wake_on_waiting {
        if let Some(home_chat_id) = bot.home_chat_id {
            if let Err(error) = deps.doc_host.queue_bot_notice(&home_chat_id, &message) {
                tracing::warn!(target: "nia::bot", %ticket_id, %error, "reporter: cannot reach main chat for blocked state");
            }
        }
    } else {
        tracing::debug!(target: "bot.report", ticket = %ticket.id, kind = "blocked", "wake disabled");
    }
    queue_channel_updates(deps, &ticket, &message, "ticket-waiting");
}

pub fn report_failure(deps: &BotDeps, ticket_id: &str, worker_chat_id: &str, reason: &str) {
    let store = deps.bot.store();
    let Ok(Some(ticket)) = store.ticket(ticket_id) else { return; };
    if super::verified::enabled(&ticket) {
        if let Some(need) = ticket.need.as_ref() {
            queue_verified_decision(store, &ticket, need);
        }
        return;
    }
    let Ok(Some(bot)) = store.bot(&ticket.bot_id) else { return; };
    let message = format!(
        "{TICKET_NOTICE_FAILURE} {} · {}\nworker 会话 `{worker_chat_id}` 没有完成。\n原因：{}\nIssue 状态变化，请主动查看 Issue：bot_ticket_get {}。\nBot 会按重试策略继续推进，超过上限会请求人工处理。",
        ticket.id, ticket.title, reason.trim(), ticket.id
    );
    let policy = &bot.policy.report_policy;
    if !merge_gate(&format!("failure:{}", ticket.id), policy.merge_window_ms) {
        tracing::debug!(target: "bot.report", ticket = %ticket.id, kind = "failure", "duplicate failure merged");
        return;
    }
    if policy.wake_on_failure {
        if let Some(home_chat_id) = bot.home_chat_id {
            let _ = deps.doc_host.queue_bot_notice(&home_chat_id, &message);
        }
    } else {
        tracing::debug!(target: "bot.report", ticket = %ticket.id, kind = "failure", "wake disabled");
    }
    queue_channel_updates(deps, &ticket, &message, "ticket-failure");
}

/// Wake the Bot main chat when a ticket's PR delivery state changes
/// (created, conflict, CI failure, review request, merged, closed…).
///
/// This is the missing link between the delivery watcher and the front desk:
/// without it a conflict on a PR only sat in the ledger until someone asked,
/// so the Bot could not act on it on its own. The notice stays short and
/// carries the event, what the engine already did, the worker chat and the
/// `bot_ticket_get` pointer; the Bot reads the ticket before deciding.
pub fn report_delivery_event(
    deps: &BotDeps,
    ticket: &nia_proto::bot::Ticket,
    event: &nia_bot::delivery::DeliveryEvent,
    action: &str,
) {
    if super::verified::enabled(ticket) {
        return;
    }
    let Ok(Some(bot)) = deps.bot.store().bot(&ticket.bot_id) else { return; };
    let message = compose_delivery_message(ticket, event, action);
    if let Some(home_chat_id) = bot.home_chat_id {
        if let Err(error) = deps.doc_host.queue_bot_notice(&home_chat_id, &message) {
            tracing::warn!(target: "nia::bot", ticket = %ticket.id, %error, "reporter: cannot reach main chat for delivery event");
        }
    }
    queue_channel_updates(deps, ticket, &message, "ticket-delivery");
}

/// Whether a delivery event needs the Bot's attention rather than a plain
/// progress note.
fn delivery_anomaly(kind: &str) -> bool {
    matches!(kind, "conflict" | "ci_failed" | "review_changes_requested" | "pr_closed")
}

fn compose_delivery_message(
    ticket: &nia_proto::bot::Ticket,
    event: &nia_bot::delivery::DeliveryEvent,
    action: &str,
) -> String {
    let label = if delivery_anomaly(&event.kind) { "[Issue 异常]" } else { "[Issue 交付]" };
    let mut out = format!("{label} {} · {}\n", ticket.id, ticket.title);
    let pull_request = event
        .pull_request
        .as_deref()
        .or_else(|| ticket.result.as_ref().and_then(|result| result.pull_request.as_deref()));
    match pull_request {
        Some(pr) => out.push_str(&format!("PR {pr}：{}\n", event.summary.trim())),
        None => out.push_str(&format!("{}\n", event.summary.trim())),
    }
    if !action.trim().is_empty() {
        out.push_str(&format!("{}\n", action.trim().trim_end_matches('。')));
    }
    if let Some(chat) = ticket.worker_chat_id.as_deref() {
        out.push_str(&format!("worker 会话 `{chat}`；"));
    }
    out.push_str(&format!("完整证据见 Issue：bot_ticket_get {}", ticket.id));
    out
}


/// Display a result without starting another model turn or touching the board.
pub fn report_task(deps: &BotDeps, task: &nia_proto::bot::BotTask) {
    let cloned = deps.clone();
    tokio::spawn(async move { flush_task_notices(&cloned).await; });
    queue_task_channel_updates(deps, &task.bot_id, task, &compose_task_message(task));
}

pub(super) async fn flush_task_notices(deps: &BotDeps) {
    let store = deps.bot.store();
    let Ok(notices) = store.due_task_notices() else { return; };
    for (task, chat_id) in notices {
        let delivered = match deps.workspace.chat(&chat_id) {
            Ok(None) => Ok(()),
            Ok(Some(chat)) if chat.device_id == deps.workspace.device_id() => {
                let message_id = format!("bot-task-result-{}-{}", task.bot_id, task.id);
                deps.doc_host.append_bot_delivery_notice(
                    &chat_id, &message_id, &compose_task_message(&task),
                ).await
            }
            Ok(Some(_)) => Ok(()),
            Err(error) => Err(error.into()),
        };
        if let Err(error) = &delivered {
            tracing::warn!(target: "nia::bot", task = %task.id, %error, "reporter: task notice will retry");
        }
        if let Err(error) = store.finish_task_notice(&task.id, delivered.is_err()) {
            tracing::warn!(target: "nia::bot", task = %task.id, %error, "reporter: cannot settle task notice");
        }
    }
}

fn queue_task_channel_updates(
    deps: &BotDeps,
    bot_id: &str,
    task: &nia_proto::bot::BotTask,
    message: &str,
) {
    let store = deps.bot.store();
    let kind = if task.status == nia_proto::bot::BotTaskStatus::Done {
        "task-update"
    } else {
        "task-failure"
    };
    if let Ok(bindings) = store.channel_bindings(bot_id) {
        for binding in bindings.into_iter().filter(|binding| {
            if !binding.enabled {
                return false;
            }
            // Completion of a background task is a result, not progress:
            // it follows the delivery preference for both outcomes.
            match kind {
                "task-update" | "task-failure" => binding.notify_delivery,
                _ => binding.notify_delivery,
            }
        }) {
            let outbound = nia_bot::OutboundMessage {
                binding_id: binding.id.clone(),
                channel: binding.channel,
                target: nia_bot::ReplyTarget {
                    conversation_id: binding.conversation_id,
                    message_id: None,
                    thread_id: None,
                    topic_id: None,
                },
                text: message.to_owned(),
                attachments: Vec::new(),
                content: None,
                kind: kind.into(),
                idempotency_key: format!(
                    "{kind}:{}:{}:{}",
                    binding.id,
                    task.id,
                    task.updated_at.timestamp()
                ),
            };
            let trace = format!("task-{}", task.id);
            if let Err(error) = store.enqueue_traced_outbox(&outbound, Some(&trace), None) {
                tracing::warn!(target: "nia::bot", task = %task.id, %error, "reporter: cannot enqueue Channel task update");
            }
        }
    }
}

fn compose_task_message(task: &nia_proto::bot::BotTask) -> String {
    let status = match task.status {
        nia_proto::bot::BotTaskStatus::Done => "已完成",
        nia_proto::bot::BotTaskStatus::Failed => "失败",
        nia_proto::bot::BotTaskStatus::Cancelled => "已取消",
        nia_proto::bot::BotTaskStatus::Running => "仍在运行",
    };
    let conclusion = match task.status {
        nia_proto::bot::BotTaskStatus::Failed | nia_proto::bot::BotTaskStatus::Cancelled => {
            task.error.as_deref().or(task.result.as_deref())
        }
        _ => task.result.as_deref().or(task.error.as_deref()),
    }
    .map(str::trim)
    .filter(|text| !text.is_empty());
    let brief = match conclusion.map(brief_summary) {
        Some(brief) if !brief.is_empty() => brief,
        _ => "后台任务没有留下结论，去它的会话里看".into(),
    };
    let mut message = format!(
        "[后台任务回报] {} · {}\n后台任务{status}。\n简述：{brief}\n完整结果见：bot_task_get {}",
        task.id, task.title, task.id
    );
    if status == "已完成"
        && brief.contains("需要人")
    {
        message.push_str("\n注意：后台任务在结果里写了「需要人」，请转告用户并说明要做什么。");
    }
    message
}

fn queue_channel_updates(deps: &BotDeps, ticket: &nia_proto::bot::Ticket, message: &str, kind: &str) {
    queue_channel_updates_inner(deps, ticket, message, kind, None);
}

fn queue_channel_updates_inner(
    deps: &BotDeps,
    ticket: &nia_proto::bot::Ticket,
    message: &str,
    kind: &str,
    report: Option<&ReportPolicy>,
) {
    queue_channel_updates_to(deps.bot.store(), ticket, message, kind, report);
}

fn queue_channel_updates_to(
    store: &nia_bot::BotStore,
    ticket: &nia_proto::bot::Ticket,
    message: &str,
    kind: &str,
    report: Option<&ReportPolicy>,
) {
    // A delivery-failure notice is local diagnostics, never a Channel message:
    // sending it through the Channel would create another failure notice for
    // every attempt the broken Channel rejects.
    if super::outbox::is_delivery_failure_notice(kind, message) {
        return;
    }
    let allowed = |binding: &nia_bot::ChannelBinding| {
        if !binding.enabled {
            return false;
        }
        match kind {
            "ticket-update" | "ticket-progress" => {
                binding.notify_progress && report.is_none_or(|r| r.notify_progress)
            }
            "ticket-waiting" => true,
            _ => binding.notify_delivery && report.is_none_or(|r| r.notify_delivery),
        }
    };
    // A ticket opened from a Feishu topic answers in that topic only: its
    // worker is bound one-to-one to the topic, so other bindings of the Bot
    // do not get a copy.
    if let Ok(Some(topic)) = store.topic_binding_for_ticket(&ticket.id) {
        let Some(binding) = store.channel_binding(&topic.binding_id).ok().flatten() else {
            return;
        };
        if !allowed(&binding) {
            return;
        }
        let thread_id = topic
            .root_id
            .clone()
            .filter(|id| !id.trim().is_empty())
            .unwrap_or_else(|| topic.origin_message_id.clone());
        let outbound = nia_bot::OutboundMessage {
            binding_id: binding.id.clone(),
            channel: binding.channel,
            target: nia_bot::ReplyTarget {
                conversation_id: topic.conversation_id.clone(),
                message_id: Some(topic.origin_message_id.clone()),
                thread_id: Some(thread_id),
                topic_id: topic.topic_id.clone(),
            },
            text: message.to_owned(),
            attachments: Vec::new(),
            content: waiting_content(ticket, message, kind),
            kind: kind.into(),
            idempotency_key: format!(
                "{kind}:{}:{}:{}:topic",
                binding.id,
                ticket.id,
                ticket.updated_at.timestamp()
            ),
        };
        let trace = super::dispatch::ticket_trace(store, &ticket.id);
        if let Err(error) = store.enqueue_traced_outbox(&outbound, Some(&trace), Some(&ticket.id)) {
            tracing::warn!(target: "nia::bot", ticket = %ticket.id, %error, "reporter: cannot enqueue topic update");
        }
        return;
    }
    // Channel notifications are durable and idempotent.  The desktop Bot
    // chat remains the source of truth, while every bound Channel receives
    // the same concise update through the Outbox.
    if let Ok(bindings) = store.channel_bindings(&ticket.bot_id) {
        for binding in bindings.into_iter().filter(|binding| allowed(binding)) {
            // Direct bindings have no configured chat id; their target is the
            // latest inbound DM conversation recorded on the reply route.
            // Without one, skip instead of enqueueing an empty `--chat-id`
            // that the Channel rejects and retries five times.
            let Some(target) = store.channel_delivery_target(&binding).ok().flatten() else {
                tracing::debug!(
                    target: "nia::bot",
                    ticket = %ticket.id,
                    binding = %binding.id,
                    kind,
                    "reporter: no Channel delivery target yet; notification skipped"
                );
                continue;
            };
            let outbound = nia_bot::OutboundMessage {
                binding_id: binding.id.clone(),
                channel: binding.channel,
                target: nia_bot::ReplyTarget {
                    conversation_id: target,
                    message_id: None,
                    thread_id: None,
                    topic_id: None,
                },
                text: message.to_owned(),
                attachments: Vec::new(),
                content: waiting_content(ticket, message, kind),
                kind: kind.into(),
                idempotency_key: format!("{kind}:{}:{}:{}", binding.id, ticket.id, ticket.updated_at.timestamp()),
            };
            let trace = super::dispatch::ticket_trace(store, &ticket.id);
            if let Err(error) = store.enqueue_traced_outbox(&outbound, Some(&trace), Some(&ticket.id)) {
                tracing::warn!(target: "nia::bot", ticket = %ticket.id, %error, "reporter: cannot enqueue Channel update");
            }
        }
    }
}

fn waiting_content(
    ticket: &nia_proto::bot::Ticket,
    message: &str,
    kind: &str,
) -> Option<nia_bot::OutboundContent> {
    if kind != "ticket-waiting" {
        return None;
    }
    ticket
        .need
        .as_ref()
        .filter(|need| !need.options.is_empty())
        .map(|need| nia_bot::OutboundContent {
            markdown: None,
            card: Some(nia_bot::OutboundCard {
                title: format!("{} · {}", ticket.id, ticket.title),
                body: message.to_owned(),
                choices: need
                    .options
                    .iter()
                    .enumerate()
                    .map(|(index, option)| nia_bot::OutboundChoice {
                        id: format!("{}-{index}", ticket.id),
                        label: option.clone(),
                        value: serde_json::json!({
                            "action": "answer",
                            "ticketId": ticket.id,
                            "version": ticket.updated_at.timestamp(),
                            "answer": option,
                            "idempotencyKey": format!("answer:{}:{}:{}", ticket.id, ticket.updated_at.timestamp(), index),
                        }),
                    })
                    .collect(),
            }),
        })
}

/// The deterministic report event kinds of phase 2.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReportKind {
    NeedsUser,
    ReviewReady,
    Progress,
    Completed,
    Failed,
}

impl ReportKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ReportKind::NeedsUser => "needs_user",
            ReportKind::ReviewReady => "review_ready",
            ReportKind::Progress => "progress",
            ReportKind::Completed => "completed",
            ReportKind::Failed => "failed",
        }
    }
}

fn stable_hash(text: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

/// Report a real projected transition. Idempotent per `(ticket, kind, key)`;
/// a duplicate projection does not wake the main chat or re-enqueue channels.
pub fn report_transition(
    deps: &BotDeps,
    previous: &Ticket,
    ticket: &Ticket,
    view: &TicketView,
    seq: Option<u64>,
) -> bool {
    let store = deps.bot.store();
    if super::verified::enabled(ticket) {
        if let Some(need) = ticket.need.as_ref() {
            let _ = store.queue_verified_need_notice(ticket, need);
        }
        return false;
    }
    let Ok(Some(bot)) = store.bot(&ticket.bot_id) else {
        return false;
    };
    let policy = bot.policy.report_policy.clone();
    let need = ticket.need.as_ref();
    let (kind, event_key) = if ticket.status == TicketStatus::Done
        && previous.status != TicketStatus::Done
    {
        (ReportKind::Completed, format!("rev:{}", ticket.result_revision))
    } else if ticket.status == TicketStatus::Waiting {
        let new_gate = previous.status != TicketStatus::Waiting
            || previous.need.as_ref() != need;
        if !new_gate {
            return false;
        }
        match need {
            Some(need) if need.source == NeedSource::Delivery => (
                ReportKind::ReviewReady,
                format!("rev:{}:delivery", ticket.result_revision),
            ),
            Some(need) => (
                ReportKind::NeedsUser,
                format!(
                    "need:{}:{}:{:016x}",
                    need.kind.as_str(),
                    need.source.as_str(),
                    stable_hash(&need.note)
                ),
            ),
            None => return false,
        }
    } else if ticket.status == TicketStatus::Running && previous.status != TicketStatus::Running {
        (
            ReportKind::Progress,
            format!(
                "progress:rev{}:seq{}",
                ticket.result_revision,
                seq.unwrap_or(ticket.last_seq)
            ),
        )
    } else {
        return false;
    };
    let now = chrono::Utc::now();
    if kind == ReportKind::Progress
        && policy.progress_quiet_ms > 0
        && let Ok(Some(last)) = store.last_report_at(&ticket.id, "progress")
        && now.signed_duration_since(last).num_milliseconds() < policy.progress_quiet_ms as i64
    {
        // Within the per-ticket quiet window: the board already reflects the
        // change; do not claim or wake anyone until the quiet period ends.
        return false;
    }
    let Ok(claimed) = store.claim_report(&ticket.id, kind.as_str(), &event_key) else {
        return false;
    };
    if !claimed {
        return false;
    }
    let worker_chat_id = ticket.worker_chat_id.as_deref().unwrap_or_default();
    let message = match kind {
        ReportKind::NeedsUser => {
            let note = need.map(|need| need.note.trim()).unwrap_or("");
            format!(
                "[工单等待] {} · {}\nworker 会话 `{worker_chat_id}` 需要你处理。\n原因：{note}\n请在 Bot 主会话中回答，或使用工单操作继续。",
                ticket.id, ticket.title,
            )
        }
        ReportKind::Completed => compose_message(
            &ticket.id,
            &ticket.title,
            true,
            worker_chat_id,
            ticket.result.as_ref(),
            None,
        ),
        ReportKind::ReviewReady => compose_message(
            &ticket.id,
            &ticket.title,
            false,
            worker_chat_id,
            ticket.result.as_ref(),
            None,
        ),
        ReportKind::Progress => {
            let step = view
                .worker
                .as_ref()
                .and_then(|worker| worker.current_step.as_deref())
                .unwrap_or("worker 开始新一轮执行");
            format!(
                "[工单进展] {} · {}\nworker 会话 `{worker_chat_id}` 正在执行：{step}",
                ticket.id, ticket.title
            )
        }
        ReportKind::Failed => String::new(),
    };
    let wake = match kind {
        ReportKind::Completed | ReportKind::ReviewReady => policy.wake_on_done,
        ReportKind::NeedsUser => policy.wake_on_waiting,
        ReportKind::Progress => !policy.silent_progress,
        ReportKind::Failed => policy.wake_on_failure,
    };
    if wake && !message.is_empty() {
        if let Some(home_chat_id) = bot.home_chat_id.clone() {
            if let Err(error) = deps.doc_host.queue_bot_notice(&home_chat_id, &message) {
                tracing::warn!(target: "nia::bot", ticket = %ticket.id, %error, "reporter: cannot reach main chat");
            }
            if matches!(kind, ReportKind::Completed | ReportKind::ReviewReady) {
                share_report_images(deps, ticket, worker_chat_id, &home_chat_id, None);
            }
        }
    }
    // Channel policy: actionable waits and terminal results follow
    // notify_delivery; ordinary progress only when explicitly enabled.
    let channel_kind = match kind {
        ReportKind::NeedsUser => Some("ticket-waiting"),
        ReportKind::Completed | ReportKind::ReviewReady => Some("ticket-result"),
        ReportKind::Progress if !policy.silent_progress && policy.notify_progress => {
            Some("ticket-update")
        }
        _ => None,
    };
    if let Some(channel_kind) = channel_kind {
        queue_channel_updates_inner(deps, ticket, &message, channel_kind, Some(&policy));
    }
    true
}

/// At most this many screenshots ride one report; the ticket and worker
/// chat keep the full set.
const MAX_REPORT_IMAGES: usize = 6;

fn is_raster_path(path: &str) -> bool {
    let Some(ext) = std::path::Path::new(path).extension().and_then(|ext| ext.to_str()) else {
        return false;
    };
    matches!(ext.to_ascii_lowercase().as_str(), "png" | "jpg" | "jpeg" | "webp" | "gif")
}

fn is_absolute_file_path(path: &str) -> bool {
    if path.starts_with('/') {
        return true;
    }
    let bytes = path.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'/' | b'\\')
}

/// Image paths a report text mentions: markdown targets `![alt](path)` and
/// bare absolute paths ending in a raster extension.
fn image_paths_in(text: &str) -> Vec<String> {
    let mut paths = Vec::new();
    let mut push = |candidate: &str| {
        let candidate = candidate.trim().trim_matches(|c| matches!(c, '"' | '\'' | '<' | '>'));
        let candidate = candidate.strip_prefix("file://").unwrap_or(candidate);
        if candidate.len() > 4
            && is_absolute_file_path(candidate)
            && is_raster_path(candidate)
            && !paths.iter().any(|existing: &String| existing == candidate)
        {
            paths.push(candidate.to_owned());
        }
    };
    let mut rest = text;
    while let Some(at) = rest.find("](") {
        let after = &rest[at + 2..];
        let Some(end) = after.find(')') else { break; };
        let raw = after[..end].trim();
        let target = match raw.split_once(char::is_whitespace) {
            Some((head, tail)) if tail.trim_start().starts_with(['"', '\'']) => head,
            _ => raw,
        };
        push(target);
        rest = &after[end + 1..];
    }
    for token in text.split(|c: char| {
        c.is_whitespace()
            || matches!(c, '(' | ')' | '[' | ']' | '{' | '}' | '<' | '>' | '"' | '\'' | '`' | '|' | ',')
    }) {
        let token = token.trim_end_matches([';', ':', '.', '!', '?', '。', '，', '、', '；', '：']);
        push(token);
    }
    paths
}

/// Where a worker report points at images: the image parts of its chat doc
/// and the paths in its result summary/artifacts (or raw text).
fn report_image_candidates(
    deps: &BotDeps,
    ticket: &Ticket,
    worker_chat_id: &str,
    raw: Option<&str>,
) -> Vec<String> {
    let mut out = Vec::new();
    if !worker_chat_id.is_empty()
        && let Ok(handle) = deps.doc_host.open(worker_chat_id)
        && let Ok(entries) = handle.doc().read_entries_shared()
    {
        let mut from_chat = Vec::new();
        for entry in entries.iter().rev() {
            for part in entry.parts.iter().rev() {
                if let MessagePart::Image { path, .. } = part {
                    from_chat.push(path.clone());
                }
            }
        }
        from_chat.reverse();
        out.extend(from_chat);
    }
    if let Some(result) = ticket.result.as_ref() {
        out.extend(image_paths_in(&result.summary));
        for artifact in &result.artifacts {
            out.extend(image_paths_in(artifact));
        }
    }
    if let Some(raw) = raw {
        out.extend(image_paths_in(raw));
    }
    let mut seen = HashSet::new();
    out.into_iter().filter(|path| seen.insert(path.clone())).collect()
}

/// Copy the images a worker report mentions into this host's uploads dir and
/// post them into the Bot main chat as an assistant entry with real image
/// parts, so the person sees the screenshots on any device instead of having
/// to open a bare path.
fn share_report_images(
    deps: &BotDeps,
    ticket: &Ticket,
    worker_chat_id: &str,
    home_chat_id: &str,
    raw: Option<&str>,
) {
    let Some(uploads) = deps.doc_host.uploads() else { return; };
    let mut images: Vec<crate::uploads::ImportedImage> = Vec::new();
    let mut seen = HashSet::new();
    for path in report_image_candidates(deps, ticket, worker_chat_id, raw) {
        if images.len() >= MAX_REPORT_IMAGES {
            break;
        }
        let local = uploads.localize(&path).unwrap_or(path);
        let file = std::path::Path::new(&local);
        let Ok(metadata) = std::fs::metadata(file) else { continue; };
        if !metadata.is_file() || metadata.len() == 0 || metadata.len() > nia_proto::IMAGE_MAX_BYTES as u64 {
            continue;
        }
        let Ok(bytes) = std::fs::read(file) else { continue; };
        let digest = format!("{:x}", Sha256::digest(&bytes));
        let id = format!("bot-report-{}", &digest[..16]);
        if !seen.insert(id.clone()) {
            continue;
        }
        let name = file
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("image")
            .to_owned();
        match uploads.store_shown_image(&id, &name, &bytes) {
            Ok(image) => images.push(image),
            Err(error) => {
                tracing::debug!(target: "nia::bot", ticket = %ticket.id, %local, %error, "reporter: image not shared");
            }
        }
    }
    if images.is_empty() {
        return;
    }
    let signature = images.iter().map(|image| image.path.as_str()).collect::<Vec<_>>().join("\n");
    let message_id = format!("bot-report-images-{}-{:016x}", ticket.id, stable_hash(&signature));
    let text = format!("{} · {}：worker 汇报里的截图", ticket.id, ticket.title);
    let refs: Vec<(&str, &str, &str)> = images
        .iter()
        .map(|image| (image.path.as_str(), image.name.as_str(), image.mime_type.as_str()))
        .collect();
    if let Err(error) = deps.doc_host.append_bot_images_if(home_chat_id, &message_id, &text, &refs) {
        tracing::warn!(target: "nia::bot", ticket = %ticket.id, %error, "reporter: cannot post report images");
    }
}

/// Build the short main-chat / Channel notice: status + one or two
/// sentences. The full conclusion lives on the ticket, reachable with
/// `bot_ticket_get`, never in this wake message.
fn compose_message(
    ticket_id: &str,
    title: &str,
    done: bool,
    worker_chat_id: &str,
    result: Option<&TicketResult>,
    raw: Option<&str>,
) -> String {
    let status = if done { "已完成" } else { "已结束" };
    let conclusion = result
        .map(|result| result.summary.trim())
        .filter(|text| !text.is_empty())
        .or_else(|| raw.map(str::trim).filter(|text| !text.is_empty()));
    let brief = match conclusion.map(brief_summary) {
        Some(brief) if !brief.is_empty() => brief,
        _ => "worker 没有留下结论，去它的会话或 Issue 里看".into(),
    };
    format!(
        "{TICKET_NOTICE_RECEIPT} {ticket_id} · {title}\nworker 会话 `{worker_chat_id}` {status}。\n简述：{brief}\nIssue 有新的回执，请主动查看：bot_ticket_get {ticket_id}"
    )
}

fn queue_verified_decision(store: &nia_bot::BotStore, ticket: &Ticket, need: &Need) {
    if let Err(error) = store.queue_verified_need_notice(ticket, need) {
        tracing::warn!(target: "nia::bot", ticket = %ticket.id, %error, "reporter: cannot queue verified needing decision");
    }
}

/// Drain the verified-delivery notices. The local home chat gets an
/// assistant entry, never a model turn. A legacy topic bound to the ticket
/// may get the same concise summary only when its origin was an exact DM
/// from a still-authorized person; group and bystander traffic gets nothing.
pub async fn flush_verified_notices(deps: &BotDeps) {
    let store = deps.bot.store();
    let Ok(notices) = store.due_verified_notices() else { return; };
    for notice in notices {
        let id = notice.id;
        if let Some(chat_id) = notice.chat_id.as_deref() {
            let message = notice.message.clone();
            let current = || {
                store.current_verified_notice(id).ok().flatten()
                    .is_some_and(|now| now.message == message)
            };
            let message_id = format!("bot-verified-notice-{id}");
            match deps.doc_host.append_bot_delivery_notice_if(&chat_id, &message_id, &notice.message, current).await {
                Ok(true) => {}
                Ok(false) => continue,
                Err(error) => {
                    tracing::debug!(target: "nia::bot", %chat_id, %error, "verified notice pending");
                    continue;
                }
            }
        }
        if !notice.channel_message.is_empty()
            && let Some((binding, target)) = verified_dm_target(store, &notice)
            && store.current_verified_notice(id).ok().flatten().is_some()
        {
            let outbound = nia_bot::OutboundMessage {
                binding_id: binding.id,
                channel: binding.channel,
                target,
                text: notice.channel_message,
                attachments: Vec::new(),
                content: None,
                kind: "verified-delivery".into(),
                idempotency_key: format!("verified-delivery:{id}:{}", notice.notice_key),
            };
            let trace = super::dispatch::ticket_trace(store, &notice.ticket_id);
            if let Err(error) = store.enqueue_traced_outbox(&outbound, Some(&trace), Some(&notice.ticket_id)) {
                tracing::warn!(target: "nia::bot", ticket = %notice.ticket_id, %error, "reporter: cannot enqueue verified notice");
                continue;
            }
        }
        let _ = store.settle_verified_notice(id);
    }
}

fn verified_dm_target(
    store: &nia_bot::BotStore,
    notice: &nia_bot::store::VerifiedNotice,
) -> Option<(nia_bot::ChannelBinding, nia_bot::ReplyTarget)> {
    let allowed = |binding: &nia_bot::ChannelBinding, sender: &str| {
        binding.enabled && binding.notify_delivery
            && (binding.allowed_users.is_empty() || binding.allowed_users.iter().any(|id| id == sender))
    };
    if let Some(turn) = store.legacy_verified_dm_origin(&notice.bot_id, &notice.ticket_id).ok().flatten()
        && let Some(binding) = store.channel_binding(&turn.binding_id).ok().flatten()
        && allowed(&binding, &turn.sender_id)
    {
        return Some((binding, nia_bot::ReplyTarget {
            conversation_id: turn.conversation_id,
            message_id: Some(turn.external_message_id),
            thread_id: None,
            topic_id: None,
        }));
    }
    let intake = store.verified_notice_intake(&notice.ticket_id).ok().flatten()?;
    let nia_bot::intake::Origin::Feishu(event) = intake.origin else { return None; };
    if intake.bot_id != notice.bot_id || !event.direct { return None; }
    let binding = store.channel_binding(&event.binding_id).ok().flatten()?;
    if binding.bot_id != notice.bot_id || !binding.admits(&event) || !allowed(&binding, &event.sender.id) {
        return None;
    }
    Some((binding, nia_bot::ReplyTarget {
        conversation_id: event.reply_target.conversation_id,
        message_id: event.reply_target.message_id,
        thread_id: None,
        topic_id: None,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merge_gate_suppresses_duplicates_inside_the_window() {
        let mut state = HashMap::new();
        let start = Instant::now();
        assert!(merge_gate_at(&mut state, start, "done:tk-1", 800));
        assert!(!merge_gate_at(&mut state, start + Duration::from_millis(200), "done:tk-1", 800));
        assert!(merge_gate_at(&mut state, start + Duration::from_millis(900), "done:tk-1", 800));
        // 不同 Issue 互不影响；窗口为 0 从不合并。
        assert!(merge_gate_at(&mut state, start + Duration::from_millis(900), "done:tk-2", 0));
        assert!(merge_gate_at(&mut state, start + Duration::from_millis(900), "done:tk-2", 0));
    }

    #[test]
    fn report_policy_defaults_and_wire_names() {
        let policy = nia_proto::bot::ReportPolicy::default();
        assert!(policy.silent_progress && policy.wake_on_done && policy.wake_on_failure
            && policy.wake_on_waiting && policy.merge_window_ms == 800);
        let json = serde_json::to_value(&policy).unwrap();
        assert_eq!(json["silentProgress"], true);
        let parsed: nia_proto::bot::ReportPolicy = serde_json::from_value(serde_json::json!({"wakeOnDone": false})).unwrap();
        assert!(!parsed.wake_on_done);
        assert!(parsed.silent_progress);
    }

    #[test]
    fn a_structured_result_is_condensed_to_status_and_a_brief() {
        let long_summary = format!(
            "改完了，测试全部通过。已推到分支。{}",
            "补充细节：".repeat(200)
        );
        let result = TicketResult {
            summary: long_summary,
            changed_files: vec!["crates/engine/src/bot/reporter.rs".into()],
            branch: Some("nia/NIA-12".into()),
            checks: vec!["cargo test: passed".into()],
            commands: vec!["cargo test -p nia-engine".into()],
            ..Default::default()
        };
        let message = compose_message(
            "NIA-12",
            "规范回报格式",
            true,
            "chat_worker_1",
            Some(&result),
            None,
        );
        assert!(message.contains("[Issue 回报] NIA-12 · 规范回报格式"), "{message}");
        assert!(message.contains("worker 会话 `chat_worker_1` 已完成。"), "{message}");
        assert!(message.contains("简述：改完了，测试全部通过。"), "{message}");
        assert!(message.contains("bot_ticket_get NIA-12"), "{message}");
        // The real conclusion, evidence lists and commands stay on the ticket.
        assert!(!message.contains("补充细节"), "{message}");
        assert!(!message.contains("改了："), "{message}");
        assert!(!message.contains("分支："), "{message}");
        assert!(!message.contains("通过："), "{message}");
        assert!(!message.contains("跑了："), "{message}");
        assert!(
            message.chars().count() < 400,
            "notice must stay short: {} chars",
            message.chars().count()
        );
    }

    #[test]
    fn a_raw_result_falls_back_when_there_is_no_structured_one() {
        let raw = format!("worker 原始结论。测试全绿。{}", "补充细节".repeat(500));
        let message = compose_message(
            "NIA-12",
            "规范回报格式",
            false,
            "chat_worker_1",
            None,
            Some(&raw),
        );
        assert!(message.contains("已结束。"), "{message}");
        assert!(message.contains("简述：worker 原始结论。"), "{message}");
        assert!(message.contains("bot_ticket_get NIA-12"), "{message}");
        assert!(!message.contains("补充细节"), "raw text was not condensed: {message}");
        assert!(message.chars().count() < 400, "{message}");
        // An empty structured result still falls back to the raw text.
        let empty = TicketResult::default();
        let fallback = compose_message(
            "NIA-12",
            "规范回报格式",
            true,
            "chat_worker_1",
            Some(&empty),
            Some("原始结论"),
        );
        assert!(fallback.contains("原始结论"), "{fallback}");
    }

    #[test]
    fn no_result_at_all_points_at_the_worker_chat_and_ticket() {
        let message = compose_message(
            "NIA-12",
            "规范回报格式",
            true,
            "chat_worker_1",
            None,
            Some("   "),
        );
        assert!(message.contains("worker 没有留下结论"), "{message}");
        assert!(message.contains("`chat_worker_1`"), "{message}");
        assert!(message.contains("bot_ticket_get NIA-12"), "{message}");
    }

    #[test]
    fn a_delivery_event_wakes_the_bot_with_the_reason_and_what_was_done() {
        let store = nia_bot::BotStore::open_in_memory().unwrap();
        let ticket = store
            .create_ticket(&nia_bot::NewTicket {
                bot_id: "bot_1".into(),
                title: "修复导出".into(),
                branch_slug: String::new(),
                brief: String::new(),
                done_means: String::new(),
                request: String::new(),
                project: nia_proto::bot::ProjectBinding {
                    space_id: "s".into(),
                    alias: "repo".into(),
                    base_branch: "main".into(),
                    checkout: nia_proto::bot::CheckoutMode::Worktree,
                    instructions: String::new(),
                },
                requester: None,
                completion_policy: Default::default(),
            })
            .unwrap();
        store.set_ticket_dispatch(&ticket.id, "chat_worker_1", None, 0).unwrap();
        store
            .record_result(
                &ticket.id,
                &TicketResult {
                    pull_request: Some("https://example/pr/1".into()),
                    ..Default::default()
                },
                "worker",
            )
            .unwrap();
        let mut ticket = store.ticket(&ticket.id).unwrap().unwrap();
        let event = nia_bot::delivery::DeliveryEvent {
            event_id: "e1".into(),
            ticket_id: ticket.id.clone(),
            kind: "conflict".into(),
            summary: "PR 存在合并冲突".into(),
            pull_request: Some("https://example/pr/1".into()),
            source: None,
            received_at: chrono::Utc::now(),
        };
        let message = compose_delivery_message(&ticket, &event, "已自动在同一 worker 会话续作修复（第 1 次）");
        assert!(message.starts_with("[Issue 异常] NIA-1 · 修复导出"), "{message}");
        assert!(message.contains("PR https://example/pr/1：PR 存在合并冲突"), "{message}");
        assert!(message.contains("已自动在同一 worker 会话续作修复"), "{message}");
        assert!(message.contains("`chat_worker_1`"), "{message}");
        assert!(message.contains("bot_ticket_get NIA-1"), "{message}");

        let merged = nia_bot::delivery::DeliveryEvent { kind: "pr_merged".into(), summary: "PR 已合并".into(), ..event };
        let notice = compose_delivery_message(&ticket, &merged, "已记录交付状态");
        assert!(notice.starts_with("[Issue 交付]"), "{notice}");

        // A closed ticket still gets a wake: that is exactly the PR that
        // conflicted after the ticket was already marked done.
        ticket.status = nia_proto::bot::TicketStatus::Done;
        let closed = compose_delivery_message(&ticket, &merged, "");
        assert!(closed.contains("bot_ticket_get NIA-1"), "{closed}");
    }

    #[test]
    fn a_background_task_notice_stays_short_and_points_at_the_full_result() {
        let task = nia_proto::bot::BotTask {
            id: "bg-7".into(),
            bot_id: "bot_1".into(),
            number: 7,
            title: "查一下竞品定价".into(),
            prompt: "research".into(),
            request: "帮我查一下".into(),
            project: None,
            status: nia_proto::bot::BotTaskStatus::Done,
            chat_id: Some("chat_task".into()),
            result: Some(format!("查到了。共三档。{}", "补充细节".repeat(200))),
            error: None,
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
            finished_at: Some(chrono::Utc::now()),
        };
        let message = compose_task_message(&task);
        assert!(message.contains("[后台任务回报] bg-7 · 查一下竞品定价"), "{message}");
        assert!(message.contains("后台任务已完成。"), "{message}");
        assert!(message.contains("简述：查到了。共三档。"), "{message}");
        assert!(message.contains("bot_task_get bg-7"), "{message}");
        assert!(!message.contains("补充细节"), "{message}");
        assert!(message.chars().count() < 400, "{message}");
        let failed = nia_proto::bot::BotTask {
            status: nia_proto::bot::BotTaskStatus::Failed,
            error: Some("需要人：没有登录态".into()),
            ..task.clone()
        };
        let message = compose_task_message(&failed);
        assert!(message.contains("后台任务失败。"), "{message}");
        assert!(message.contains("需要人：没有登录态"), "{message}");
    }

    #[test]
    fn ticket_notices_are_marked_as_status_reminders() {
        let result = compose_message("NIA-12", "标题", true, "chat_worker_1", None, Some("done"));
        let head = nia_proto::bot::ticket_notice_head(&result).unwrap();
        assert_eq!(head.kind, nia_proto::bot::TicketNoticeKind::Receipt);
        assert_eq!(head.ticket_id, "NIA-12");
        assert_eq!(head.title, "标题");
        assert!(result.contains("请主动查看：bot_ticket_get NIA-12"), "{result}");
        for (prefix, kind) in [
            (TICKET_NOTICE_RECEIPT, nia_proto::bot::TicketNoticeKind::Receipt),
            (TICKET_NOTICE_PROGRESS, nia_proto::bot::TicketNoticeKind::Progress),
            (TICKET_NOTICE_WAITING, nia_proto::bot::TicketNoticeKind::Waiting),
            (TICKET_NOTICE_BLOCKED, nia_proto::bot::TicketNoticeKind::Blocked),
            (TICKET_NOTICE_FAILURE, nia_proto::bot::TicketNoticeKind::Failure),
        ] {
            let sample = format!("{prefix} NIA-9 · 标题\n请主动查看 Issue：bot_ticket_get NIA-9");
            assert_eq!(nia_proto::bot::ticket_notice_head(&sample).unwrap().kind, kind);
        }
    }

    #[test]
    fn brief_summary_keeps_at_most_two_short_sentences() {
        let text = "第一句完成。第二句补充。第三句很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长";
        let brief = brief_summary(text);
        assert_eq!(brief, "第一句完成。第二句补充。");
        let long = "很长".repeat(200);
        let cut = brief_summary(&long);
        assert!(cut.chars().count() <= MAX_REPORT_SUMMARY_CHARS, "{cut}");
        assert!(cut.ends_with('…'), "{cut}");
    }

    fn channel_binding(id: &str, conversation_id: &str) -> nia_bot::ChannelBinding {
        let now = chrono::Utc::now();
        nia_bot::ChannelBinding {
            id: id.into(),
            bot_id: "bot-1".into(),
            channel: nia_bot::ChannelKind::Feishu,
            tenant_id: String::new(),
            conversation_id: conversation_id.into(),
            app_id: None,
            app_secret: None,
            credentials_configured: false,
            mode: nia_bot::ChannelMode::Mention,
            enabled: true,
            allowed_users: Vec::new(),
            admin_users: Vec::new(),
            default_project: None,
            default_branch: None,
            notify_progress: true,
            notify_delivery: true,
            created_at: now,
            updated_at: now,
        }
    }

    fn ticket(store: &nia_bot::BotStore, bot_id: &str) -> nia_proto::bot::Ticket {
        store
            .create_ticket(&nia_bot::NewTicket {
                bot_id: bot_id.into(),
                title: "修通知目标".into(),
                branch_slug: "fix-notify-target".into(),
                brief: String::new(),
                done_means: String::new(),
                request: String::new(),
                project: nia_proto::ProjectBinding {
                    space_id: "space-1".into(),
                    alias: "repo".into(),
                    base_branch: "main".into(),
                    checkout: Default::default(),
                    instructions: String::new(),
                },
                requester: None,
                completion_policy: Default::default(),
            })
            .unwrap()
    }

    #[test]
    fn notifications_use_the_configured_group_chat_id() {
        let store = nia_bot::BotStore::open_in_memory().unwrap();
        store.upsert_channel_binding(&channel_binding("feishu-group", "oc_group")).unwrap();
        let ticket = ticket(&store, "bot-1");
        queue_channel_updates_to(&store, &ticket, "[Issue 进展] x", "ticket-progress", None);
        let due = store.due_outbox(chrono::Utc::now() + chrono::Duration::seconds(1), 10).unwrap();
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].message.target.conversation_id, "oc_group");
    }

    #[test]
    fn direct_binding_notifications_target_the_latest_inbound_dm_chat() {
        let store = nia_bot::BotStore::open_in_memory().unwrap();
        store.upsert_channel_binding(&channel_binding("feishu-direct", "")).unwrap();
        let ticket = ticket(&store, "bot-1");
        store
            .record_channel_reply_route(&nia_bot::ChannelReplyRoute {
                message_id: "local-1".into(),
                binding_id: "feishu-direct".into(),
                conversation_id: "oc_dm_chat".into(),
                reply_message_id: Some("om_1".into()),
                thread_id: None,
                direct: true,
                created_at: "2026-12-28T01:00:00+00:00".into(),
            })
            .unwrap();
        queue_channel_updates_to(&store, &ticket, "[Issue 等待] x", "ticket-waiting", None);
        let due = store.due_outbox(chrono::Utc::now() + chrono::Duration::seconds(1), 10).unwrap();
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].message.target.conversation_id, "oc_dm_chat");
        assert!(due[0].message.target.thread_id.is_none());
    }

    #[test]
    fn notifications_without_a_target_or_about_failures_are_not_enqueued() {
        let store = nia_bot::BotStore::open_in_memory().unwrap();
        store.upsert_channel_binding(&channel_binding("feishu-direct", "")).unwrap();
        let ticket = ticket(&store, "bot-1");
        // Direct binding with no inbound DM yet: skip instead of sending an
        // empty --chat-id that the Channel rejects.
        queue_channel_updates_to(&store, &ticket, "[Issue 进展] x", "ticket-progress", None);
        assert!(store.due_outbox(chrono::Utc::now() + chrono::Duration::seconds(1), 10).unwrap().is_empty());

        // Even once a target exists, a failure notice (by kind or by prefix)
        // is local diagnostics and must never be enqueued to the Channel.
        store
            .record_channel_reply_route(&nia_bot::ChannelReplyRoute {
                message_id: "local-1".into(),
                binding_id: "feishu-direct".into(),
                conversation_id: "oc_dm_chat".into(),
                reply_message_id: None,
                thread_id: None,
                direct: true,
                created_at: "2026-12-28T01:00:00+00:00".into(),
            })
            .unwrap();
        queue_channel_updates_to(
            &store,
            &ticket,
            "[Channel 投递失败] ticket-progress 已重试 5 次仍未送达",
            super::super::outbox::DELIVERY_FAILURE_KIND,
            None,
        );
        queue_channel_updates_to(&store, &ticket, "[Channel 投递失败] 又一条", "ticket-waiting", None);
        assert!(store.due_outbox(chrono::Utc::now() + chrono::Duration::seconds(1), 10).unwrap().is_empty());
    }

    #[test]
    fn report_image_paths_are_found_in_markdown_and_prose() {
        let text = "看 ![对比](/Users/pz/.nia/workspace/uploads/NIA-76-ready.png)，\
            或 /Users/pz/.nia/workspace/uploads/NIA-76-empty.png. \
            还有 `file:///tmp/shot.jpg` 和 ![带空格](/tmp/Clipboard 10.59.40 AM.png) \
            以及 [链接](/Users/pz/.nia/workspace/uploads/notes.txt) 不算。";
        let paths = image_paths_in(text);
        assert_eq!(paths, vec![
            "/Users/pz/.nia/workspace/uploads/NIA-76-ready.png",
            "/tmp/Clipboard 10.59.40 AM.png",
            "/Users/pz/.nia/workspace/uploads/NIA-76-empty.png",
            "/tmp/shot.jpg",
        ].into_iter().map(String::from).collect::<Vec<_>>());
    }
}
