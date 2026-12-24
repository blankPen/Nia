//! Telling the Bot's main session what happened.
//!
//! A finished worker wakes the Bot once, as a message in its own chat, so the
//! Bot's next turn knows the result and can close or reopen the ticket. The
//! ticket — not the message — stays the record; the message is only a prompt.
//!
//! The home wake stays short. Full evidence remains on the ticket, in
//! the worker conversation and in the channel delivery.

use nia_proto::bot::{Need, TicketResult, TicketStatus};

use crate::bot::BotDeps;

fn home_summary(message: &str) -> String {
    let mut chars = message.chars();
    let mut summary: String = chars.by_ref().take(600).collect();
    if chars.next().is_some() {
        summary.push_str("…（完整证据见 bot_ticket_get 或 worker 会话）");
    }
    summary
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
    if let Err(error) =
        deps.doc_host
            .queue_bot_notice(&home_chat_id, &home_summary(&message))
    {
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
        if let Err(error) = deps
            .doc_host
            .queue_bot_notice(&home_chat_id, &home_summary(&message))
        {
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
        let _ = deps
            .doc_host
            .queue_bot_notice(&home_chat_id, &home_summary(&message));
    }
    queue_channel_updates(deps, &ticket, &message, "ticket-failure");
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

/// Build the whole main-chat message. The result is sent as the worker left
/// it; no truncation happens on this side.
fn compose_message(
    ticket_id: &str,
    title: &str,
    done: bool,
    worker_chat_id: &str,
    result: Option<&TicketResult>,
    raw: Option<&str>,
) -> String {
    let status = if done { "已完成" } else { "已结束" };
    let body = match result.filter(|result| !result.is_empty()) {
        Some(result) => render_result(result),
        None => raw
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .unwrap_or("（worker 没有留下结论，去它的会话里看）")
            .to_string(),
    };
    format!(
        "[工单回报] {ticket_id} · {title}\nworker 会话 `{worker_chat_id}` {status}了。\n\n{body}"
    )
}

/// The result as the Bot reads it: the summary first, then what backs it up.
fn render_result(result: &TicketResult) -> String {
    let mut body = result.summary.trim().to_string();
    if !result.changed_files.is_empty() {
        body.push_str("\n改了：");
        body.push_str(&result.changed_files.join("、"));
    }
    if let Some(pr) = &result.pull_request {
        body.push_str("\nPR：");
        body.push_str(pr);
    }
    if let Some(branch) = &result.branch {
        body.push_str("\n分支：");
        body.push_str(branch);
    }
    if !result.checks.is_empty() {
        body.push_str("\n通过：");
        body.push_str(&result.checks.join("、"));
    }
    if !result.commands.is_empty() {
        body.push_str("\n跑了：");
        body.push_str(&result.commands.join("、"));
    }
    body
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_structured_result_is_sent_without_truncation() {
        let long_summary = "## 结论\n\n做完了。\n".repeat(800);
        let result = TicketResult {
            summary: long_summary.clone(),
            changed_files: vec!["crates/engine/src/bot/reporter.rs".into()],
            branch: Some("nia/tk-12".into()),
            checks: vec!["cargo test: passed".into()],
            commands: vec!["cargo test -p nia-engine".into()],
            ..Default::default()
        };
        let message = compose_message(
            "tk-12",
            "规范回报格式",
            true,
            "chat_worker_1",
            Some(&result),
            None,
        );
        assert!(message.contains("[工单回报] tk-12 · 规范回报格式"), "{message}");
        assert!(message.contains("worker 会话 `chat_worker_1` 已完成了。"), "{message}");
        assert!(message.contains(&long_summary), "summary was cut");
        assert!(message.contains("改了：crates/engine/src/bot/reporter.rs"), "{message}");
        assert!(message.contains("分支：nia/tk-12"), "{message}");
        assert!(message.contains("通过：cargo test: passed"), "{message}");
        assert!(message.contains("跑了：cargo test -p nia-engine"), "{message}");
        assert!(!message.contains("read_chat"), "{message}");
        assert!(!message.contains("bot_ticket_update"), "{message}");
        let wake = home_summary(&message);
        assert!(wake.chars().count() < 660 && wake.contains("tk-12"));
        assert!(wake.contains("bot_ticket_get"));
    }

    #[test]
    fn a_raw_result_falls_back_when_there_is_no_structured_one() {
        let raw = "worker 原始结论。".repeat(500);
        let message = compose_message(
            "tk-12",
            "规范回报格式",
            false,
            "chat_worker_1",
            None,
            Some(&raw),
        );
        assert!(message.contains("已结束了。"), "{message}");
        assert!(message.contains(&raw), "raw text was cut");
        assert!(!message.contains("read_chat"), "{message}");
        // An empty structured result still falls back to the raw text.
        let empty = TicketResult::default();
        let fallback = compose_message(
            "tk-12",
            "规范回报格式",
            true,
            "chat_worker_1",
            Some(&empty),
            Some("原始结论"),
        );
        assert!(fallback.contains("原始结论"), "{fallback}");
    }

    #[test]
    fn no_result_at_all_points_at_the_worker_chat() {
        let message = compose_message(
            "tk-12",
            "规范回报格式",
            true,
            "chat_worker_1",
            None,
            Some("   "),
        );
        assert!(message.contains("worker 没有留下结论"), "{message}");
        assert!(message.contains("`chat_worker_1`"), "{message}");
    }
}
