//! Telling the Bot's main session what happened.
//!
//! A finished worker wakes the Bot once, as a message in its own chat, so the
//! Bot's next turn knows the result and can close or reopen the ticket. The
//! ticket — not the message — stays the record; the message is only a prompt.
//!
//! The home wake stays short. Full evidence remains on the ticket, in
//! the worker conversation and in the channel delivery; the wake carries
//! only the status, a short summary, and the `bot_ticket_get` pointer.

use nia_proto::bot::{Need, TicketResult, TicketStatus};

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

/// Tell the Bot main chat (and bound Channels) that a background task ended.
/// The main chat wakes with a short summary and fetches the full result with
/// `bot_task_get`; the background task is not a ticket and never touches the
/// ticket board.
pub fn report_task(deps: &BotDeps, task: &nia_proto::bot::BotTask) {
    let store = deps.bot.store();
    let Ok(Some(bot)) = store.bot(&task.bot_id) else {
        return;
    };
    let message = compose_task_message(task);
    if let Some(home_chat_id) = bot.home_chat_id.clone()
        && let Err(error) = deps.doc_host.queue_bot_notice(&home_chat_id, &message)
    {
        tracing::warn!(target: "nia::bot", task = %task.id, %error, "reporter: cannot reach main chat");
    }
    queue_task_channel_updates(deps, &task.bot_id, task, &message);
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
            if let Err(error) = store.enqueue_outbox(&outbound) {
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
    let conclusion = task
        .result
        .as_deref()
        .or(task.error.as_deref())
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
    let store = deps.bot.store();
    // Channel notifications are durable and idempotent.  The desktop Bot
    // chat remains the source of truth, while every bound Channel receives
    // the same concise update through the Outbox.
    if let Ok(bindings) = store.channel_bindings(&ticket.bot_id) {
        for binding in bindings.into_iter().filter(|binding| {
            if !binding.enabled { return false; }
            match kind {
                "ticket-update" => binding.notify_progress,
                "ticket-waiting" => true,
                _ => binding.notify_delivery,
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
