//! 历史折叠、大结果裁剪与原话锚点恢复。
//!
//! 原文永远在聊天文档和轮次账本里；这里产出的检查点只是可重建的发送
//! 视图。折叠时优先保住「用户说过的限制」——否定句、范围条件、一次性
//! 要求——它们在压缩前后的出现次数必须对得上。

use std::collections::BTreeMap;

use crate::context::units;
use crate::model::{Block, Message, ModelRequest, Role};

/// 约束类关键词：出现这些词的用户原话会被当作锚点，折叠后仍要出现在
/// 发出去的请求里。
const CONSTRAINT_KEYWORDS: &[&str] = &[
    "不要", "别", "不能", "不得", "禁止", "必须", "务必", "保留", "保持", "不许", "不准",
    "只在", "仅限", "只能用", "never", "don't", "do not", "must", "without", "except",
    "only",
];

/// 一次折叠产出的检查点。它是派生数据，丢了可以从原文重建。
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct Checkpoint {
    /// 被折叠的交换单元数。
    pub folded_units: usize,
    pub summary: String,
    /// 必须保留的用户原话锚点（允许重复，对应用户说了几次）。
    pub anchors: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Compaction {
    pub checkpoint: Option<Checkpoint>,
    pub kept: Vec<Message>,
}

fn contains_constraint(text: &str) -> bool {
    let lower = text.to_lowercase();
    CONSTRAINT_KEYWORDS.iter().any(|word| lower.contains(word))
}

fn split_sentences(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    for line in text.lines() {
        let mut start = 0;
        for (index, ch) in line.char_indices() {
            if matches!(ch, '。' | '！' | '？' | '；' | '.' | '!' | '?' | ';') {
                let end = index + ch.len_utf8();
                let piece = line[start..end].trim();
                if !piece.is_empty() {
                    out.push(piece);
                }
                start = end;
            }
        }
        let tail = line[start..].trim();
        if !tail.is_empty() {
            out.push(tail);
        }
    }
    out
}

/// 从消息里提取必须保留的用户原话。
///
/// 短句直接保留整句；长消息只保留带约束关键词的句子。重复出现的原话按
/// 次数保留，恢复阶段据此核对。
pub fn extract_anchors(messages: &[Message]) -> Vec<String> {
    let mut anchors = Vec::new();
    for message in messages {
        if message.role != Role::User || message.has_tool_result() {
            continue;
        }
        for block in &message.content {
            let Block::Text(text) = block else { continue };
            let trimmed = text.trim();
            if trimmed.is_empty() || !contains_constraint(trimmed) {
                continue;
            }
            if trimmed.chars().count() <= 120 {
                anchors.push(trimmed.to_string());
                continue;
            }
            for sentence in split_sentences(trimmed) {
                if contains_constraint(sentence) {
                    anchors.push(sentence.chars().take(160).collect());
                }
            }
        }
    }
    anchors
}

fn excerpt(text: &str, limit: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= limit {
        flat
    } else {
        let mut out: String = flat.chars().take(limit).collect();
        out.push('…');
        out
    }
}

fn collect_tickets(messages: &[Message]) -> Vec<String> {
    let mut seen = std::collections::BTreeSet::new();
    let mut out = Vec::new();
    for message in messages {
        for block in &message.content {
            let text = match block {
                Block::Text(text) => text.as_str(),
                Block::ToolResult { content, .. } => content.as_str(),
                Block::Image(_) => continue,
                Block::ToolUse { input, .. } => {
                    let raw = input.to_string();
                    extract_ticket_ids(&raw, &mut seen, &mut out);
                    continue;
                }
            };
            extract_ticket_ids(text, &mut seen, &mut out);
        }
    }
    out
}

fn extract_ticket_ids(text: &str, seen: &mut std::collections::BTreeSet<String>, out: &mut Vec<String>) {
    let bytes = text.as_bytes();
    let mut index = 0;
    while index + 3 < bytes.len() {
        if &bytes[index..index + 3] == b"tk-" {
            let mut end = index + 3;
            while end < bytes.len() && bytes[end].is_ascii_digit() {
                end += 1;
            }
            if end > index + 3 {
                let id = text[index..end].to_string();
                if seen.insert(id.clone()) {
                    out.push(id);
                }
                index = end;
                continue;
            }
        }
        index += 1;
    }
}

/// 为一段较早的对话生成检查点。`model_summary` 是可选模型摘要（异步生成，
/// 失败或为空时退回确定性摘录）；`previous` 会被接着带下去。
pub fn checkpoint(
    folded: &[Message],
    previous: Option<&Checkpoint>,
    model_summary: Option<&str>,
) -> Checkpoint {
    let anchors = extract_anchors(folded);
    let mut summary = String::new();
    if let Some(previous) = previous
        && !previous.summary.trim().is_empty()
    {
        summary.push_str("更早的摘要：");
        summary.push_str(&excerpt(&previous.summary, 600));
        summary.push('\n');
    }
    if let Some(model_summary) = model_summary.map(str::trim).filter(|text| !text.is_empty()) {
        summary.push_str("摘要：");
        summary.push_str(&excerpt(model_summary, 800));
        summary.push('\n');
    }
    let mut user_count = 0;
    for message in folded {
        if message.role != Role::User || message.has_tool_result() {
            continue;
        }
        let text = message.text();
        if text.trim().is_empty() {
            continue;
        }
        user_count += 1;
        if user_count <= 3 {
            summary.push_str("早先用户说：");
            summary.push_str(&excerpt(&text, 100));
            summary.push('\n');
        }
    }
    let tickets = collect_tickets(folded);
    if !tickets.is_empty() {
        summary.push_str("涉及的 Issue：");
        summary.push_str(&tickets.join("、"));
        summary.push('\n');
    }
    if let Some(last) = folded
        .iter()
        .rev()
        .find(|message| message.role == Role::Assistant && !message.text().trim().is_empty())
    {
        summary.push_str("早先助手说：");
        summary.push_str(&excerpt(&last.text(), 120));
        summary.push('\n');
    }
    if !anchors.is_empty() {
        summary.push_str("必须保留的用户限制见 <pinned_constraints>。\n");
    }
    Checkpoint {
        folded_units: units(folded).len(),
        summary: summary.trim_end().to_string(),
        anchors,
    }
}

/// 折叠历史：保留最近 `keep_units` 个交换单元，其余折进检查点。
///
/// `previous` 是已经存在的检查点；新的折叠会在它基础上合并。
pub fn compact(
    messages: &[Message],
    previous: Option<&Checkpoint>,
    keep_units: usize,
    model_summary: Option<&str>,
) -> Compaction {
    let all = units(messages);
    if all.len() <= keep_units {
        return Compaction {
            checkpoint: previous.cloned(),
            kept: messages.to_vec(),
        };
    }
    let junction = all.len() - keep_units;
    let folded: Vec<Message> = all[..junction]
        .iter()
        .flat_map(|unit| unit.iter().cloned())
        .collect();
    let kept: Vec<Message> = all[junction..]
        .iter()
        .flat_map(|unit| unit.iter().cloned())
        .collect();
    // 旧检查点里的锚点也要带上，不能因为再折一次就丢。
    let mut checkpoint = checkpoint(&folded, previous, model_summary);
    if let Some(previous) = previous {
        let mut anchors = previous.anchors.clone();
        anchors.extend(checkpoint.anchors);
        checkpoint.anchors = anchors;
    }
    Compaction {
        checkpoint: Some(checkpoint),
        kept,
    }
}

/// 把较早的大工具结果换成一行摘要 + 回查指针；最近的大结果做保头截断。
pub fn prune_tool_results(messages: &mut [Message], keep_recent: usize, max_chars: usize) {
    let mut seen = 0usize;
    for message in messages.iter_mut().rev() {
        for block in message.content.iter_mut() {
            let Block::ToolResult {
                name, content, ..
            } = block
            else {
                continue;
            };
            seen += 1;
            if seen <= keep_recent {
                if content.chars().count() > max_chars {
                    let mut shortened: String = content.chars().take(max_chars).collect();
                    shortened.push_str("\n…[结果过长已截断；需要细节请用 bot_ticket_get / bot_history_search 回查]");
                    *content = shortened;
                }
            } else {
                *content = format!(
                    "[较早的工具结果已省略（{name}）；需要时用 bot_ticket_get / bot_history_search 回查]"
                );
            }
        }
    }
}

fn occurrences(haystack: &str, needle: &str) -> usize {
    if needle.is_empty() {
        return 0;
    }
    haystack.match_indices(needle).count()
}

/// 发送前恢复校验：锚点在请求里出现的次数少于它原本出现的次数时，把缺的
/// 补进一部分系统提示的 `<pinned_constraints>` 段。宁可多带几条原话，也不
/// 丢用户说过的限制。
pub fn enforce_anchors(request: &mut ModelRequest, anchors: &[String]) {
    let mut expected: BTreeMap<&str, usize> = BTreeMap::new();
    for anchor in anchors {
        *expected.entry(anchor.as_str()).or_default() += 1;
    }
    let mut missing: Vec<String> = Vec::new();
    for (anchor, wanted) in expected {
        let mut present = occurrences(&request.system, anchor);
        for message in &request.messages {
            for block in &message.content {
                match block {
                    Block::Text(text) => present += occurrences(text, anchor),
                    Block::Image(_) => {}
                    Block::ToolResult { content, .. } => present += occurrences(content, anchor),
                    Block::ToolUse { input, .. } => {
                        present += occurrences(&input.to_string(), anchor)
                    }
                }
            }
        }
        for _ in present..wanted {
            missing.push(anchor.to_string());
        }
    }
    if missing.is_empty() {
        return;
    }
    if !request.system.contains("<pinned_constraints") {
        request
            .system
            .push_str("\n\n<pinned_constraints trust=\"verbatim\">");
    }
    for anchor in missing {
        let needle = format!("- {anchor}");
        if !request.system.contains(&needle) {
            request.system.push('\n');
            request.system.push_str(&needle);
        }
    }
    if !request.system.contains("</pinned_constraints>") {
        request.system.push_str("\n</pinned_constraints>");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::assemble;
    use crate::model::Block;
    use serde_json::json;

    fn conversation(turns: usize) -> Vec<Message> {
        let mut out = Vec::new();
        out.push(Message::user("记住：改完不要提交，也不要发布"));
        out.push(Message::assistant("好的，Issue tk-7 已记录"));
        for n in 0..turns {
            out.push(Message::user(format!("第 {n} 轮问题 {}", "细节".repeat(20))));
            out.push(Message::assistant(format!("第 {n} 轮回执 {}", "回答".repeat(20))));
        }
        out
    }

    #[test]
    fn short_user_constraint_is_kept_as_anchor() {
        let anchors = extract_anchors(&[Message::user("修一下导出失败，别提交")]);
        assert_eq!(anchors, vec!["修一下导出失败，别提交"]);
        let none = extract_anchors(&[Message::user("今天天气怎么样")]);
        assert!(none.is_empty());
    }

    #[test]
    fn long_message_only_keeps_constraint_sentences() {
        let long = format!(
            "帮我排查一下线上导出失败的问题，日志在远端服务器上，先看最近三天的记录。{}不要删除任何测试。最后给一份可复现步骤。",
            "背景补充：".to_string() + &"这里有很多历史细节需要先阅读。".repeat(10),
        );
        let anchors = extract_anchors(&[Message::user(long)]);
        assert_eq!(anchors, vec!["不要删除任何测试。"]);
    }

    #[test]
    fn folding_keeps_recent_units_and_checkpoint_carries_constraints() {
        let mut messages = conversation(10);
        messages.push(Message::blocks(
            Role::Assistant,
            vec![Block::ToolUse {
                id: "call_1".into(),
                name: "bot_ticket_create".into(),
                input: json!({"title":"导出"}),
            }],
        ));
        messages.push(Message::blocks(
            Role::User,
            vec![Block::ToolResult {
                tool_use_id: "call_1".into(),
                name: "bot_ticket_create".into(),
                content: "tk-7 已排队".into(),
                is_error: false,
            }],
        ));
        let compaction = compact(&messages, None, 6, None);
        let checkpoint = compaction.checkpoint.expect("checkpoint");
        assert!(checkpoint.summary.contains("不要提交"));
        assert!(checkpoint.anchors.iter().any(|a| a.contains("不要提交")));
        assert!(checkpoint.summary.contains("tk-7"));
        assert!(compaction.kept.len() <= 12);
        // 保留的末尾没有拆开工具对。
        let kept_last = compaction.kept.last().unwrap();
        assert!(kept_last.has_tool_result());
        assert!(compaction.kept[compaction.kept.len() - 2].has_tool_use());
    }

    #[test]
    fn refolding_carries_previous_anchors_and_summary() {
        let first = conversation(10);
        let one = compact(&first, None, 4, Some("第一次摘要"));
        assert!(one.checkpoint.is_some());
        let mut second_messages = one.kept.clone();
        for n in 0..10 {
            second_messages.push(Message::user(format!("后续 {n} {}", "内容".repeat(10))));
            second_messages.push(Message::assistant(format!("回应 {n} {}", "内容".repeat(10))));
        }
        let two = compact(&second_messages, one.checkpoint.as_ref(), 4, None);
        let checkpoint = two.checkpoint.expect("checkpoint");
        assert!(checkpoint.summary.contains("第一次摘要"));
        assert!(checkpoint.anchors.iter().any(|a| a.contains("不要提交")));
        assert!(checkpoint.folded_units > 0);
    }

    #[test]
    fn replay_150_turns_still_recovers_both_original_constraints() {
        // 回放用例：先说「从不推送」，第 150 轮插话「只在这次生成补丁」。
        let mut messages = Vec::new();
        messages.push(Message::user("我们从不推送，也不要自动发布"));
        messages.push(Message::assistant("明白"));
        for n in 1..150 {
            messages.push(Message::user(format!("第 {n} 轮 {}", "继续".repeat(40))));
            messages.push(Message::assistant(format!("第 {n} 轮回复 {}", "好的".repeat(40))));
        }
        messages.push(Message::user("只在这次生成补丁"));
        messages.push(Message::assistant("好的，这次只生成补丁"));

        let all_anchors = extract_anchors(&messages);
        // 做多轮折叠，模拟超长后再触发。
        let mut checkpoint: Option<Checkpoint> = None;
        let mut current = messages;
        for _ in 0..6 {
            let compaction = compact(&current, checkpoint.as_ref(), 4, None);
            checkpoint = compaction.checkpoint;
            current = compaction.kept;
            if current.len() <= 8 {
                break;
            }
        }
        let checkpoint = checkpoint.expect("checkpoint");
        assert!(checkpoint.anchors.iter().any(|a| a.contains("从不推送")));
        assert!(all_anchors.iter().any(|a| a.contains("只在这次生成补丁")));

        let (mut request, _) = assemble(
            crate::context::ContextLayers {
                stable: "你是前台。".into(),
                folded: Some(checkpoint.summary.clone()),
                recent: current,
                user_text: "继续".into(),
                ..Default::default()
            },
            &crate::context::ContextBudget::default(),
        );
        enforce_anchors(&mut request, &all_anchors);
        let all_text = format!("{}\n{:?}", request.system, request.messages);
        assert!(all_text.contains("从不推送"), "{all_text}");
        assert!(all_text.contains("只在这次生成补丁"), "{all_text}");
    }

    #[test]
    fn enforce_anchors_restores_duplicates_and_does_not_duplicate_present_ones() {
        let mut request = ModelRequest::new(
            "系统",
            vec![Message::user("请排查，不要删除测试")],
            vec![],
        );
        let anchors = vec!["不要删除测试".to_string(), "不要删除测试".to_string()];
        enforce_anchors(&mut request, &anchors);
        assert_eq!(request.system.matches("不要删除测试").count(), 1);
        assert!(request.system.contains("<pinned_constraints"));

        // 已经出现两次时不再补。
        let mut ok = ModelRequest::new(
            "系统",
            vec![Message::user("不要删除测试，再说一遍：不要删除测试")],
            vec![],
        );
        enforce_anchors(&mut ok, &anchors);
        assert!(!ok.system.contains("<pinned_constraints"));
    }

    #[test]
    fn prune_replaces_old_results_and_truncates_recent_ones() {
        let mut messages = vec![
            Message::blocks(
                Role::User,
                vec![Block::ToolResult {
                    tool_use_id: "a".into(),
                    name: "bot_ticket_get".into(),
                    content: "旧日志".repeat(500),
                    is_error: false,
                }],
            ),
            Message::blocks(
                Role::User,
                vec![Block::ToolResult {
                    tool_use_id: "b".into(),
                    name: "bot_ticket_get".into(),
                    content: "新日志".repeat(500),
                    is_error: false,
                }],
            ),
        ];
        prune_tool_results(&mut messages, 1, 100);
        let first = match &messages[0].content[0] {
            Block::ToolResult { content, .. } => content.clone(),
            _ => panic!(),
        };
        assert!(first.contains("较早的工具结果已省略"));
        let second = match &messages[1].content[0] {
            Block::ToolResult { content, .. } => content.clone(),
            _ => panic!(),
        };
        assert!(second.contains("截断"));
        assert!(second.chars().count() < 250);
    }
}
