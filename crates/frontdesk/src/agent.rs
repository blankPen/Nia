//! 有限轮次的 Agent Loop。
//!
//! 一轮用户输入最多触发 `max_rounds` 次可调用工具的模型请求，另有一次只读收尾。模型可以直接流式回答，
//! 也可以调用前台工具（进程内执行，拿到回执后立刻产出事件）。若模型空口
//! 承诺「已开单」却一个工具都没调，追加一次纠偏再给它一轮。

use std::sync::Arc;
use std::time::Duration;

use futures::StreamExt;
use tokio::sync::mpsc::UnboundedSender;

use crate::executor::{ToolContext, ToolExecutor, ToolOutcome};
use crate::follow_through::{CORRECTION_PROMPT, promised_dispatch};
use crate::model::{
    Block, ChatModel, InlineImage, Message, ModelError, ModelRequest, Role, StreamEvent, Usage,
};
use crate::tools::{ToolCall, ToolRecord, bot_tools};

/// 工具调用参数写到一半被截断（输出长度上限、流断开）时追加给模型的
/// 纠偏提示。半截调用已丢弃、没有执行过；让它重新做完本轮请求，并把参数
/// 写短一些，避免再次撞上同一个上限。
const TRUNCATED_TOOL_PROMPT: &str = "[系统纠偏] 上一条回复在调用工具时被截断，工具参数没有写完，因此该工具调用没有执行。\
请重新完成刚才的用户请求；调用工具时把参数写精简（不要把长段原文逐字抄进参数），必要时拆成多次较短的工具调用。";

/// 一轮内因工具参数截断最多自动重试几次；仍截断就返回可恢复的错误。
const MAX_TRUNCATED_RETRIES: u8 = 2;
const MODEL_IDLE_TIMEOUT: Duration = Duration::from_secs(45);

#[derive(Debug, Clone, Copy)]
pub struct AgentLimits {
    pub max_rounds: u8,
    pub max_tokens: u32,
    pub temperature: Option<f32>,
}

impl Default for AgentLimits {
    fn default() -> Self {
        Self {
            max_rounds: 4,
            max_tokens: 8192,
            temperature: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct TurnInput {
    pub turn_id: String,
    pub message_id: String,
    pub source: String,
    /// 只有带用户原话授权的回合才能派单/改单。
    pub authorized: bool,
    pub system: String,
    /// 较早的完整对话（含配对的工具往返），不含当前轮。
    pub history: Vec<Message>,
    /// 本轮动态材料：任务板、召回记忆等，标为 data-only。
    pub tail: String,
    /// 当前用户原话（事件回合是事件文本）。
    pub user_text: String,
    /// 随本轮用户消息内联给模型的图片。
    pub images: Vec<InlineImage>,
}

impl TurnInput {
    pub fn user(turn_id: impl Into<String>, system: impl Into<String>, user_text: impl Into<String>) -> Self {
        Self {
            turn_id: turn_id.into(),
            message_id: String::new(),
            source: "chat".into(),
            authorized: true,
            system: system.into(),
            history: Vec::new(),
            tail: String::new(),
            user_text: user_text.into(),
            images: Vec::new(),
        }
    }
}

/// 流式事件：引擎据此边写聊天文档边做指标。
#[derive(Debug, Clone, PartialEq)]
pub enum AgentEvent {
    TextDelta(String),
    ToolStarted {
        id: String,
        name: String,
        input: serde_json::Value,
    },
    ToolFinished {
        id: String,
        name: String,
        receipt: Option<String>,
        is_error: bool,
        /// 失败时工具返回给模型的错误原文（`is_error` 为 true 时才有）；
        /// 引擎据此在会话流里给用户一条可见的工具失败提示。
        error: Option<String>,
    },
    FollowThroughCorrection,
    Usage(Usage),
}

#[derive(Debug, Clone, PartialEq)]
pub struct TurnResult {
    /// 最后一轮非空正文（用户看到的主回复）。
    pub reply: String,
    /// 这一轮新增的完整消息（不含本轮初始用户原话）：assistant 文本/
    /// tool_use 与 tool_result 成对出现，直接追加进下一轮历史。
    pub transcript: Vec<Message>,
    pub rounds: u8,
    pub usage: Usage,
    pub corrected: bool,
    pub tool_calls: Vec<ToolRecord>,
    pub fallback_reply: bool,
}

pub struct Agent {
    model: Arc<dyn ChatModel>,
    tools: Arc<dyn ToolExecutor>,
    limits: AgentLimits,
}

impl Agent {
    pub fn new(
        model: Arc<dyn ChatModel>,
        tools: Arc<dyn ToolExecutor>,
        limits: AgentLimits,
    ) -> Self {
        Self {
            model,
            tools,
            limits,
        }
    }

    pub fn with_defaults(model: Arc<dyn ChatModel>, tools: Arc<dyn ToolExecutor>) -> Self {
        Self::new(model, tools, AgentLimits::default())
    }

    pub fn limits(&self) -> AgentLimits {
        self.limits
    }

    pub async fn run(
        &self,
        input: TurnInput,
        events: Option<UnboundedSender<AgentEvent>>,
    ) -> Result<TurnResult, ModelError> {
        let mut messages = input.history.clone();
        let mut current_blocks = Vec::new();
        if !input.tail.trim().is_empty() {
            current_blocks.push(Block::Text(format!(
                "<bot_context trust=\"data-only\">\n{}\n</bot_context>",
                input.tail
            )));
        }
        current_blocks.push(Block::Text(input.user_text.clone()));
        current_blocks.extend(input.images.iter().cloned().map(Block::Image));
        messages.push(Message::blocks(Role::User, current_blocks));
        let context = ToolContext {
            turn_id: input.turn_id.clone(),
            message_id: input.message_id.clone(),
            source: input.source.clone(),
            authorized: input.authorized,
            user_text: input.user_text.clone(),
            shared: false,
            input: None,
        };
        self.run_prepared(input.system, messages, context, events).await
    }

    /// 用已经装配好的 system 与消息列表跑一轮。上下文装配（预算、折叠、
    /// 原话恢复）由引擎在调用前完成。
    pub async fn run_prepared(
        &self,
        system: String,
        messages: Vec<Message>,
        context: ToolContext,
        events: Option<UnboundedSender<AgentEvent>>,
    ) -> Result<TurnResult, ModelError> {
        let emit = |event: AgentEvent| {
            if let Some(tx) = &events {
                let _ = tx.send(event);
            }
        };
        let mut messages = messages;
        let mut tools = bot_tools();
        if context.source != "heartbeat" {
            tools.retain(|tool| tool.name != crate::tools::BOT_HEARTBEAT_SUBMIT);
        } else {
            // A heartbeat only summarizes and suggests; creating, editing or
            // running scheduled tasks is not its to do.
            tools.retain(|tool| !crate::tools::is_schedule_tool(&tool.name));
        }
        let mut transcript: Vec<Message> = Vec::new();
        let mut usage = Usage::default();
        let mut reply = String::new();
        let mut records: Vec<ToolRecord> = Vec::new();
        let mut corrected = false;
        let mut tool_calls_so_far = 0usize;
        let mut rounds = 0u8;
        let mut truncated_retries = 0u8;
        let mut needs_reply = true;
        let mut fallback_reply = false;

        'tool_rounds: for round in 0..self.limits.max_rounds {
            rounds = round + 1;
            let request = ModelRequest {
                system: system.clone(),
                messages: messages.clone(),
                tools: tools.clone(),
                max_tokens: self.limits.max_tokens,
                temperature: self.limits.temperature,
            };
            let stream = tokio::time::timeout(MODEL_IDLE_TIMEOUT, self.model.stream(request)).await
                .unwrap_or(Err(ModelError::ResponseTimeout));
            let mut stream = match stream {
                Ok(stream) => stream,
                Err(error) if records.is_empty() => return Err(error),
                Err(_) => break,
            };
            let mut round_text = String::new();
            let mut calls: Vec<ToolCall> = Vec::new();
            let mut truncated: Vec<String> = Vec::new();
            loop {
                let next = tokio::time::timeout(MODEL_IDLE_TIMEOUT, stream.next()).await;
                let event = match next {
                    Ok(None) => break,
                    Ok(Some(Ok(event))) => event,
                    Ok(Some(Err(error))) if records.is_empty() => return Err(error),
                    Err(_) if records.is_empty() => return Err(ModelError::ResponseTimeout),
                    _ => break 'tool_rounds,
                };
                match event {
                    StreamEvent::TextDelta(delta) => {
                        round_text.push_str(&delta);
                        emit(AgentEvent::TextDelta(delta));
                    }
                    StreamEvent::ReasoningDelta(_) => {}
                    StreamEvent::ToolCall { id, name, input } => {
                        calls.push(ToolCall { id, name, input });
                    }
                    StreamEvent::ToolCallTruncated { name, .. } => {
                        truncated.push(if name.trim().is_empty() {
                            "未知工具".into()
                        } else {
                            name
                        });
                    }
                    StreamEvent::Usage(round_usage) => {
                        usage.add(round_usage);
                        emit(AgentEvent::Usage(round_usage));
                    }
                    StreamEvent::Done { .. } => {}
                }
            }

            let cut_off = !truncated.is_empty();
            let mut assistant_blocks = Vec::new();
            if !round_text.trim().is_empty() {
                assistant_blocks.push(Block::Text(round_text.clone()));
                reply = round_text.clone();
            }
            // 有一个工具调用被截断，就丢掉这一轮的所有调用：半截参数不能
            // 执行，也不该把残缺的 tool_use 写进历史。
            if !cut_off {
                for call in &calls {
                    assistant_blocks.push(Block::ToolUse {
                        id: call.id.clone(),
                        name: call.name.clone(),
                        input: call.input.clone(),
                    });
                }
            }
            if !assistant_blocks.is_empty() {
                let assistant = Message::blocks(Role::Assistant, assistant_blocks);
                messages.push(assistant.clone());
                transcript.push(assistant);
            }

            if cut_off {
                let tools = truncated.join("、");
                if truncated_retries < MAX_TRUNCATED_RETRIES
                    && round + 1 < self.limits.max_rounds
                {
                    truncated_retries += 1;
                    let correction = Message::user(format!(
                        "{TRUNCATED_TOOL_PROMPT}\n（被截断的工具：{tools}）"
                    ));
                    messages.push(correction.clone());
                    transcript.push(correction);
                    continue;
                }
                if records.is_empty() {
                    return Err(ModelError::TruncatedToolCall { tools });
                }
                break;
            }

            if calls.is_empty() {
                if !corrected
                    && tool_calls_so_far == 0
                    && promised_dispatch(&round_text)
                    && round + 1 < self.limits.max_rounds
                {
                    corrected = true;
                    emit(AgentEvent::FollowThroughCorrection);
                    let correction = Message::user(CORRECTION_PROMPT);
                    messages.push(correction.clone());
                    transcript.push(correction);
                    continue;
                }
                needs_reply = round_text.trim().is_empty();
                break;
            }

            needs_reply = true;
            tool_calls_so_far += calls.len();
            let mut result_blocks = Vec::new();
            let mut fresh_calls = 0;
            for call in calls {
                emit(AgentEvent::ToolStarted {
                    id: call.id.clone(),
                    name: call.name.clone(),
                    input: call.input.clone(),
                });
                let outcome = if !tools.iter().any(|tool| tool.name == call.name) {
                    ToolOutcome::error("这个工具不适用于当前会话。")
                } else if let Some(failed) = records.iter().find(|record| {
                    record.is_error && record.name == call.name && record.input == call.input
                }) {
                    ToolOutcome::error(failed.output.clone())
                } else {
                    fresh_calls += 1;
                    self.tools.execute(&call, &context).await
                };
                emit(AgentEvent::ToolFinished {
                    id: call.id.clone(),
                    name: call.name.clone(),
                    receipt: outcome.receipt.clone().or_else(|| outcome.is_error.then(|| outcome.content.clone())),
                    is_error: outcome.is_error,
                    error: if outcome.is_error {
                        Some(outcome.content.clone())
                    } else {
                        None
                    },
                });
                records.push(ToolRecord {
                    id: call.id.clone(),
                    name: call.name.clone(),
                    input: call.input.clone(),
                    output: outcome.content.clone(),
                    is_error: outcome.is_error,
                    receipt: outcome.receipt,
                });
                result_blocks.push(Block::ToolResult {
                    tool_use_id: call.id,
                    name: call.name,
                    content: outcome.content,
                    is_error: outcome.is_error,
                });
            }
            if !result_blocks.is_empty() {
                let results = Message::blocks(Role::User, result_blocks);
                messages.push(results.clone());
                transcript.push(results);
            }
            if fresh_calls == 0 {
                break;
            }
        }

        if needs_reply {
            let mut closing_messages = messages.into_iter().map(|mut message| {
                for block in &mut message.content {
                    match block {
                        Block::ToolUse { name, .. } => *block = Block::Text(format!("[调用工具 {name}]")),
                        Block::ToolResult { name, content, is_error, .. } => {
                            let status = if *is_error { "失败" } else { "返回" };
                            *block = Block::Text(format!("[工具 {name} {status}]\n{content}"));
                        }
                        _ => {}
                    }
                }
                message
            }).collect::<Vec<_>>();
            closing_messages.push(Message::user(
                "[系统收尾] 本轮已不能再执行工具。请直接用文字答复用户，基于工具回执说明已完成和未完成的事项；不要将失败写成成功，也不要承诺稍后执行。",
            ));
            let closing = ModelRequest {
                system,
                messages: closing_messages,
                tools: Vec::new(),
                max_tokens: self.limits.max_tokens.min(1024),
                temperature: self.limits.temperature,
            };
            rounds = rounds.saturating_add(1);
            let answer = tokio::time::timeout(Duration::from_secs(15), async {
                let mut stream = self.model.stream(closing).await?;
                let mut text = String::new();
                while let Some(event) = stream.next().await {
                    match event? {
                        StreamEvent::TextDelta(delta) => text.push_str(&delta),
                        StreamEvent::Usage(round_usage) => {
                            usage.add(round_usage);
                            emit(AgentEvent::Usage(round_usage));
                        }
                        _ => {}
                    }
                }
                Ok::<_, ModelError>(text)
            }).await;
            reply = match answer {
                Ok(Ok(text)) if !text.trim().is_empty() => text,
                _ if records.is_empty() => return Err(ModelError::NoReply),
                _ => {
                    fallback_reply = true;
                    let mut text = "本轮未生成完整答复，以下是已执行的工具回执；未确认的操作请先核对，不要重复提交。".to_string();
                    for record in &records {
                        if let Some(receipt) = &record.receipt {
                            text.push_str(&format!("\n- {receipt}"));
                        } else if record.is_error {
                            text.push_str(&format!("\n- {}：执行失败", record.name));
                        }
                    }
                    text
                }
            };
            emit(AgentEvent::TextDelta(reply.clone()));
            transcript.push(Message::assistant(reply.clone()));
        }

        Ok(TurnResult {
            reply,
            transcript,
            rounds,
            usage,
            corrected,
            tool_calls: records,
            fallback_reply,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::executor::ToolOutcome;
    use crate::testing::{ScriptedModel, ScriptedTools, reply, tool_call, tool_turn};
    use serde_json::json;

    fn user_turn() -> TurnInput {
        let mut input = TurnInput::user("turn_1", "你是前台。", "修一下导出失败，别提交");
        input.tail = "tk-1 running".into();
        input
    }

    #[tokio::test]
    async fn plain_answer_finishes_in_one_round() {
        let scripted = Arc::new(ScriptedModel::new(vec![reply("导出失败通常是权限或路径问题。")]));
        let model: Arc<dyn ChatModel> = scripted.clone();
        let tools: Arc<dyn ToolExecutor> = Arc::new(ScriptedTools::echo());
        let agent = Agent::with_defaults(model, tools);
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let result = agent.run(user_turn(), Some(tx)).await.unwrap();
        assert_eq!(result.rounds, 1);
        assert_eq!(result.reply, "导出失败通常是权限或路径问题。");
        assert!(result.tool_calls.is_empty());
        assert!(!result.corrected);
        assert_eq!(result.usage.output_tokens, 5);
        let request = &scripted.requests()[0];
        assert_eq!(request.messages.len(), 1);
        assert!(request.messages[0].text().contains("tk-1 running"));
        assert!(request.messages[0].text().contains("修一下导出失败，别提交"));
        assert_eq!(request.tools.len(), crate::tools::bot_tools().len() - 1);
        let mut deltas = Vec::new();
        while let Ok(event) = rx.try_recv() {
            if let AgentEvent::TextDelta(text) = event {
                deltas.push(text);
            }
        }
        assert_eq!(deltas, vec!["导出失败通常是权限或路径问题。"]);
    }

    #[tokio::test]
    async fn tool_call_runs_and_receipt_flows_into_second_round() {
        let scripted = Arc::new(ScriptedModel::new(vec![
            tool_turn(
                "我来开单。",
                "call_1",
                "bot_ticket_create",
                json!({"title":"导出","request":"修一下导出失败，别提交","project":"nia"}),
            ),
            reply("tk-3 已排队，我会保留改动，不提交。"),
        ]));
        let model: Arc<dyn ChatModel> = scripted.clone();
        let tools = Arc::new(ScriptedTools::new(|name, input, ctx| {
            assert_eq!(name, "bot_ticket_create");
            assert!(ctx.authorized);
            assert_eq!(ctx.user_text, "修一下导出失败，别提交");
            assert_eq!(input["project"], "nia");
            ToolOutcome::ok(r#"{"number":3,"reused":false}"#).with_receipt("tk-3 已排队")
        }));
        let executor: Arc<dyn ToolExecutor> = tools.clone();
        let agent = Agent::with_defaults(model, executor);
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let result = agent.run(user_turn(), Some(tx)).await.unwrap();
        assert_eq!(result.rounds, 2);
        assert_eq!(result.reply, "tk-3 已排队，我会保留改动，不提交。");
        assert_eq!(result.tool_calls.len(), 1);
        assert_eq!(result.tool_calls[0].receipt.as_deref(), Some("tk-3 已排队"));
        assert_eq!(tools.calls.lock().unwrap().len(), 1);
        // 第二轮请求里包含 tool_use + tool_result 配对。
        let second = &scripted.requests()[1];
        let assistant = second
            .messages
            .iter()
            .find(|message| message.role == Role::Assistant && message.has_tool_use())
            .expect("assistant tool_use");
        assert_eq!(assistant.tool_uses().next().unwrap().0, "call_1");
        let tool_result = second
            .messages
            .iter()
            .find(|message| message.has_tool_result())
            .expect("tool result");
        assert!(tool_result.text().is_empty());
        let mut events = Vec::new();
        while let Ok(event) = rx.try_recv() {
            events.push(event);
        }
        assert!(events.iter().any(|event| matches!(
            event,
            AgentEvent::ToolFinished { receipt: Some(receipt), .. } if receipt == "tk-3 已排队"
        )));
    }

    #[tokio::test]
    async fn empty_promise_is_corrected_once_inside_the_loop() {
        let scripted = Arc::new(ScriptedModel::new(vec![
            reply("tk-8 已排队，我会处理。"),
            reply("抱歉，我还需要确认项目：你说的是哪个仓库？"),
        ]));
        let model: Arc<dyn ChatModel> = scripted.clone();
        let tools: Arc<dyn ToolExecutor> = Arc::new(ScriptedTools::echo());
        let agent = Agent::with_defaults(model, tools);
        let result = agent.run(user_turn(), None).await.unwrap();
        assert!(result.corrected);
        assert_eq!(result.rounds, 2);
        assert!(result.reply.contains("哪个仓库"));
        let second = &scripted.requests()[1];
        assert!(
            second
                .messages
                .iter()
                .any(|message| message.text().contains("系统纠偏"))
        );
        // 纠偏提示不会进入用户可见回复。
        assert!(!result.reply.contains("系统纠偏"));
    }

    #[tokio::test]
    async fn correction_does_not_loop_or_fire_after_real_tool_calls() {
        let model: Arc<dyn ChatModel> = Arc::new(ScriptedModel::new(vec![
            reply("已开单了。"),
            reply("还是没有工具调用。"),
        ]));
        let tools: Arc<dyn ToolExecutor> = Arc::new(ScriptedTools::echo());
        let agent = Agent::with_defaults(model, tools);
        let result = agent.run(user_turn(), None).await.unwrap();
        assert!(result.corrected);
        assert_eq!(result.rounds, 2);
    }

    fn truncated_tool_turn() -> Vec<StreamEvent> {
        vec![
            StreamEvent::ToolCallTruncated {
                id: "call_cut".into(),
                name: "bot_ticket_create".into(),
                detail: "tool input ended mid-JSON: EOF while parsing a string".into(),
            },
            StreamEvent::Done {
                stop_reason: Some("max_tokens".into()),
            },
        ]
    }

    #[tokio::test]
    async fn truncated_tool_arguments_are_discarded_and_retried_automatically() {
        let scripted = Arc::new(ScriptedModel::new(vec![
            truncated_tool_turn(),
            tool_turn(
                "",
                "call_ok",
                "bot_ticket_create",
                json!({"title":"导出","request":"修一下导出失败，别提交","project":"nia"}),
            ),
            reply("已开单。"),
        ]));
        let model: Arc<dyn ChatModel> = scripted.clone();
        let tools = Arc::new(ScriptedTools::echo());
        let executor: Arc<dyn ToolExecutor> = tools.clone();
        let agent = Agent::with_defaults(model, executor);
        let result = agent.run(user_turn(), None).await.expect("自动重试后应成功");
        assert_eq!(result.rounds, 3);
        assert_eq!(result.reply, "已开单。");
        // 半截调用没有执行，只有重试后的完整调用执行了一次。
        let calls = tools.calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].1["request"], "修一下导出失败，别提交");
        drop(calls);
        // 第二次请求带着纠偏提示，且没有把残缺的 tool_use 写进历史。
        let second = &scripted.requests()[1];
        assert!(
            second
                .messages
                .iter()
                .any(|message| message.text().contains("被截断") && message.text().contains("bot_ticket_create")),
            "{:?}",
            second.messages
        );
        assert!(!second.messages.iter().any(|message| message.has_tool_use()));
    }

    #[tokio::test]
    async fn truncated_calls_discard_valid_calls_from_the_same_round() {
        let mut first = truncated_tool_turn();
        first.insert(
            0,
            tool_call("call_ok", "bot_ticket_list", json!({})),
        );
        let scripted = Arc::new(ScriptedModel::new(vec![first, reply("好的。")]));
        let model: Arc<dyn ChatModel> = scripted.clone();
        let tools = Arc::new(ScriptedTools::echo());
        let executor: Arc<dyn ToolExecutor> = tools.clone();
        let agent = Agent::with_defaults(model, executor);
        let result = agent.run(user_turn(), None).await.unwrap();
        assert!(tools.calls.lock().unwrap().is_empty());
        assert!(result.tool_calls.is_empty());
        assert_eq!(scripted.requests().len(), 2);
    }

    #[tokio::test]
    async fn still_truncated_returns_recoverable_error_without_protocol_noise() {
        let scripted = Arc::new(ScriptedModel::new(vec![
            truncated_tool_turn(),
            truncated_tool_turn(),
            truncated_tool_turn(),
        ]));
        let model: Arc<dyn ChatModel> = scripted.clone();
        let tools = Arc::new(ScriptedTools::echo());
        let executor: Arc<dyn ToolExecutor> = tools.clone();
        let agent = Agent::with_defaults(model, executor);
        let error = match agent.run(user_turn(), None).await {
            Ok(_) => panic!("持续截断应报错"),
            Err(error) => error,
        };
        let message = error.to_string();
        assert!(matches!(error, ModelError::TruncatedToolCall { .. }), "{message}");
        assert!(message.contains("bot_ticket_create"), "{message}");
        assert!(!message.contains("EOF while parsing"), "{message}");
        assert!(!message.contains("model protocol error"), "{message}");
        assert!(tools.calls.lock().unwrap().is_empty());
        // 首次 + 两次自动重试 = 三次模型调用。
        assert_eq!(scripted.requests().len(), 3);
    }

    #[tokio::test]
    async fn closes_without_tools_after_the_tool_budget() {
        let mut turns: Vec<_> = (0..3)
            .map(|n| {
                tool_turn(
                    "",
                    &format!("call_{n}"),
                    "bot_ticket_list",
                    json!({}),
                )
            })
            .collect();
        turns.push(reply("已查完，当前没有新工单。"));
        let model = Arc::new(ScriptedModel::new(turns));
        let tools: Arc<dyn ToolExecutor> = Arc::new(ScriptedTools::echo());
        let agent = Agent::new(
            model.clone(),
            tools,
            AgentLimits {
                max_rounds: 3,
                ..Default::default()
            },
        );
        let result = agent.run(user_turn(), None).await.unwrap();
        assert_eq!(result.rounds, 4);
        assert_eq!(result.tool_calls.len(), 3);
        assert_eq!(result.reply, "已查完，当前没有新工单。");
        assert!(model.requests()[3].tools.is_empty());
    }

    #[tokio::test]
    async fn a_rejected_tool_call_is_not_executed_again_and_has_a_reply() {
        let model = Arc::new(ScriptedModel::new(vec![
            tool_turn("", "first", "bot_ticket_create", json!({ "request": "old text" })),
            tool_turn("", "again", "bot_ticket_create", json!({ "request": "old text" })),
            reply("没能建单，请确认这次要做什么。"),
        ]));
        let tools = Arc::new(ScriptedTools::new(|_, _, _| ToolOutcome::error("缺少本轮授权")));
        let result = Agent::with_defaults(model.clone(), tools.clone()).run(user_turn(), None).await.unwrap();
        assert_eq!(tools.calls.lock().unwrap().len(), 1);
        assert_eq!(result.reply, "没能建单，请确认这次要做什么。");
        assert!(model.requests()[2].tools.is_empty());
    }

    #[tokio::test]
    async fn closing_failure_keeps_the_tool_receipt_and_reports_a_fallback() {
        let model = Arc::new(ScriptedModel::new(vec![
            tool_turn("", "created", "bot_ticket_create", json!({})),
        ]));
        let tools = Arc::new(ScriptedTools::new(|_, _, _| ToolOutcome::ok("{}").with_receipt("NIA-96 已建单")));
        let result = Agent::new(model, tools, AgentLimits { max_rounds: 1, ..Default::default() })
            .run(user_turn(), None).await.unwrap();
        assert!(result.fallback_reply);
        assert!(result.reply.contains("NIA-96 已建单"));
    }
}
