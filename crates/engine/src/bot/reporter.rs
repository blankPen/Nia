//! Telling the Bot's main session what happened.
//!
//! A finished worker wakes the Bot once, as a message in its own chat, so the
//! Bot's next turn knows the result and can close or reopen the ticket. The
//! ticket — not the message — stays the record; the message is only a prompt.
//!
//! Because the ticket holds the full result, the message is deliberately
//! short: the Bot gets the gist and reads the ticket when it needs the rest.
//! Everything here only shapes the message sent to the main chat; the result
//! stored in the ledger is never trimmed by this module.

use nia_proto::bot::{TicketResult, TicketStatus};

use crate::bot::BotDeps;

/// Hard cap on the whole message posted into the Bot's main chat, in chars.
pub const MAX_MESSAGE_CHARS: usize = 1200;
/// How much of the worker's summary reaches the message.
const SUMMARY_MAX_CHARS: usize = 500;
/// How much of the ticket title fits the header line.
const TITLE_MAX_CHARS: usize = 60;
/// How much of the branch name is shown.
const BRANCH_MAX_CHARS: usize = 100;

const FILES_MAX_ITEMS: usize = 8;
const FILE_MAX_CHARS: usize = 100;
const CHECKS_MAX_ITEMS: usize = 4;
const CHECK_MAX_CHARS: usize = 100;
const COMMANDS_MAX_ITEMS: usize = 3;
const COMMAND_MAX_CHARS: usize = 100;

/// Marks a message cut by the total length cap. The full text lives in the
/// ticket.
const TRUNCATION_NOTE: &str = "…（完整结果见工单）";

const EMPTY_RESULT: &str = "（worker 没有留下结论，去它的会话里看）";

const FOOTER: &str = "—\n\
     收下就在 bot_ticket_update 里带上结果把单关掉（或忽略）；还有没做的，就 bot_ticket_update 把状态改回 todo 再跑。";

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

/// Build the whole main-chat message, bounded by [`MAX_MESSAGE_CHARS`].
///
/// The header and the closing instructions are fixed-sized and always kept;
/// only the body between them is trimmed to fit.
fn compose_message(
    ticket_id: &str,
    title: &str,
    done: bool,
    worker_chat_id: &str,
    result: Option<&TicketResult>,
    raw: Option<&str>,
) -> String {
    let status = if done { "已完成" } else { "已结束" };
    let title = truncate_clean(&single_line(title), TITLE_MAX_CHARS);
    let header = format!(
        "[工单回报] {ticket_id} · {title}\nworker 会话 `{worker_chat_id}` {status}了。\n\n"
    );
    let body = match result.filter(|result| !result.is_empty()) {
        Some(result) => render_result(result),
        None => raw
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(|text| truncate_clean(text, SUMMARY_MAX_CHARS.max(MAX_MESSAGE_CHARS)))
            .unwrap_or_else(|| EMPTY_RESULT.to_string()),
    };
    let fixed = header.chars().count() + 2 + FOOTER.chars().count();
    let budget = MAX_MESSAGE_CHARS.saturating_sub(fixed);
    let body = clamp_body(&body, budget);
    let message = format!("{header}{body}\n\n{FOOTER}");
    if message.chars().count() > MAX_MESSAGE_CHARS {
        // Only reachable with absurd ticket/chat ids; keep the hard cap anyway.
        truncate_clean(&message, MAX_MESSAGE_CHARS)
    } else {
        message
    }
}

/// The result as the Bot reads it: the summary first, then what backs it up,
/// each piece capped so the whole message stays glanceable.
fn render_result(result: &TicketResult) -> String {
    let raw_summary = result.summary.trim();
    let mut body = truncate_clean(raw_summary, SUMMARY_MAX_CHARS);
    if raw_summary.chars().count() > SUMMARY_MAX_CHARS {
        body = body.trim_end_matches('…').to_string();
        body.push_str(TRUNCATION_NOTE);
    }
    if !result.changed_files.is_empty() {
        let list = render_list(&result.changed_files, FILES_MAX_ITEMS, FILE_MAX_CHARS);
        if !list.is_empty() {
            body.push_str("\n改了：");
            body.push_str(&list);
        }
    }
    if let Some(branch) = result
        .branch
        .as_deref()
        .map(single_line)
        .filter(|branch| !branch.is_empty())
    {
        body.push_str("\n分支：");
        body.push_str(&truncate_clean(&branch, BRANCH_MAX_CHARS));
    }
    if !result.checks.is_empty() {
        let list = render_list(&result.checks, CHECKS_MAX_ITEMS, CHECK_MAX_CHARS);
        if !list.is_empty() {
            body.push_str("\n通过：");
            body.push_str(&list);
        }
    }
    if !result.commands.is_empty() {
        let list = render_list(&result.commands, COMMANDS_MAX_ITEMS, COMMAND_MAX_CHARS);
        if !list.is_empty() {
            body.push_str("\n跑了：");
            body.push_str(&list);
        }
    }
    body.trim_start().to_string()
}

/// Join a capped slice of a list, saying how many were left out.
fn render_list(items: &[String], max_items: usize, max_item_chars: usize) -> String {
    let total = items.len();
    let shown: Vec<String> = items
        .iter()
        .take(max_items)
        .map(|item| single_line(item))
        .filter(|item| !item.is_empty())
        .map(|item| truncate_clean(&item, max_item_chars))
        .collect();
    if shown.is_empty() {
        return String::new();
    }
    let mut out = shown.join("、");
    if total > max_items {
        out.push_str(&format!("… 等 {total} 个"));
    }
    out
}

/// Fit the body into the remaining budget. A cut body is marked so the Bot
/// knows to read the ticket for the rest.
fn clamp_body(body: &str, budget: usize) -> String {
    let body = body.trim();
    if body.chars().count() <= budget {
        return body.to_string();
    }
    let note_len = TRUNCATION_NOTE.chars().count();
    if budget <= note_len {
        return truncate_clean(body, budget);
    }
    let head = clean_cut(body, budget - note_len).trim_end();
    let already_marked = head.contains(TRUNCATION_NOTE);
    let head = head.trim_end_matches('…');
    if already_marked {
        format!("{head}…")
    } else {
        format!("{head}{TRUNCATION_NOTE}")
    }
}

/// Collapse a value meant for one line (titles, list items, branches).
fn single_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Truncate to `max` chars, adding an ellipsis when anything was dropped.
fn truncate_clean(text: &str, max: usize) -> String {
    let text = text.trim();
    if text.chars().count() <= max {
        return text.to_string();
    }
    let cut = clean_cut(text, max);
    let cut = if cut.matches("```").count() % 2 == 1 && cut.chars().count() + 5 > max {
        clean_cut(text, max.saturating_sub(5))
    } else {
        cut
    };
    let mut out = cut.to_string();
    // Do not leave a code fence open mid-message.
    if out.matches("```").count() % 2 == 1 && out.chars().count() + 5 <= max {
        out.push_str("\n```");
    }
    out.push('…');
    out
}

/// Longest prefix of `text` within `max` chars, preferring a line break or a
/// sentence end over cutting mid-sentence. No ellipsis is appended.
fn clean_cut(text: &str, max: usize) -> &str {
    let text = text.trim();
    if text.chars().count() <= max {
        return text;
    }
    if max == 0 {
        return "";
    }
    // Leave one char of slack so a hard cut still has room for a marker.
    let limit = max.max(2) - 1;
    let mut end = 0;
    for (count, (idx, ch)) in text.char_indices().enumerate() {
        if count == limit {
            end = idx;
            break;
        }
        end = idx + ch.len_utf8();
    }
    let head = &text[..end];
    let min_keep = (limit * 2 / 3).max(1);
    let mut line_end = None;
    let mut sentence_end = None;
    let mut chars = 0usize;
    for (idx, ch) in head.char_indices() {
        if ch == '\n' {
            if chars >= min_keep {
                line_end = Some(idx);
            }
        } else if matches!(ch, '。' | '！' | '？' | '；') && chars + 1 >= min_keep {
            sentence_end = Some(idx + ch.len_utf8());
        }
        chars += 1;
    }
    if let Some(idx) = line_end {
        return head[..idx].trim_end();
    }
    if let Some(idx) = sentence_end {
        return head[..idx].trim_end();
    }
    head.trim_end()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn result_with(summary: &str) -> TicketResult {
        TicketResult {
            summary: summary.to_string(),
            ..Default::default()
        }
    }

    fn assert_envelope(message: &str) {
        assert!(
            message.chars().count() <= MAX_MESSAGE_CHARS,
            "message is {} chars: {message}",
            message.chars().count()
        );
        assert!(message.contains("[工单回报] tk-12 · 限制回报长度"), "{message}");
        assert!(message.contains("worker 会话 `chat_worker_1` 已"), "{message}");
        assert!(message.contains("bot_ticket_update"), "{message}");
    }

    #[test]
    fn a_short_result_is_sent_as_is() {
        let result = TicketResult {
            summary: "改了 reporter，测试通过。".into(),
            changed_files: vec!["crates/engine/src/bot/reporter.rs".into()],
            branch: Some("nia/tk-12".into()),
            checks: vec!["cargo test: passed".into()],
            commands: vec!["cargo test -p nia-engine: passed".into()],
            ..Default::default()
        };
        let message = compose_message(
            "tk-12",
            "限制回报长度",
            true,
            "chat_worker_1",
            Some(&result),
            None,
        );
        assert_envelope(&message);
        assert!(message.contains("改了 reporter，测试通过。"), "{message}");
        assert!(message.contains("改了：crates/engine/src/bot/reporter.rs"), "{message}");
        assert!(message.contains("分支：nia/tk-12"), "{message}");
        assert!(message.contains("通过：cargo test: passed"), "{message}");
        assert!(message.contains("跑了：cargo test -p nia-engine: passed"), "{message}");
        assert!(!message.contains(TRUNCATION_NOTE), "{message}");
        assert!(!message.contains('…'), "{message}");
    }

    #[test]
    fn a_long_summary_is_cut_to_the_total_cap() {
        let summary = "## 总结\n\n这是一段很长的总结，讲清楚了做了什么、怎么验证的。\n".repeat(80);
        let result = result_with(&summary);
        let message = compose_message(
            "tk-12",
            "限制回报长度",
            true,
            "chat_worker_1",
            Some(&result),
            None,
        );
        assert_envelope(&message);
        assert!(message.contains(TRUNCATION_NOTE), "{message}");
        assert!(message.contains("## 总结"), "{message}");
        // The summary was cut at a line boundary, not mid-sentence.
        assert!(!message.contains("讲清楚了做了什…"), "{message}");
        // The ledger's result is untouched.
        assert!(result.summary.chars().count() > MAX_MESSAGE_CHARS);
    }

    #[test]
    fn long_lists_are_capped_per_section() {
        let result = TicketResult {
            summary: "很多文件、很多检查、很多命令。".into(),
            changed_files: (0..20)
                .map(|i| format!("crates/engine/src/bot/some/very/long/path/file_{i}.rs"))
                .collect(),
            branch: Some("nia/tk-12-".to_string() + &"x".repeat(300)),
            checks: (0..10)
                .map(|i| format!("cargo test -p nia-engine --test suite_{i}: passed"))
                .collect(),
            commands: (0..10)
                .map(|i| format!("cargo nextest run --config-file scripts/ci/nextest.toml -p nia-engine {i}: passed"))
                .collect(),
            ..Default::default()
        };
        let rendered = render_result(&result);
        assert!(rendered.contains("改了："), "{rendered}");
        assert!(rendered.contains("file_7.rs"), "{rendered}");
        assert!(!rendered.contains("file_8.rs"), "{rendered}");
        assert!(rendered.contains("等 20 个"), "{rendered}");
        assert!(rendered.contains("等 10 个"), "{rendered}");
        // commands: only the first three are shown
        assert!(rendered.contains("nia-engine 0: passed"), "{rendered}");
        assert!(rendered.contains("nia-engine 2: passed"), "{rendered}");
        assert!(!rendered.contains("nia-engine 3: passed"), "{rendered}");
        // branch is clipped
        let branch_line = rendered.lines().find(|line| line.starts_with("分支：")).unwrap();
        assert!(branch_line.chars().count() <= "分支：".chars().count() + BRANCH_MAX_CHARS + 1);

        let message = compose_message(
            "tk-12",
            "限制回报长度",
            true,
            "chat_worker_1",
            Some(&result),
            None,
        );
        assert_envelope(&message);
    }

    #[test]
    fn a_raw_result_without_a_structured_one_has_the_same_cap() {
        let raw = "没有结构化结论，只有一大段原始文字。".repeat(300);
        let message = compose_message(
            "tk-12",
            "限制回报长度",
            false,
            "chat_worker_1",
            None,
            Some(&raw),
        );
        assert_envelope(&message);
        assert!(message.contains("已结束了。"), "{message}");
        assert!(message.contains(TRUNCATION_NOTE), "{message}");
        assert!(message.contains("没有结构化结论"), "{message}");
        // Even a structured result with an empty summary falls back to raw.
        let empty = TicketResult::default();
        let fallback = compose_message(
            "tk-12",
            "限制回报长度",
            true,
            "chat_worker_1",
            Some(&empty),
            Some(&raw),
        );
        assert_envelope(&fallback);
        assert!(fallback.contains(TRUNCATION_NOTE), "{fallback}");
    }

    #[test]
    fn no_result_at_all_still_fits_and_points_at_the_worker() {
        let message = compose_message(
            "tk-12",
            "限制回报长度",
            true,
            "chat_worker_1",
            None,
            Some("   "),
        );
        assert_envelope(&message);
        assert!(message.contains("worker 没有留下结论"), "{message}");
        assert!(message.chars().count() < MAX_MESSAGE_CHARS);
    }

    #[test]
    fn truncation_prefers_line_and_sentence_boundaries() {
        let text = "第一段说完了。\n第二段也说完了。\n第三段还有很长很长的内容需要被截掉才行。";
        let cut = truncate_clean(text, 22);
        assert!(cut.chars().count() <= 22, "{cut}");
        assert!(cut.ends_with('…'), "{cut}");
        assert!(cut == "第一段说完了。\n第二段也说完了。…", "{cut}");
        // No newline nearby: stop at the sentence end.
        let single = "这是一句话。这是第二句话。后面还有很多很多很多的内容。";
        let cut = truncate_clean(single, 17);
        assert!(cut.chars().count() <= 17, "{cut}");
        assert!(cut == "这是一句话。这是第二句话。…", "{cut}");
        // Chinese chars are never split.
        let hard = "一二三四五六七八九十".repeat(20);
        let cut = truncate_clean(&hard, 30);
        assert_eq!(cut.chars().count(), 30);
        assert!(cut.ends_with('…'));
    }

    #[test]
    fn an_open_code_fence_is_closed_when_cut() {
        let text = "说明：\n```rust\nfn main() {\n    let x = 1;\n    blah();\n}\n```\n后面还有很长的文字。".repeat(30);
        let cut = truncate_clean(&text, 180);
        assert!(cut.chars().count() <= 180, "{}", cut.chars().count());
        assert_eq!(cut.matches("```").count() % 2, 0, "{cut}");
    }

    #[test]
    fn single_line_collapses_newlines_and_tabs() {
        assert_eq!(single_line("  a\nb\tc  "), "a b c");
    }

    #[test]
    fn clamp_body_respects_budget_and_marks_the_cut() {
        let body = "一行一行的内容。\n".repeat(100);
        let clamped = clamp_body(&body, 100);
        assert!(clamped.chars().count() <= 100, "{clamped}");
        assert!(clamped.ends_with(TRUNCATION_NOTE), "{clamped}");
        let tiny = clamp_body(&body, 5);
        assert!(tiny.chars().count() <= 5, "{tiny}");
        let full = "够短。";
        assert_eq!(clamp_body(full, 100), full);
    }
}
