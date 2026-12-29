//! OpenAI Chat Completions（及所有 OpenAI 兼容端点：OpenRouter、DeepSeek、
//! 本地 Ollama / llama.cpp 等）。流式 + 函数工具调用。

use std::collections::{BTreeMap, VecDeque};

use async_trait::async_trait;
use futures::{StreamExt, stream};
use serde_json::{Value, json};

use crate::model::{
    Block, ChatModel, Message, ModelError, ModelRequest, ModelStream, Role, StreamEvent, Usage,
};
use crate::sse::{SseDecoder, SseEvent};

#[derive(Debug, Clone)]
pub struct OpenAiCompatModel {
    client: reqwest::Client,
    base_url: String,
    api_key: Option<String>,
    model: String,
    max_tokens: u32,
}

/// 指向官方 OpenAI 端点的同实现；本地/第三方端点用 [`OpenAiCompatModel`]。
pub type OpenAiModel = OpenAiCompatModel;

impl OpenAiCompatModel {
    pub fn new(
        api_key: impl Into<String>,
        model: impl Into<String>,
        base_url: impl Into<String>,
    ) -> Self {
        Self {
            client: reqwest::Client::new(),
            base_url: base_url.into(),
            api_key: Some(api_key.into()),
            model: model.into(),
            max_tokens: 2048,
        }
    }

    /// 本地模型端点（无需 API key）。
    pub fn local(model: impl Into<String>, base_url: impl Into<String>) -> Self {
        Self {
            client: reqwest::Client::new(),
            base_url: base_url.into(),
            api_key: None,
            model: model.into(),
            max_tokens: 2048,
        }
    }

    pub fn with_max_tokens(mut self, max_tokens: u32) -> Self {
        self.max_tokens = max_tokens;
        self
    }

    pub fn build_body(&self, request: &ModelRequest) -> Value {
        let mut messages: Vec<Value> = Vec::new();
        if !request.system.is_empty() {
            messages.push(json!({ "role": "system", "content": request.system }));
        }
        messages.extend(to_openai_messages(&request.messages));
        let tools: Vec<Value> = request
            .tools
            .iter()
            .map(|tool| {
                json!({
                    "type": "function",
                    "function": {
                        "name": tool.name,
                        "description": tool.description,
                        "parameters": tool.input_schema,
                    }
                })
            })
            .collect();
        let mut body = json!({
            "model": self.model,
            "messages": messages,
            "stream": true,
            "stream_options": { "include_usage": true },
            "max_tokens": if request.max_tokens > 0 { request.max_tokens } else { self.max_tokens },
        });
        if !tools.is_empty() {
            body["tools"] = json!(tools);
        }
        if let Some(temperature) = request.temperature {
            body["temperature"] = json!(temperature);
        }
        body
    }
}

fn to_openai_messages(messages: &[Message]) -> Vec<Value> {
    let mut out = Vec::new();
    for message in messages {
        match message.role {
            Role::Assistant => {
                let text = message.text();
                let calls: Vec<Value> = message
                    .content
                    .iter()
                    .filter_map(|block| match block {
                        Block::ToolUse { id, name, input } => Some(json!({
                            "id": id,
                            "type": "function",
                            "function": {
                                "name": name,
                                "arguments": input.to_string(),
                            }
                        })),
                        _ => None,
                    })
                    .collect();
                let mut row = json!({ "role": "assistant" });
                if text.is_empty() {
                    row["content"] = Value::Null;
                } else {
                    row["content"] = json!(text);
                }
                if !calls.is_empty() {
                    row["tool_calls"] = json!(calls);
                }
                if row["content"].is_null() && calls.is_empty() {
                    continue;
                }
                out.push(row);
            }
            Role::User => {
                // 工具结果必须紧跟 assistant 的 tool_calls，各自一条 tool 消息。
                for block in &message.content {
                    if let Block::ToolResult {
                        tool_use_id,
                        content,
                        ..
                    } = block
                    {
                        out.push(json!({
                            "role": "tool",
                            "tool_call_id": tool_use_id,
                            "content": content,
                        }));
                    }
                }
                let text = message.text();
                let images: Vec<&crate::model::InlineImage> = message
                    .content
                    .iter()
                    .filter_map(Block::image)
                    .collect();
                if images.is_empty() {
                    if !text.is_empty() {
                        out.push(json!({ "role": "user", "content": text }));
                    }
                } else {
                    // 带图的消息用 content parts：文本 + data URL 形式的 image_url。
                    let mut parts = Vec::new();
                    if !text.is_empty() {
                        parts.push(json!({ "type": "text", "text": text }));
                    }
                    for image in images {
                        parts.push(json!({
                            "type": "image_url",
                            "image_url": {
                                "url": format!("data:{};base64,{}", image.media_type, image.data),
                            },
                        }));
                    }
                    out.push(json!({ "role": "user", "content": parts }));
                }
            }
        }
    }
    out
}

#[derive(Debug, Default)]
struct PendingCall {
    id: String,
    name: String,
    args: String,
}

#[derive(Debug, Default)]
pub struct OpenAiParser {
    calls: BTreeMap<u64, PendingCall>,
    usage: Usage,
    finish_reason: Option<String>,
    finished: bool,
}

impl OpenAiParser {
    /// 处理一条 `data:` 载荷（不含 `data:` 前缀）。
    pub fn push_data(&mut self, data: &str) -> Result<Vec<StreamEvent>, ModelError> {
        let data = data.trim();
        if data.is_empty() {
            return Ok(Vec::new());
        }
        if data == "[DONE]" {
            return self.finish();
        }
        let value: Value = serde_json::from_str(data)
            .map_err(|error| ModelError::Protocol(format!("openai chunk is not JSON: {error}")))?;
        if let Some(error) = value.get("error") {
            let message = error
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("unknown provider error");
            return Err(ModelError::Protocol(message.to_string()));
        }
        let mut out = Vec::new();
        if let Some(usage) = value.get("usage").filter(|usage| !usage.is_null()) {
            self.usage.input_tokens = usage
                .get("prompt_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(self.usage.input_tokens);
            self.usage.output_tokens = usage
                .get("completion_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(self.usage.output_tokens);
            self.usage.cache_read_tokens = usage
                .pointer("/prompt_tokens_details/cached_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0);
        }
        let Some(choice) = value.pointer("/choices/0") else {
            return Ok(out);
        };
        if let Some(delta) = choice.get("delta") {
            if let Some(text) = delta.get("content").and_then(Value::as_str)
                && !text.is_empty()
            {
                out.push(StreamEvent::TextDelta(text.to_string()));
            }
            if let Some(text) = delta
                .get("reasoning_content")
                .or_else(|| delta.get("reasoning"))
                .and_then(Value::as_str)
                && !text.is_empty()
            {
                out.push(StreamEvent::ReasoningDelta(text.to_string()));
            }
            if let Some(calls) = delta.get("tool_calls").and_then(Value::as_array) {
                for call in calls {
                    let index = call.get("index").and_then(Value::as_u64).unwrap_or(0);
                    let slot = self.calls.entry(index).or_default();
                    if let Some(id) = call.get("id").and_then(Value::as_str)
                        && !id.is_empty()
                    {
                        slot.id = id.to_string();
                    }
                    if let Some(name) = call.pointer("/function/name").and_then(Value::as_str)
                        && !name.is_empty()
                    {
                        slot.name.push_str(name);
                    }
                    if let Some(args) = call.pointer("/function/arguments").and_then(Value::as_str) {
                        slot.args.push_str(args);
                    }
                }
            }
        }
        if let Some(reason) = choice.get("finish_reason").and_then(Value::as_str) {
            self.finish_reason = Some(reason.to_string());
            out.extend(self.flush_calls()?);
        }
        Ok(out)
    }

    /// 把攒齐的工具调用发出去。参数拼不完整（`finish_reason: "length"` 截断、
    /// 流中途断开）不是协议错误：发成 [`StreamEvent::ToolCallTruncated`]，
    /// 由 Agent 丢弃并自动重试，不把整轮打成失败。
    fn flush_calls(&mut self) -> Result<Vec<StreamEvent>, ModelError> {
        let calls = std::mem::take(&mut self.calls);
        let mut out = Vec::new();
        for (_, call) in calls {
            if call.name.is_empty() {
                continue;
            }
            if call.args.trim().is_empty() {
                out.push(StreamEvent::ToolCall {
                    id: call.id,
                    name: call.name,
                    input: json!({}),
                });
                continue;
            }
            match serde_json::from_str(&call.args) {
                Ok(input) => out.push(StreamEvent::ToolCall {
                    id: call.id,
                    name: call.name,
                    input,
                }),
                Err(error) => out.push(StreamEvent::ToolCallTruncated {
                    id: call.id,
                    name: call.name,
                    detail: format!("tool arguments ended mid-JSON: {error}"),
                }),
            }
        }
        Ok(out)
    }

    pub fn finish(&mut self) -> Result<Vec<StreamEvent>, ModelError> {
        if self.finished {
            return Ok(Vec::new());
        }
        self.finished = true;
        let mut out = self.flush_calls()?;
        if !self.usage.is_empty() {
            out.push(StreamEvent::Usage(self.usage));
        }
        out.push(StreamEvent::Done {
            stop_reason: self.finish_reason.clone(),
        });
        Ok(out)
    }
}

#[derive(Default)]
struct LiveState {
    decoder: SseDecoder,
    parser: OpenAiParser,
    pending: VecDeque<Result<StreamEvent, ModelError>>,
    finished: bool,
}

#[async_trait]
impl ChatModel for OpenAiCompatModel {
    async fn stream(&self, request: ModelRequest) -> Result<ModelStream, ModelError> {
        let body = self.build_body(&request);
        let url = format!(
            "{}/chat/completions",
            self.base_url.trim_end_matches('/')
        );
        let mut builder = self
            .client
            .post(url)
            .header("content-type", "application/json")
            .json(&body);
        if let Some(key) = &self.api_key {
            builder = builder.header("authorization", format!("Bearer {key}"));
        }
        let response = builder
            .send()
            .await
            .map_err(|error| ModelError::Http(error.to_string()))?;
        if !response.status().is_success() {
            let status = response.status().as_u16();
            let body = response.text().await.unwrap_or_default();
            return Err(ModelError::Status {
                status,
                body: body.chars().take(2000).collect(),
            });
        }
        let bytes = response.bytes_stream();
        let state = LiveState::default();
        let out = stream::unfold((bytes, state), |(mut bytes, mut state)| async move {
            loop {
                if let Some(item) = state.pending.pop_front() {
                    return Some((item, (bytes, state)));
                }
                if state.finished {
                    return None;
                }
                match bytes.next().await {
                    Some(Ok(chunk)) => {
                        for event in state.decoder.push_bytes(&chunk) {
                            let events = match event {
                                SseEvent { data, .. } => state.parser.push_data(&data),
                            };
                            match events {
                                Ok(events) => {
                                    state.pending.extend(events.into_iter().map(Ok));
                                }
                                Err(error) => {
                                    state.finished = true;
                                    return Some((Err(error), (bytes, state)));
                                }
                            }
                        }
                    }
                    Some(Err(error)) => {
                        state.finished = true;
                        return Some((
                            Err(ModelError::Http(error.to_string())),
                            (bytes, state),
                        ));
                    }
                    None => {
                        state.finished = true;
                        match state.parser.finish() {
                            Ok(events) => {
                                state.pending.extend(events.into_iter().map(Ok));
                            }
                            Err(error) => {
                                return Some((Err(error), (bytes, state)));
                            }
                        }
                        if let Some(item) = state.pending.pop_front() {
                            return Some((item, (bytes, state)));
                        }
                        return None;
                    }
                }
            }
        });
        Ok(Box::pin(out))
    }

    fn name(&self) -> &str {
        &self.model
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ToolSpec;

    fn sample_request() -> ModelRequest {
        ModelRequest {
            system: "你是前台。".into(),
            messages: vec![
                Message::user("修一下导出失败，别提交"),
                Message::blocks(
                    Role::Assistant,
                    vec![
                        Block::Text("我来开单。".into()),
                        Block::ToolUse {
                            id: "call_1".into(),
                            name: "bot_ticket_create".into(),
                            input: json!({"title":"修导出"}),
                        },
                    ],
                ),
                Message::blocks(
                    Role::User,
                    vec![Block::ToolResult {
                        tool_use_id: "call_1".into(),
                        name: "bot_ticket_create".into(),
                        content: "{\"number\":3}".into(),
                        is_error: false,
                    }],
                ),
            ],
            tools: vec![ToolSpec {
                name: "bot_ticket_create".into(),
                description: "开单".into(),
                input_schema: json!({"type":"object"}),
            }],
            max_tokens: 512,
            temperature: Some(0.2),
        }
    }

    #[test]
    fn user_images_become_image_url_content_parts() {
        let model = OpenAiCompatModel::new("sk-test", "gpt-x", "https://api.openai.com/v1");
        let image = crate::model::InlineImage::new("image/png", "iVBORw0KGgo=");
        let request = ModelRequest {
            system: String::new(),
            messages: vec![Message::blocks(
                Role::User,
                vec![
                    Block::Text("这个入口能删吗？".into()),
                    Block::Image(image),
                ],
            )],
            tools: vec![],
            max_tokens: 512,
            temperature: None,
        };
        let body = model.build_body(&request);
        let messages = body["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0]["role"], "user");
        let parts = messages[0]["content"].as_array().unwrap();
        assert_eq!(parts[0]["type"], "text");
        assert_eq!(parts[0]["text"], "这个入口能删吗？");
        assert_eq!(parts[1]["type"], "image_url");
        assert_eq!(
            parts[1]["image_url"]["url"],
            "data:image/png;base64,iVBORw0KGgo="
        );
    }

    #[test]
    fn body_uses_chat_completions_shape() {
        let model = OpenAiCompatModel::new("sk-test", "gpt-x", "https://api.openai.com/v1");
        let body = model.build_body(&sample_request());
        assert_eq!(body["model"], "gpt-x");
        assert_eq!(body["stream"], true);
        assert_eq!(body["stream_options"]["include_usage"], true);
        assert_eq!(body["tools"][0]["type"], "function");
        assert_eq!(body["tools"][0]["function"]["name"], "bot_ticket_create");
        let messages = body["messages"].as_array().unwrap();
        assert_eq!(messages[0]["role"], "system");
        assert_eq!(messages[2]["role"], "assistant");
        assert_eq!(messages[2]["tool_calls"][0]["id"], "call_1");
        assert_eq!(messages[2]["tool_calls"][0]["function"]["arguments"], "{\"title\":\"修导出\"}");
        assert_eq!(messages[3]["role"], "tool");
        assert_eq!(messages[3]["tool_call_id"], "call_1");
    }

    #[test]
    fn parses_streamed_text_tool_call_usage_and_done() {
        let lines = [
            json!({"choices":[{"index":0,"delta":{"role":"assistant","content":"好的，"},"finish_reason":null}]}),
            json!({"choices":[{"index":0,"delta":{"content":"我来开单。"},"finish_reason":null}]}),
            json!({"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"call_9","type":"function","function":{"name":"bot_ticket_create","arguments":"{\"title\":\"修"}}]},"finish_reason":null}]}),
            json!({"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"arguments":"导出\"}"}}]},"finish_reason":null}]}),
            json!({"choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}]}),
        ];
        let usage_line = json!({"choices":[],"usage":{"prompt_tokens":90,"completion_tokens":12,"prompt_tokens_details":{"cached_tokens":40}}});
        let mut parser = OpenAiParser::default();
        let mut events = Vec::new();
        for line in lines {
            events.extend(parser.push_data(&line.to_string()).unwrap());
        }
        events.extend(parser.push_data(&usage_line.to_string()).unwrap());
        events.extend(parser.push_data("[DONE]").unwrap());
        assert_eq!(
            events,
            vec![
                StreamEvent::TextDelta("好的，".into()),
                StreamEvent::TextDelta("我来开单。".into()),
                StreamEvent::ToolCall {
                    id: "call_9".into(),
                    name: "bot_ticket_create".into(),
                    input: json!({"title":"修导出"}),
                },
                StreamEvent::Usage(Usage {
                    input_tokens: 90,
                    output_tokens: 12,
                    cache_read_tokens: 40,
                    cache_write_tokens: 0,
                }),
                StreamEvent::Done {
                    stop_reason: Some("tool_calls".into()),
                },
            ]
        );
        assert!(parser.finish().unwrap().is_empty());
    }

    #[test]
    fn truncated_tool_arguments_surface_as_truncated_not_protocol_error() {
        let mut parser = OpenAiParser::default();
        let chunk = "{\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"c\",\"function\":{\"name\":\"bot_ticket_create\",\"arguments\":\"{\\\"brief\\\":\\\"写了一半\"}}]}}]}";
        let _ = parser.push_data(chunk).unwrap();
        // finish_reason=length：输出到长度上限，参数 JSON 没写完。
        let events = parser
            .push_data("{\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"length\"}]}")
            .expect("截断不是协议错误");
        assert!(
            matches!(
                events.as_slice(),
                [StreamEvent::ToolCallTruncated { id, name, detail }]
                    if id == "c" && name == "bot_ticket_create" && detail.contains("mid-JSON")
            ),
            "{events:?}"
        );
        assert!(parser.calls.is_empty());
    }
}
