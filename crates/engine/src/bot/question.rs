//! 把 `bot_ask_question` 的工具参数变成会话既有的问题结构
//! [`UserInputQuestion`]：桌面端的问题浮层（`ds/composer_ask.luau`）按同一
//! 结构渲染，点选/键入走既有的 `RespondInput` 闭环，不另造卡片或标记。

use nia_proto::UserInputQuestion;
use serde_json::Value;

pub(crate) const QUESTION_MIN_OPTIONS: usize = 2;
pub(crate) const QUESTION_MAX_OPTIONS: usize = 3;

fn clipped(value: &str, max_chars: usize) -> String {
    let value = value.trim();
    if value.chars().count() <= max_chars {
        return value.to_owned();
    }
    let mut out: String = value.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// 校验并转换工具参数：`{ question, header?, options: [string; 2~3],
/// multiSelect? }`。选项文字本身就是用户点选后声明的那件事（例如
/// 「合并 PR」），不再单列 effect 字段；用户也可以直接在浮层里键入回答。
pub(crate) fn from_tool_args(args: &Value) -> Result<UserInputQuestion, String> {
    let question = args
        .get("question")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .ok_or_else(|| "question 不能为空：写清需要用户决定的问题".to_string())?;
    let question = clipped(question, 600);
    let raw_options = args
        .get("options")
        .and_then(Value::as_array)
        .ok_or_else(|| "options 必填：给 2~3 个互斥选项".to_string())?;
    if raw_options.len() < QUESTION_MIN_OPTIONS || raw_options.len() > QUESTION_MAX_OPTIONS {
        return Err(format!(
            "options 需要 {QUESTION_MIN_OPTIONS}~{QUESTION_MAX_OPTIONS} 个互斥选项（现在 {} 个）",
            raw_options.len()
        ));
    }
    let mut options: Vec<String> = Vec::new();
    for (ix, raw) in raw_options.iter().enumerate() {
        let label = raw
            .as_str()
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .ok_or_else(|| format!("options[{ix}] 必须是非空字符串"))?;
        let label = clipped(label, 60);
        if options.iter().any(|existing| existing == &label) {
            return Err(format!("options 不能重复：{label}"));
        }
        options.push(label);
    }
    let header = args
        .get("header")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(|text| clipped(text, 24))
        .unwrap_or_else(|| "需要你选择".to_string());
    // 桌面端把单问句且 options 恰为 Yes/No、header 以 Approve 开头的问题
    // 当成工具审批（`is_approval`）。Bot 的提问不是审批，不能命中那条特判。
    let header = if header.starts_with("Approve") && options == ["Yes", "No"] {
        format!("Nia · {header}")
    } else {
        header
    };
    let multi_select = args
        .get("multiSelect")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    Ok(UserInputQuestion {
        id: "q1".to_string(),
        header,
        question,
        options,
        multi_select,
        prefill: None,
        multiline: false,
        note: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn builds_the_existing_question_shape() {
        let q = from_tool_args(&json!({
            "question": "PR #231 检查全过，要合并吗？",
            "header": "合并确认",
            "options": ["合并 PR", "先不合并"],
            "multiSelect": false
        }))
        .unwrap();
        assert_eq!(q.id, "q1");
        assert_eq!(q.header, "合并确认");
        assert_eq!(q.question, "PR #231 检查全过，要合并吗？");
        assert_eq!(q.options, vec!["合并 PR", "先不合并"]);
        assert!(!q.multi_select);
        assert!(!nia_proto::is_approval(std::slice::from_ref(&q)));
    }

    #[test]
    fn rejects_bad_options_and_never_reads_an_answer() {
        for bad in [
            json!({ "question": "选哪个？", "options": ["只有一个"] }),
            json!({ "question": "选哪个？", "options": ["A", "A"] }),
            json!({ "question": "选哪个？", "options": ["A", "B", "C", "D"] }),
            json!({ "question": "选哪个？", "options": ["A", { "label": "B" }] }),
            json!({ "question": " ", "options": ["A", "B"] }),
        ] {
            assert!(from_tool_args(&bad).is_err(), "should reject {bad}");
        }
        let q = from_tool_args(&json!({
            "question": "要清理吗？",
            "header": "Approve cleanup",
            "options": ["Yes", "No"],
            "answer": "Yes"
        }))
        .unwrap();
        assert!(!q.question.is_empty());
        assert_eq!(q.options, vec!["Yes", "No"]);
        assert_eq!(q.header, "Nia · Approve cleanup");
        assert!(!nia_proto::is_approval(&[q.clone()]));
        assert_eq!(q.id, "q1");
    }
}
