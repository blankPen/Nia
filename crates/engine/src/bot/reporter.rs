//! Telling the Bot's main session what happened.
//!
//! A finished worker wakes the Bot once, as a message in its own chat, so the
//! Bot's next turn knows the result and can close or reopen the ticket. The
//! ticket — not the message — stays the record; the message is only a prompt.

use nia_proto::bot::TicketStatus;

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
    let body = match ticket
        .result
        .as_ref()
        .filter(|result| !result.is_empty())
        .map(render_result)
    {
        Some(body) => body,
        None => result
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(|text| truncate(text, 4000))
            .unwrap_or_else(|| "（worker 没有留下结论，去它的会话里看）".into()),
    };
    let status = if ticket.status == TicketStatus::Done {
        "已完成"
    } else {
        "已结束"
    };
    let message = format!(
        "[工单回报] {} · {}\nworker 会话 `{}` {status}了。\n\n{body}\n\n—\n\
         收下就在 bot_ticket_update 里带上结果把单关掉（或忽略）；还有没做的，就 bot_ticket_update 把状态改回 todo 再跑。",
        ticket.id, ticket.title, worker_chat_id
    );
    if let Err(error) =
        deps.doc_host
            .queue_message_with_behavior(&home_chat_id, &message, Vec::new(), false)
    {
        tracing::warn!(target: "nia::bot", %ticket_id, %error, "reporter: cannot reach main chat");
    }
}

/// The result as the Bot reads it: the summary first, then what backs it up.
fn render_result(result: &nia_proto::bot::TicketResult) -> String {
    let mut body = truncate(result.summary.trim(), 4000);
    if !result.changed_files.is_empty() {
        body.push_str("\n改了：");
        body.push_str(&result.changed_files.join("、"));
    }
    if let Some(branch) = &result.branch {
        body.push_str("\n分支：");
        body.push_str(branch);
    }
    if !result.checks.is_empty() {
        body.push_str("\n通过：" );
        body.push_str(&result.checks.join("、"));
    }
    if !result.commands.is_empty() {
        body.push_str("\n跑了：");
        body.push_str(&result.commands.join("、"));
    }
    body
}

fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}
