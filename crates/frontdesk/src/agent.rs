//! 有限轮次的 Agent Loop。
//!
//! 一轮用户输入最多触发 `max_rounds` 次模型调用。模型可以直接流式回答，
//! 也可以调用前台工具（进程内执行，拿到回执后立刻产出事件）。若模型空口
//! 承诺「已开单」却一个工具都没调，追加一次纠偏再给它一轮。

use std::sync::Arc;

use futures::StreamExt;
use tokio::sync::mpsc::UnboundedSender;

use crate::executor::{ToolContext, ToolExecutor};
use crate::follow_through::{CORRECTION_PROMPT, promised_dispatch};
use crate::model::{
    Block, ChatModel, InlineImage, Message, ModelError, ModelRequest, Role, StreamEvent, Usage,
};
use crate::tools::{ToolCall, ToolRecord, bot_tools};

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
            max_tokens: 2048,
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
        let tools = bot_tools();
        let mut transcript: Vec<Message> = Vec::new();
        let mut usage = Usage::default();
        let mut reply = String::new();
        let mut records: Vec<ToolRecord> = Vec::new();
        let mut corrected = false;
        let mut tool_calls_so_far = 0usize;
        let mut rounds = 0u8;

        for round in 0..self.limits.max_rounds {
            rounds = round + 1;
            let request = ModelRequest {
                system: system.clone(),
                messages: messages.clone(),
                tools: tools.clone(),
                max_tokens: self.limits.max_tokens,
                temperature: self.limits.temperature,
            };
            let mut stream = self.model.stream(request).await?;
            let mut round_text = String::new();
            let mut calls: Vec<ToolCall> = Vec::new();
            while let Some(event) = stream.next().await {
                match event? {
                    StreamEvent::TextDelta(delta) => {
                        round_text.push_str(&delta);
                        emit(AgentEvent::TextDelta(delta));
                    }
                    StreamEvent::ReasoningDelta(_) => {}
                    StreamEvent::ToolCall { id, name, input } => {
                        calls.push(ToolCall { id, name, input });
                    }
                    StreamEvent::Usage(round_usage) => {
                        usage.add(round_usage);
                        emit(AgentEvent::Usage(round_usage));
                    }
                    StreamEvent::Done { .. } => {}
                }
            }

            let mut assistant_blocks = Vec::new();
            if !round_text.trim().is_empty() {
                assistant_blocks.push(Block::Text(round_text.clone()));
                reply = round_text.clone();
            }
            for call in &calls {
                assistant_blocks.push(Block::ToolUse {
                    id: call.id.clone(),
                    name: call.name.clone(),
                    input: call.input.clone(),
                });
            }
            if !assistant_blocks.is_empty() {
                let assistant = Message::blocks(Role::Assistant, assistant_blocks);
                messages.push(assistant.clone());
                transcript.push(assistant);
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
                break;
            }

            tool_calls_so_far += calls.len();
            let mut result_blocks = Vec::new();
            for call in calls {
                emit(AgentEvent::ToolStarted {
                    id: call.id.clone(),
                    name: call.name.clone(),
                    input: call.input.clone(),
                });
                let outcome = self.tools.execute(&call, &context).await;
                emit(AgentEvent::ToolFinished {
                    id: call.id.clone(),
                    name: call.name.clone(),
                    receipt: outcome.receipt.clone(),
                    is_error: outcome.is_error,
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
        }

        Ok(TurnResult {
            reply,
            transcript,
            rounds,
            usage,
            corrected,
            tool_calls: records,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::executor::ToolOutcome;
    use crate::testing::{ScriptedModel, ScriptedTools, reply, tool_turn};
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
        assert_eq!(request.tools.len(), crate::tools::bot_tools().len());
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

    #[tokio::test]
    async fn stops_at_max_rounds() {
        let turns: Vec<_> = (0..4)
            .map(|n| {
                tool_turn(
                    "",
                    &format!("call_{n}"),
                    "bot_ticket_list",
                    json!({}),
                )
            })
            .collect();
        let model: Arc<dyn ChatModel> = Arc::new(ScriptedModel::new(turns));
        let tools: Arc<dyn ToolExecutor> = Arc::new(ScriptedTools::echo());
        let agent = Agent::new(
            model,
            tools,
            AgentLimits {
                max_rounds: 3,
                ..Default::default()
            },
        );
        let result = agent.run(user_turn(), None).await.unwrap();
        assert_eq!(result.rounds, 3);
        assert_eq!(result.tool_calls.len(), 3);
    }
}
