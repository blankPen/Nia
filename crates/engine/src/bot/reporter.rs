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
    let label = if delivery_anomaly(&event.kind) { "[工单异常]" } else { "[工单交付]" };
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
    out.push_str(&format!("完整证据见工单：bot_ticket_get {}", ticket.id));
    out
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
    fn a_delivery_event_wakes_the_bot_with_the_reason_and_what_was_done() {
        let mut ticket = nia_proto::bot::Ticket {
            id: "NIA-12".into(),
            bot_id: "b".into(),
            number: 12,
            branch_slug: String::new(),
            title: "修复导出".into(),
            brief: String::new(),
            done_means: String::new(),
            request: String::new(),
            status: nia_proto::bot::TicketStatus::Running,
            need: None,
            project: nia_proto::bot::ProjectBinding {
                space_id: "s".into(),
                alias: "repo".into(),
                base_branch: "main".into(),
                checkout: nia_proto::bot::CheckoutMode::Worktree,
                instructions: String::new(),
            },
            worker_chat_id: Some("chat_worker_1".into()),
            worktree: None,
            attempt: 0,
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
            closed_at: None,
            result: Some(TicketResult {
                pull_request: Some("https://example/pr/1".into()),
                ..Default::default()
            }),
            completion_policy: Default::default(),
            archived: false,
        };
        let event = nia_bot::delivery::DeliveryEvent {
            event_id: "e1".into(),
            ticket_id: "NIA-12".into(),
            kind: "conflict".into(),
            summary: "PR 存在合并冲突".into(),
            pull_request: Some("https://example/pr/1".into()),
            source: None,
            received_at: chrono::Utc::now(),
        };
        let message = compose_delivery_message(&ticket, &event, "已自动在同一 worker 会话续作修复（第 1 次）");
        assert!(message.starts_with("[工单异常] NIA-12 · 修复导出"), "{message}");
        assert!(message.contains("PR https://example/pr/1：PR 存在合并冲突"), "{message}");
        assert!(message.contains("已自动在同一 worker 会话续作修复"), "{message}");
        assert!(message.contains("`chat_worker_1`"), "{message}");
        assert!(message.contains("bot_ticket_get NIA-12"), "{message}");

        let merged = nia_bot::delivery::DeliveryEvent { kind: "pr_merged".into(), summary: "PR 已合并".into(), ..event };
        let notice = compose_delivery_message(&ticket, &merged, "已记录交付状态");
        assert!(notice.starts_with("[工单交付]"), "{notice}");

        // A closed ticket still gets a wake: that is exactly the PR that
        // conflicted after the ticket was already marked done.
        ticket.status = nia_proto::bot::TicketStatus::Done;
        let closed = compose_delivery_message(&ticket, &merged, "");
        assert!(closed.contains("bot_ticket_get NIA-12"), "{closed}");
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
