//! 主会话里 Bot 工具调用失败/被拒时，给用户看的可见错误提示。
//!
//! 工具错误原本只作为 tool_result 回给模型；模型可能只回一句含糊的话，
//! 用户在主会话里看不到哪个动作失败、为什么失败。这里把失败整理成一条
//! 状态消息（assistant 条目、`[工具调用失败]` 前缀），由界面画成紧凑的
//! 提示标记：不进模型历史，也不冒充用户消息。
//!
//! 文本固定三行，界面（apps/zgx/ui/screens/chat/bot_messages.luau）按前缀
//! 与「原因：」「下一步：」解析：
//!
//! ```text
//! [工具调用失败] 新建 Issue「修导出失败」
//! 原因：request 必须逐字引用本轮用户原话。…
//! 下一步：把你的要求按原话完整重发一次，…
//! ```

use serde_json::Value;

pub(crate) const TOOL_FAILURE_PREFIX: &str = "[工具调用失败]";
const REASON_MAX_CHARS: usize = 200;

/// 一次前台工具调用的结果，按发生顺序收集；`error` 为 `None` 即成功。
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ToolAttempt {
    pub name: String,
    pub input: Value,
    pub error: Option<String>,
}

/// 一轮里值得告诉用户的失败：同一工具后来调用成功了就不算（模型自己
/// 恢复了），完全相同的失败只留一条。
pub(crate) fn notices_for(attempts: &[ToolAttempt]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for (ix, attempt) in attempts.iter().enumerate() {
        let Some(error) = attempt.error.as_deref() else {
            continue;
        };
        let recovered = attempts[ix + 1..]
            .iter()
            .any(|later| later.name == attempt.name && later.error.is_none());
        if recovered || is_model_internal_refusal(&attempt.name, error) {
            continue;
        }
        let notice = failure_notice(&attempt.name, &attempt.input, error);
        if !out.contains(&notice) {
            out.push(notice);
        }
    }
    out
}

/// 模型自己能消化、用户无事可做的拒绝：错误原文仍回给模型（它下一轮
/// 可以照常继续），但不渲染成主会话里红色的「工具调用失败」卡片和
/// 「让 Bot 再试一次」的误导引导。
///
/// 典型是 `bot_skill_read` 读取 `disable-model-invocation` 的 skill：这是
/// 模型侧的越权尝试，用户并不需要重试或补信息。用户本轮确实 `/名称`
/// 调用过时工具本身会直接返回正文，根本走不到这里。
fn is_model_internal_refusal(name: &str, error: &str) -> bool {
    name == "bot_skill_read"
        && (error.contains("disable-model-invocation") || error.contains("既不可由模型也不可由用户调用"))
}

fn arg_str<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

fn clip(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max_chars).collect();
    out.push('…');
    out
}

/// 工具名 → 用户看得懂的动作，带上能定位的目标。主会话里不出现内部
/// 工具名，只出现这些动作说法。
pub(crate) fn action_label(name: &str, input: &Value) -> String {
    let ticket = || {
        arg_str(input, "ticketId")
            .or_else(|| arg_str(input, "id"))
            .map(|id| clip(id, 24))
    };
    match name {
        "bot_ticket_create" => match arg_str(input, "title") {
            Some(title) => format!("新建 Issue「{}」", clip(title, 30)),
            None => "新建 Issue".into(),
        },
        "bot_ticket_update" => match ticket() {
            Some(id) => format!("更新 Issue {id}"),
            None => "更新 Issue".into(),
        },
        "bot_ticket_steer" => match ticket() {
            Some(id) => format!("给 {id} 的 worker 追加要求"),
            None => "给 worker 追加要求".into(),
        },
        "bot_ticket_answer" => match ticket() {
            Some(id) => format!("回答 {id} 的 worker"),
            None => "回答 worker".into(),
        },
        "bot_ticket_cancel" => match ticket() {
            Some(id) => format!("取消 Issue {id}"),
            None => "取消 Issue".into(),
        },
        "bot_ticket_get" => match ticket() {
            Some(id) => format!("查看 Issue {id}"),
            None => "查看 Issue".into(),
        },
        "bot_ticket_list" => "查询 Issue 列表".into(),
        "bot_project_list" => "读取项目列表".into(),
        "bot_memory_remember" => "记住一条信息".into(),
        "bot_memory_search" => "查找记忆".into(),
        "bot_memory_forget" => "忘掉一条记忆".into(),
        "bot_history_search" => "查找历史对话".into(),
        "bot_request_get" => "读取本轮请求".into(),
        "bot_request_plan" => "规划本轮请求".into(),
        "bot_request_materialize" => "把请求规划物化成 Issue".into(),
        "bot_heartbeat_submit" => "提交心跳结果".into(),
        "bot_ask_question" => match arg_str(input, "question") {
            Some(question) => format!("向用户提问「{}」", clip(question, 24)),
            None => "向用户提问".into(),
        },
        "bot_skill_list" => "查看可用 skill".into(),
        "bot_skill_read" => match arg_str(input, "name") {
            Some(name) => format!("读取 skill「{}」", clip(name, 30)),
            None => "读取 skill".into(),
        },
        "bot_skill_install" => match arg_str(input, "skill").or_else(|| arg_str(input, "source")) {
            Some(target) => format!("安装 skill「{}」", clip(target, 30)),
            None => "安装 skill".into(),
        },
        other => format!("调用工具 {}", clip(other, 40)),
    }
}

/// 错误原文压成一行、保留关键信息；太长才截断。
fn reason_summary(error: &str) -> String {
    let flat = error.split_whitespace().collect::<Vec<_>>().join(" ");
    let flat = flat.trim_matches('"').trim();
    if flat.is_empty() {
        return "工具报了错，但没有给出原因。".into();
    }
    clip(flat, REASON_MAX_CHARS)
}

/// 按错误原文归类，给用户一条下一步能做的事。
fn next_step(error: &str) -> &'static str {
    let lower = error.to_lowercase();
    if error.contains("逐字引用") || error.contains("用户原话") || error.contains("原话授权") {
        "把你的要求按原话完整重发一次，或直接说「重试」；Bot 下一轮会按你的原话重新执行。"
    } else if lower.contains("timeout") || lower.contains("timed out") || error.contains("超时") {
        "稍后让 Bot 重试一次；如果一直超时，检查网络或模型服务后再试。"
    } else if lower.contains("permission")
        || lower.contains("denied")
        || lower.contains("unauthorized")
        || error.contains("权限")
    {
        "先确认 Bot 有这项权限，或由你在对话里直接授权后让它重试。"
    } else if lower.contains("required")
        || error.contains("缺少")
        || error.contains("至少提供")
        || lower.contains("empty")
        || lower.contains("unknown")
        || lower.contains("invalid")
        || error.contains("未知")
        || error.contains("找不到")
        || lower.contains("no such")
        || error.contains("尚未启动")
        || error.contains("没有在等待")
        || error.contains("不属于")
        || error.contains("不能")
    {
        "补上缺失或正确的信息（例如目标 Issue、项目或标题）后让 Bot 再试一次。"
    } else {
        "让 Bot 再试一次；如果反复失败，把这条原因和你期望的结果一起发给它。"
    }
}

/// 一条失败提示的完整文本（三行）。
pub(crate) fn failure_notice(name: &str, input: &Value, error: &str) -> String {
    format!(
        "{TOOL_FAILURE_PREFIX} {}\n原因：{}\n下一步：{}",
        action_label(name, input),
        reason_summary(error),
        next_step(error),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn attempt(name: &str, input: Value, error: Option<&str>) -> ToolAttempt {
        ToolAttempt {
            name: name.into(),
            input,
            error: error.map(str::to_string),
        }
    }

    #[test]
    fn quote_rejection_names_the_action_reason_and_next_step() {
        let notice = failure_notice(
            "bot_ticket_create",
            &json!({"title": "修导出失败", "request": "不是原话"}),
            "request 必须逐字引用本轮用户原话。请复制完整原文，把你的理解写进 brief，无法确认时先询问用户。",
        );
        let lines: Vec<&str> = notice.lines().collect();
        assert_eq!(lines.len(), 3, "{notice}");
        assert_eq!(lines[0], "[工具调用失败] 新建 Issue「修导出失败」");
        assert!(lines[1].starts_with("原因：request 必须逐字引用本轮用户原话"), "{notice}");
        assert!(lines[2].starts_with("下一步：把你的要求按原话完整重发一次"), "{notice}");
        assert!(!notice.contains("bot_ticket_create"), "内部工具名不上屏：{notice}");
    }

    #[test]
    fn action_labels_carry_the_ticket_target() {
        let none = json!({});
        assert_eq!(action_label("bot_ticket_create", &none), "新建 Issue");
        assert_eq!(
            action_label("bot_ticket_update", &json!({"ticketId": "NIA-12"})),
            "更新 Issue NIA-12"
        );
        assert_eq!(
            action_label("bot_ticket_steer", &json!({"ticketId": "NIA-12"})),
            "给 NIA-12 的 worker 追加要求"
        );
        assert_eq!(
            action_label("bot_memory_forget", &none),
            "忘掉一条记忆"
        );
        assert_eq!(action_label("mystery_tool", &none), "调用工具 mystery_tool");
    }

    #[test]
    fn error_text_is_flattened_and_capped() {
        let notice = failure_notice(
            "bot_ticket_steer",
            &json!({"ticketId": "NIA-9"}),
            "worker 尚未启动，\n请先用 bot_ticket_update 补充",
        );
        assert!(notice.lines().count() == 3, "{notice}");
        assert!(notice.contains("原因：worker 尚未启动， 请先用 bot_ticket_update 补充"), "{notice}");
        assert!(notice.contains("下一步：补上缺失或正确的信息"), "{notice}");

        let long = "x".repeat(400);
        let notice = failure_notice("bot_ticket_list", &json!({}), &long);
        let reason = notice.lines().nth(1).unwrap();
        assert!(reason.ends_with('…'), "{reason}");
        assert!(reason.chars().count() <= REASON_MAX_CHARS + 4, "{}", reason.chars().count());
    }

    #[test]
    fn categories_pick_different_next_steps() {
        assert!(next_step("本轮没有用户原话授权，不能执行这个操作。").contains("重发一次"));
        assert!(next_step("request timeout after 30s").contains("稍后让 Bot 重试"));
        assert!(next_step("permission denied").contains("权限"));
        assert!(next_step("no such ticket: NIA-404").contains("补上缺失"));
        assert!(next_step("something odd happened").contains("再试一次"));
        assert!(next_step("   ").contains("再试一次"));
    }

    #[test]
    fn recovered_or_duplicate_failures_are_folded() {
        let attempts = vec![
            // 同一工具先失败后成功：模型自己恢复了，不提示。
            attempt("bot_ticket_create", json!({"title": "A"}), Some("request 必须逐字引用本轮用户原话。")),
            attempt("bot_ticket_create", json!({"title": "A"}), None),
            // 两个不同动作都失败：各留一条。
            attempt("bot_ticket_answers", json!({}), None),
            attempt("bot_ticket_steer", json!({"ticketId": "NIA-1"}), Some("worker 尚未启动")),
            attempt("bot_ticket_steer", json!({"ticketId": "NIA-1"}), Some("worker 尚未启动")),
            attempt("bot_memory_forget", json!({}), Some("找不到这条记忆")),
            attempt("bot_memory_forget", json!({}), Some("找不到这条记忆")),
        ];
        let notices = notices_for(&attempts);
        assert_eq!(notices.len(), 2, "{notices:?}");
        assert!(notices[0].starts_with("[工具调用失败] 给 NIA-1 的 worker 追加要求"));
        assert!(notices[1].starts_with("[工具调用失败] 忘掉一条记忆"));
    }

    #[test]
    fn skill_read_policy_refusals_stay_internal_without_a_user_facing_card() {
        let attempts = vec![
            // disable-model-invocation 拒绝是模型侧越权，不给用户弹红卡。
            attempt(
                "bot_skill_read",
                json!({"name": "bro"}),
                Some("skill「bro」设置了 disable-model-invocation：只有用户本轮输入 /bro 时才能按它执行，现在不要主动使用。"),
            ),
            attempt(
                "bot_skill_read",
                json!({"name": "mute"}),
                Some("skill「mute」既不可由模型也不可由用户调用。"),
            ),
            // 其他 skill 读取失败（名字写错等）照旧提示用户。
            attempt(
                "bot_skill_read",
                json!({"name": "nope"}),
                Some("没有名为「nope」的 skill，可用的有：bro"),
            ),
            // 其他工具含同样字样也不受这条静默规则影响。
            attempt(
                "bot_ticket_create",
                json!({"title": "x"}),
                Some("disable-model-invocation 字样的无关失败"),
            ),
        ];
        let notices = notices_for(&attempts);
        assert_eq!(notices.len(), 2, "{notices:?}");
        assert!(notices[0].starts_with("[工具调用失败] 读取 skill「nope」"), "{notices:?}");
        assert!(notices[1].starts_with("[工具调用失败] 新建 Issue「x」"), "{notices:?}");
        assert!(
            notices.iter().all(|notice| !notice.starts_with("[工具调用失败] 读取 skill「bro」")),
            "{notices:?}"
        );
    }
}
