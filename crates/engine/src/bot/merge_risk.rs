//! Pre-merge LLM risk review for the Bot's single「允许自动合并 PR」switch.
//!
//! The model only judges: it has no tools and never merges. A missing,
//! unreadable or failed answer returns `None`, and the caller reports it to
//! the user instead of merging.

use futures::StreamExt;
use nia_frontdesk::model::{ChatModel, Message, ModelRequest, StreamEvent};
use serde::Deserialize;

use crate::source_control::DeliveryMaterial;

const MAX_DIFF_CHARS: usize = 24_000;
const MAX_BODY_CHARS: usize = 4_000;
const MAX_RESPONSE_BYTES: usize = 4_096;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum RiskVerdict {
    Safe,
    Risky { concerns: Vec<String> },
}

#[derive(Deserialize)]
struct RiskReply {
    risky: bool,
    #[serde(default)]
    concerns: Vec<String>,
}

const SYSTEM: &str = "你是合并前风险审查员。判断把下面这个 GitHub PR 自动合并进目标分支是否存在风险。\
涉及认证或权限、密钥与凭据、支付、数据迁移或删除、CI 与发布流程、依赖大版本、\
测试缺失或结果不可信、与描述不符的改动，都应判为有风险；普通的小范围代码与测试改动不算风险。\
只根据给出的内容判断，不要调用工具。\
只输出一个 JSON 对象：无风险时 {\"risky\": false, \"concerns\": []}；\
有风险时 {\"risky\": true, \"concerns\": [\"简短中文风险点\", ...]}。";

pub(super) fn prompt(material: &DeliveryMaterial) -> String {
    let mut diff: String = material.diff.chars().take(MAX_DIFF_CHARS).collect();
    if material.diff.chars().count() > MAX_DIFF_CHARS {
        diff.push_str("\n...（diff 已截断）");
    }
    let body: String = material.body.chars().take(MAX_BODY_CHARS).collect();
    serde_json::json!({
        "title": material.title,
        "body": body,
        "files": material.files,
        "additions": material.additions,
        "deletions": material.deletions,
        "head": material.head,
        "diff": diff,
    })
    .to_string()
}

pub(super) fn parse(text: &str) -> Option<RiskVerdict> {
    let trimmed = text.trim();
    let start = trimmed.find('{')?;
    let end = trimmed.rfind('}')?;
    if end < start {
        return None;
    }
    let reply: RiskReply = serde_json::from_str(&trimmed[start..=end]).ok()?;
    let concerns: Vec<String> = reply
        .concerns
        .into_iter()
        .map(|item| {
            item.chars()
                .filter(|ch| !ch.is_control())
                .take(200)
                .collect::<String>()
                .trim()
                .to_string()
        })
        .filter(|item| !item.is_empty())
        .take(6)
        .collect();
    if reply.risky {
        Some(RiskVerdict::Risky {
            concerns: if concerns.is_empty() {
                vec!["模型判定有风险但未列出具体风险点".into()]
            } else {
                concerns
            },
        })
    } else {
        Some(RiskVerdict::Safe)
    }
}

pub(super) async fn assess(
    model: &dyn ChatModel,
    material: &DeliveryMaterial,
) -> Option<RiskVerdict> {
    let mut request = ModelRequest::new(
        SYSTEM,
        vec![Message::user(prompt(material))],
        Vec::new(),
    );
    request.max_tokens = 512;
    let mut stream = model.stream(request).await.ok()?;
    let mut output = String::new();
    while let Some(event) = stream.next().await {
        match event.ok()? {
            StreamEvent::TextDelta(text) => {
                if output.len().saturating_add(text.len()) > MAX_RESPONSE_BYTES {
                    return None;
                }
                output.push_str(&text);
            }
            StreamEvent::ToolCall { .. } | StreamEvent::ToolCallTruncated { .. } => return None,
            StreamEvent::Done { stop_reason } => {
                if stop_reason
                    .as_deref()
                    .is_some_and(|reason| !matches!(reason, "end_turn" | "stop"))
                {
                    return None;
                }
                return parse(&output);
            }
            StreamEvent::ReasoningDelta(_) | StreamEvent::Usage(_) => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use nia_frontdesk::testing::{ScriptedModel, reply, tool_call};

    fn material(diff: &str) -> DeliveryMaterial {
        DeliveryMaterial {
            title: "修复超时".into(),
            body: "改了重试次数".into(),
            files: vec!["src/retry.rs".into()],
            additions: 12,
            deletions: 4,
            head: "a".repeat(40),
            diff: diff.into(),
        }
    }

    #[test]
    fn parses_safe_and_risky_answers_and_strips_fences() {
        assert_eq!(parse("{\"risky\": false, \"concerns\": []}"), Some(RiskVerdict::Safe));
        assert_eq!(
            parse("```json\n{\"risky\": true, \"concerns\": [\"修改了 CI 工作流\", \"\"]}\n```"),
            Some(RiskVerdict::Risky { concerns: vec!["修改了 CI 工作流".into()] })
        );
        assert_eq!(
            parse("{\"risky\": true}"),
            Some(RiskVerdict::Risky { concerns: vec!["模型判定有风险但未列出具体风险点".into()] })
        );
        assert_eq!(parse("看起来没问题"), None);
        assert_eq!(parse("{\"risky\": \"maybe\"}"), None);
    }

    #[tokio::test]
    async fn model_is_tool_free_and_verdict_comes_from_json() {
        let model = ScriptedModel::new(vec![reply("{\"risky\": false, \"concerns\": []}")]);
        assert_eq!(assess(&model, &material("+1 -1")).await, Some(RiskVerdict::Safe));
        let requests = model.requests();
        assert_eq!(requests.len(), 1);
        assert!(requests[0].tools.is_empty());
        let sent: serde_json::Value =
            serde_json::from_str(&requests[0].messages[0].text()).unwrap();
        assert_eq!(sent["title"], "修复超时");
        assert_eq!(sent["files"], serde_json::json!(["src/retry.rs"]));

        let risky = ScriptedModel::new(vec![reply("{\"risky\": true, \"concerns\": [\"删除了数据迁移脚本\"]}")]);
        assert_eq!(
            assess(&risky, &material("+1 -1")).await,
            Some(RiskVerdict::Risky { concerns: vec!["删除了数据迁移脚本".into()] })
        );
    }

    #[tokio::test]
    async fn tool_calls_or_garbage_fail_closed() {
        let tool = ScriptedModel::new(vec![
            vec![tool_call("call", "gh_pr_merge", serde_json::json!({}))],
            reply("{\"risky\": false}"),
        ]);
        assert_eq!(assess(&tool, &material("+1 -1")).await, None);
        let garbage = ScriptedModel::new(vec![reply("可以合并")]);
        assert_eq!(assess(&garbage, &material("+1 -1")).await, None);
    }

    #[test]
    fn long_diff_is_truncated_in_the_prompt() {
        let huge = "x".repeat(MAX_DIFF_CHARS + 100);
        let sent: serde_json::Value = serde_json::from_str(&prompt(&material(&huge))).unwrap();
        let diff = sent["diff"].as_str().unwrap();
        assert!(diff.chars().count() < MAX_DIFF_CHARS + 40);
        assert!(diff.ends_with("（diff 已截断）"));
    }
}
