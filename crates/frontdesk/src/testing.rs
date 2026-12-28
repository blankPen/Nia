//! 测试替身：脚本化模型与记录请求的工具箱。引擎的集成测试也用它。

use std::collections::VecDeque;
use std::sync::Mutex;

use async_trait::async_trait;
use futures::stream;
use serde_json::Value;

use crate::executor::{ToolContext, ToolExecutor, ToolOutcome};
use crate::model::{ChatModel, ModelError, ModelRequest, ModelStream, StreamEvent};
use crate::tools::ToolCall;

/// 按顺序吐出预先写好的事件序列，并记下每次收到的请求。
#[derive(Default)]
pub struct ScriptedModel {
    turns: Mutex<VecDeque<Vec<StreamEvent>>>,
    requests: Mutex<Vec<ModelRequest>>,
    name: String,
}

impl ScriptedModel {
    pub fn new(turns: Vec<Vec<StreamEvent>>) -> Self {
        Self {
            turns: Mutex::new(turns.into()),
            requests: Mutex::new(Vec::new()),
            name: "scripted".into(),
        }
    }

    pub fn named(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    pub fn requests(&self) -> Vec<ModelRequest> {
        self.requests.lock().unwrap().clone()
    }
}

#[async_trait]
impl ChatModel for ScriptedModel {
    async fn stream(&self, request: ModelRequest) -> Result<ModelStream, ModelError> {
        self.requests.lock().unwrap().push(request);
        let next = self
            .turns
            .lock()
            .unwrap()
            .pop_front()
            .ok_or_else(|| ModelError::Protocol("scripted model ran out of turns".into()))?;
        Ok(Box::pin(stream::iter(next.into_iter().map(Ok))))
    }

    fn name(&self) -> &str {
        &self.name
    }
}

/// 一个回合的简写：若干文本增量 + 可选工具调用 + Usage + Done。
pub fn reply(text: &str) -> Vec<StreamEvent> {
    vec![
        StreamEvent::TextDelta(text.to_string()),
        StreamEvent::Usage(crate::model::Usage {
            input_tokens: 10,
            output_tokens: 5,
            ..Default::default()
        }),
        StreamEvent::Done {
            stop_reason: Some("end_turn".into()),
        },
    ]
}

pub fn tool_call(id: &str, name: &str, input: Value) -> StreamEvent {
    StreamEvent::ToolCall {
        id: id.to_string(),
        name: name.to_string(),
        input,
    }
}

pub fn tool_turn(text: &str, id: &str, name: &str, input: Value) -> Vec<StreamEvent> {
    let mut events = Vec::new();
    if !text.is_empty() {
        events.push(StreamEvent::TextDelta(text.to_string()));
    }
    events.push(tool_call(id, name, input));
    events.push(StreamEvent::Done {
        stop_reason: Some("tool_use".into()),
    });
    events
}

/// 记录每次调用的工具执行器；`respond` 决定返回内容。
pub struct ScriptedTools {
    pub calls: Mutex<Vec<(String, Value, ToolContext)>>,
    responder: Box<dyn Fn(&str, &Value, &ToolContext) -> ToolOutcome + Send + Sync>,
}

impl ScriptedTools {
    pub fn new<F>(responder: F) -> Self
    where
        F: Fn(&str, &Value, &ToolContext) -> ToolOutcome + Send + Sync + 'static,
    {
        Self {
            calls: Mutex::new(Vec::new()),
            responder: Box::new(responder),
        }
    }

    pub fn echo() -> Self {
        Self::new(|name, input, _| {
            ToolOutcome::ok(format!("{{\"tool\":\"{name}\",\"input\":{input}}}"))
        })
    }
}

#[async_trait]
impl ToolExecutor for ScriptedTools {
    async fn execute(&self, call: &ToolCall, context: &ToolContext) -> ToolOutcome {
        self.calls
            .lock()
            .unwrap()
            .push((call.name.clone(), call.input.clone(), context.clone()));
        (self.responder)(&call.name, &call.input, context)
    }
}
