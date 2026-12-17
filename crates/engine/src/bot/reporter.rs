//! Telling the Bot's main session what happened.
//!
//! A finished worker wakes the Bot once, as a message in its own chat, so the
//! Bot's next turn knows the result and can close or reopen the ticket. The
//! ticket — not the message — stays the record; the message is only a prompt.
//!
//! The message is not shortened here: the worker is asked (see `prompt.rs`)
//! to report briefly, and the Bot reads the worker's chat with `read_chat`
//! when it needs the details.

use nia_proto::bot::{TicketResult, TicketStatus};

use crate::bot::BotDeps;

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
            .queue_message_with_behavior(&home_chat_id, &message, Vec::new(), false)
    {
        tracing::warn!(target: "nia::bot", %ticket_id, %error, "reporter: cannot reach main chat");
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
        "[工单回报] {ticket_id} · {title}\nworker 会话 `{worker_chat_id}` {status}了。\n\n{body}\n\n—\n\
         收下就在 bot_ticket_update 里带上结果把单关掉（或忽略）；还有没做的，就 bot_ticket_update 把状态改回 todo 再跑。\
         要看细节就用 read_chat 读 worker 会话 `{worker_chat_id}`。"
    )
}

/// The result as the Bot reads it: the summary first, then what backs it up.
fn render_result(result: &TicketResult) -> String {
    let mut body = result.summary.trim().to_string();
    if !result.changed_files.is_empty() {
        body.push_str("\n改了：");
        body.push_str(&result.changed_files.join("、"));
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
        assert!(message.contains("read_chat"), "{message}");
        assert!(message.contains("bot_ticket_update"), "{message}");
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
        assert!(message.contains("read_chat"), "{message}");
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
        assert!(message.contains("read_chat") && message.contains("`chat_worker_1`"), "{message}");
    }
}
