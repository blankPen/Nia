//! Telling the Bot's main session what happened.
//!
//! A finished worker wakes the Bot once, as a message in its own chat, so the
//! Bot's next turn knows the result and can close or reopen the ticket. The
//! ticket — not the message — stays the record; the message is only a prompt.
//!
//! The home wake stays short. Full evidence remains on the ticket, in
//! the worker conversation and in the channel delivery; the wake carries
//! only the status, a short summary, and the `bot_ticket_get` pointer.

use nia_proto::bot::{Need, NeedSource, ReportPolicy, Ticket, TicketResult, TicketStatus, TicketView};

use crate::bot::BotDeps;

/// How much of the worker's conclusion reaches the Bot main chat. The main
/// chat is told only the status and a sentence or two; the ticket keeps the
/// complete result for `bot_ticket_get`.
pub const MAX_REPORT_SUMMARY_CHARS: usize = 180;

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
    if let Err(error) = deps.doc_host.queue_bot_notice(&home_chat_id, &message) {
        tracing::warn!(target: "nia::bot", %ticket_id, %error, "reporter: cannot reach main chat");
    }
    queue_channel_updates(deps, &ticket, &message, "ticket-update");
}

/// Tell the Bot main chat and every bound Channel that a worker needs a human.
/// Waiting is high priority and therefore bypasses ordinary progress merging.
pub fn report_waiting(deps: &BotDeps, ticket_id: &str, worker_chat_id: &str, need: &Need) {
    let store = deps.bot.store();
    let Ok(Some(ticket)) = store.ticket(ticket_id) else { return; };
    let Ok(Some(bot)) = store.bot(&ticket.bot_id) else { return; };
    let message = format!(
        "[工单等待] {} · {}\nworker 会话 `{worker_chat_id}` 需要你处理。\n原因：{}\n请在 Bot 主会话中回答，或使用工单操作继续。",
        ticket.id, ticket.title, need.note.trim()
    );
    if let Some(home_chat_id) = bot.home_chat_id {
        if let Err(error) = deps.doc_host.queue_bot_notice(&home_chat_id, &message) {
            tracing::warn!(target: "nia::bot", %ticket_id, %error, "reporter: cannot reach main chat for waiting state");
        }
    }
    queue_channel_updates(deps, &ticket, &message, "ticket-waiting");
}

pub fn report_failure(deps: &BotDeps, ticket_id: &str, worker_chat_id: &str, reason: &str) {
    let store = deps.bot.store();
    let Ok(Some(ticket)) = store.ticket(ticket_id) else { return; };
    let Ok(Some(bot)) = store.bot(&ticket.bot_id) else { return; };
    let message = format!(
        "[工单失败] {} · {}\nworker 会话 `{worker_chat_id}` 没有完成。\n原因：{}\nBot 会按重试策略继续推进，超过上限会请求人工处理。",
        ticket.id, ticket.title, reason.trim()
    );
    if let Some(home_chat_id) = bot.home_chat_id {
        let _ = deps.doc_host.queue_bot_notice(&home_chat_id, &message);
    }
    queue_channel_updates(deps, &ticket, &message, "ticket-failure");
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
    let store = deps.bot.store();
    // Channel notifications are durable and idempotent.  The desktop Bot
    // chat remains the source of truth, while every bound Channel receives
    // the same concise update through the Outbox.
    if let Ok(bindings) = store.channel_bindings(&ticket.bot_id) {
        for binding in bindings.into_iter().filter(|binding| {
            if !binding.enabled { return false; }
            match kind {
                "ticket-update" => binding.notify_progress && report.is_none_or(|r| r.notify_progress),
                "ticket-waiting" => true,
                _ => binding.notify_delivery && report.is_none_or(|r| r.notify_delivery),
            }
        }) {
            let content = if kind == "ticket-waiting" {
                ticket.need.as_ref().filter(|need| !need.options.is_empty()).map(|need| nia_bot::OutboundContent {
                    markdown: None,
                    card: Some(nia_bot::OutboundCard {
                        title: format!("{} · {}", ticket.id, ticket.title),
                        body: message.to_owned(),
                        choices: need.options.iter().enumerate().map(|(index, option)| nia_bot::OutboundChoice {
                            id: format!("{}-{index}", ticket.id),
                            label: option.clone(),
                            value: serde_json::json!({
                                "action": "answer",
                                "ticketId": ticket.id,
                                "version": ticket.updated_at.timestamp(),
                                "answer": option,
                                "idempotencyKey": format!("answer:{}:{}:{}", ticket.id, ticket.updated_at.timestamp(), index),
                            }),
                        }).collect(),
                    }),
                })
            } else {
                None
            };
            let outbound = nia_bot::OutboundMessage {
                binding_id: binding.id.clone(),
                channel: binding.channel,
                target: nia_bot::ReplyTarget {
                    conversation_id: binding.conversation_id,
                    message_id: None,
                    thread_id: None,
                },
                text: message.to_owned(),
                attachments: Vec::new(),
                content,
                kind: kind.into(),
                idempotency_key: format!("{kind}:{}:{}:{}", binding.id, ticket.id, ticket.updated_at.timestamp()),
            };
            if let Err(error) = store.enqueue_outbox(&outbound) {
                tracing::warn!(target: "nia::bot", ticket = %ticket.id, %error, "reporter: cannot enqueue Channel update");
            }
        }
    }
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
    let Ok(Some(bot)) = store.bot(&ticket.bot_id) else {
        return false;
    };
    let policy = bot.policy.report.clone();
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
        _ => "worker 没有留下结论，去它的会话或工单里看".into(),
    };
    format!(
        "[工单回报] {ticket_id} · {title}\nworker 会话 `{worker_chat_id}` {status}。\n简述：{brief}\n完整结论见工单：bot_ticket_get {ticket_id}"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert!(message.contains("[工单回报] NIA-12 · 规范回报格式"), "{message}");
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
    fn brief_summary_keeps_at_most_two_short_sentences() {
        let text = "第一句完成。第二句补充。第三句很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长";
        let brief = brief_summary(text);
        assert_eq!(brief, "第一句完成。第二句补充。");
        let long = "很长".repeat(200);
        let cut = brief_summary(&long);
        assert!(cut.chars().count() <= MAX_REPORT_SUMMARY_CHARS, "{cut}");
        assert!(cut.ends_with('…'), "{cut}");
    }
}
