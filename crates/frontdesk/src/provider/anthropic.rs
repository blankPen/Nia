//! Anthropic Messages API（SSE + tool_use + prompt caching）。

use std::collections::{BTreeMap, VecDeque};

use async_trait::async_trait;
use futures::{StreamExt, stream};
use serde_json::{Value, json};

use crate::model::{
    Block, ChatModel, Message, ModelError, ModelRequest, ModelStream, Role, StreamEvent, Usage,
};
use crate::sse::{SseDecoder, SseEvent};

pub const ANTHROPIC_VERSION: &str = "2023-06-01";

#[derive(Debug, Clone)]
pub struct AnthropicModel {
    client: reqwest::Client,
    base_url: String,
    api_key: String,
    model: String,
    max_tokens: u32,
    cache: bool,
}

impl AnthropicModel {
    pub fn new(api_key: impl Into<String>, model: impl Into<String>) -> Self {
        Self {
            client: reqwest::Client::new(),
            base_url: "https://api.anthropic.com".into(),
            api_key: api_key.into(),
            model: model.into(),
            max_tokens: 2048,
            cache: true,
        }
    }

    pub fn with_base_url(mut self, base_url: impl Into<String>) -> Self {
        self.base_url = base_url.into();
        self
    }

    pub fn with_max_tokens(mut self, max_tokens: u32) -> Self {
        self.max_tokens = max_tokens;
        self
    }

    pub fn with_cache(mut self, cache: bool) -> Self {
        self.cache = cache;
        self
    }

    /// 组装请求体。稳定层（system + 工具定义）标缓存断点。
    pub fn build_body(&self, request: &ModelRequest) -> Value {
        let system = if self.cache && !request.system.is_empty() {
            json!([{
                "type": "text",
                "text": request.system,
                "cache_control": { "type": "ephemeral" }
            }])
        } else {
            json!(request.system)
        };
        let messages = to_anthropic_messages(&request.messages);
        let mut tools: Vec<Value> = request
            .tools
            .iter()
            .map(|tool| {
                json!({
                    "name": tool.name,
                    "description": tool.description,
                    "input_schema": tool.input_schema,
                })
            })
            .collect();
        if self.cache {
            if let Some(last) = tools.last_mut() {
                last["cache_control"] = json!({ "type": "ephemeral" });
            }
        }
        let mut body = json!({
            "model": self.model,
            "max_tokens": if request.max_tokens > 0 { request.max_tokens } else { self.max_tokens },
            "system": system,
            "messages": messages,
            "stream": true,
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

fn to_anthropic_messages(messages: &[Message]) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    for message in messages {
        let role = match message.role {
            Role::User => "user",
            Role::Assistant => "assistant",
        };
        let mut blocks: Vec<Value> = Vec::new();
        for block in &message.content {
            match block {
                Block::Text(text) if !text.is_empty() => {
                    blocks.push(json!({ "type": "text", "text": text }));
                }
                Block::Text(_) => {}
                Block::Image(image) => {
                    blocks.push(json!({
                        "type": "image",
                        "source": {
                            "type": "base64",
                            "media_type": image.media_type,
                            "data": image.data,
                        },
                    }));
                }
                Block::ToolUse { id, name, input } => {
                    blocks.push(json!({
                        "type": "tool_use",
                        "id": id,
                        "name": name,
                        "input": if input.is_null() { json!({}) } else { input.clone() },
                    }));
                }
                Block::ToolResult {
                    tool_use_id,
                    content,
                    is_error,
                    ..
                } => {
                    blocks.push(json!({
                        "type": "tool_result",
                        "tool_use_id": tool_use_id,
                        "content": content,
                        "is_error": is_error,
                    }));
                }
            }
        }
        if blocks.is_empty() {
            continue;
        }
        // Anthropic 要求角色交替：相邻同角色块合并进上一条。
        if let Some(last) = out.last_mut()
            && last["role"] == role
        {
            if let Some(content) = last["content"].as_array_mut() {
                content.extend(blocks);
                continue;
            }
        }
        out.push(json!({ "role": role, "content": blocks }));
    }
    out
}

#[derive(Debug, Default)]
struct PendingCall {
    id: String,
    name: String,
    args: String,
}

/// 把 Anthropic 的流式事件增量转换成本 crate 的统一事件。
#[derive(Debug, Default)]
pub struct AnthropicParser {
    calls: BTreeMap<u64, PendingCall>,
    usage: Usage,
    stop_reason: Option<String>,
    finished: bool,
}

impl AnthropicParser {
    pub fn push_event(&mut self, event: &SseEvent) -> Result<Vec<StreamEvent>, ModelError> {
        let data: Value = match serde_json::from_str(&event.data) {
            Ok(value) => value,
            Err(_) if event.data.trim().is_empty() => return Ok(Vec::new()),
            Err(error) => {
                return Err(ModelError::Protocol(format!(
                    "anthropic event is not JSON: {error}"
                )));
            }
        };
        let kind = event
            .event
            .as_deref()
            .or_else(|| data.get("type").and_then(Value::as_str))
            .unwrap_or_default();
        let mut out = Vec::new();
        match kind {
            "message_start" => {
                if let Some(usage) = data.pointer("/message/usage") {
                    self.usage.input_tokens = usage
                        .get("input_tokens")
                        .and_then(Value::as_u64)
                        .unwrap_or(self.usage.input_tokens);
                    self.usage.cache_read_tokens = usage
                        .get("cache_read_input_tokens")
                        .and_then(Value::as_u64)
                        .unwrap_or(0);
                    self.usage.cache_write_tokens = usage
                        .get("cache_creation_input_tokens")
                        .and_then(Value::as_u64)
                        .unwrap_or(0);
                    self.usage.output_tokens = usage
                        .get("output_tokens")
                        .and_then(Value::as_u64)
                        .unwrap_or(0);
                }
            }
            "content_block_start" => {
                let index = data.get("index").and_then(Value::as_u64).unwrap_or(0);
                let block = data.get("content_block").cloned().unwrap_or(Value::Null);
                match block.get("type").and_then(Value::as_str) {
                    Some("tool_use") => {
                        let id = block
                            .get("id")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string();
                        let name = block
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string();
                        let args = block
                            .get("input")
                            .filter(|input| input.as_object().is_some_and(|map| !map.is_empty()))
                            .map(|input| input.to_string())
                            .unwrap_or_default();
                        self.calls.insert(index, PendingCall { id, name, args });
                    }
                    Some("text") => {
                        if let Some(text) = block.get("text").and_then(Value::as_str)
                            && !text.is_empty()
                        {
                            out.push(StreamEvent::TextDelta(text.to_string()));
                        }
                    }
                    _ => {}
                }
            }
            "content_block_delta" => {
                let index = data.get("index").and_then(Value::as_u64).unwrap_or(0);
                let delta = data.get("delta").cloned().unwrap_or(Value::Null);
                match delta.get("type").and_then(Value::as_str) {
                    Some("text_delta") => {
                        if let Some(text) = delta.get("text").and_then(Value::as_str)
                            && !text.is_empty()
                        {
                            out.push(StreamEvent::TextDelta(text.to_string()));
                        }
                    }
                    Some("thinking_delta") => {
                        if let Some(text) = delta.get("thinking").and_then(Value::as_str)
                            && !text.is_empty()
                        {
                            out.push(StreamEvent::ReasoningDelta(text.to_string()));
                        }
                    }
                    Some("input_json_delta") => {
                        if let Some(partial) = delta.get("partial_json").and_then(Value::as_str)
                            && let Some(call) = self.calls.get_mut(&index)
                        {
                            call.args.push_str(partial);
                        }
                    }
                    _ => {}
                }
            }
            "content_block_stop" => {
                let index = data.get("index").and_then(Value::as_u64).unwrap_or(0);
                if let Some(call) = self.calls.remove(&index) {
                    out.push(decode_call(call, "tool input ended mid-JSON"));
                }
            }
            "message_delta" => {
                if let Some(reason) = data.pointer("/delta/stop_reason").and_then(Value::as_str) {
                    self.stop_reason = Some(reason.to_string());
                }
                if let Some(output) = data.pointer("/usage/output_tokens").and_then(Value::as_u64) {
                    self.usage.output_tokens = output;
                }
                if let Some(input) = data.pointer("/usage/input_tokens").and_then(Value::as_u64) {
                    self.usage.input_tokens = input;
                }
            }
            "message_stop" => {
                out.extend(self.finish());
            }
            "error" => {
                let message = data
                    .pointer("/error/message")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown anthropic stream error");
                return Err(ModelError::Protocol(message.to_string()));
            }
            _ => {}
        }
        Ok(out)
    }

    /// 流结束时补齐 Usage / Done；重复调用不会重复发射。没有等到
    /// `content_block_stop` 的工具块（流被掐断、输出到长度上限）也在这里
    /// 结算：参数完整就正常发出，否则标成截断交给 Agent 重试。
    pub fn finish(&mut self) -> Vec<StreamEvent> {
        let mut out = Vec::new();
        if self.finished {
            return out;
        }
        self.finished = true;
        for (_, call) in std::mem::take(&mut self.calls) {
            if !call.name.is_empty() || !call.args.trim().is_empty() {
                out.push(decode_call(call, "stream ended before the tool call finished"));
            }
        }
        if !self.usage.is_empty() {
            out.push(StreamEvent::Usage(self.usage));
        }
        out.push(StreamEvent::Done {
            stop_reason: self.stop_reason.clone(),
        });
        out
    }
}

/// 解析一条工具调用的参数。参数拼不完整（输出被 max_tokens 截断、流中途
/// 断开）不是协议错误：发成 [`StreamEvent::ToolCallTruncated`]，由 Agent
/// 丢弃这条半截调用并自动重试，而不是把整轮打成失败。
fn decode_call(call: PendingCall, detail: &str) -> StreamEvent {
    if call.args.trim().is_empty() {
        return StreamEvent::ToolCall {
            id: call.id,
            name: call.name,
            input: json!({}),
        };
    }
    match serde_json::from_str(&call.args) {
        Ok(input) => StreamEvent::ToolCall {
            id: call.id,
            name: call.name,
            input,
        },
        Err(error) => StreamEvent::ToolCallTruncated {
            id: call.id,
            name: call.name,
            detail: format!("{detail}: {error}"),
        },
    }
}

#[derive(Default)]
struct LiveState {
    decoder: SseDecoder,
    parser: AnthropicParser,
    pending: VecDeque<Result<StreamEvent, ModelError>>,
    finished: bool,
}

#[async_trait]
impl ChatModel for AnthropicModel {
    async fn stream(&self, request: ModelRequest) -> Result<ModelStream, ModelError> {
        let body = self.build_body(&request);
        let url = format!("{}/v1/messages", self.base_url.trim_end_matches('/'));
        let response = self
            .client
            .post(url)
            .header("x-api-key", &self.api_key)
            .header("anthropic-version", ANTHROPIC_VERSION)
            .header("content-type", "application/json")
            .json(&body)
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
                            match state.parser.push_event(&event) {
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
                        state
                            .pending
                            .extend(state.parser.finish().into_iter().map(Ok));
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
    use crate::sse::SseDecoder;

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
                            id: "toolu_1".into(),
                            name: "bot_ticket_create".into(),
                            input: json!({"title": "修导出"}),
                        },
                    ],
                ),
                Message::blocks(
                    Role::User,
                    vec![Block::ToolResult {
                        tool_use_id: "toolu_1".into(),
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
            max_tokens: 1024,
            temperature: None,
        }
    }

    #[test]
    fn image_blocks_become_anthropic_base64_image_blocks() {
        let model = AnthropicModel::new("key", "claude-sonnet");
        let image = crate::model::InlineImage::new("image/png", "iVBORw0KGgo=");
        let request = ModelRequest {
            system: "你是前台。".into(),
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
        let content = body["messages"][0]["content"].as_array().unwrap();
        assert_eq!(content[0]["type"], "text");
        assert_eq!(content[1]["type"], "image");
        assert_eq!(content[1]["source"]["type"], "base64");
        assert_eq!(content[1]["source"]["media_type"], "image/png");
        assert_eq!(content[1]["source"]["data"], "iVBORw0KGgo=");
    }

    #[test]
    fn body_marks_cache_breakpoints_and_converts_tool_blocks() {
        let model = AnthropicModel::new("key", "claude-sonnet").with_max_tokens(4096);
        let body = model.build_body(&sample_request());
        assert_eq!(body["model"], "claude-sonnet");
        assert_eq!(body["max_tokens"], 1024);
        assert_eq!(body["stream"], true);
        assert_eq!(body["system"][0]["cache_control"]["type"], "ephemeral");
        assert_eq!(body["tools"][0]["cache_control"]["type"], "ephemeral");
        let messages = body["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 3);
        assert_eq!(messages[1]["content"][1]["type"], "tool_use");
        assert_eq!(messages[2]["content"][0]["type"], "tool_result");
        assert_eq!(messages[2]["content"][0]["tool_use_id"], "toolu_1");
    }

    #[test]
    fn parses_text_tool_call_usage_and_done_from_sse() {
        let sse = concat!(
            "event: message_start\n",
            "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":120,\"output_tokens\":1,\"cache_read_input_tokens\":80,\"cache_creation_input_tokens\":10}}}\n\n",
            "event: content_block_start\n",
            "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"好的，\"}}\n\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"我来开单。\"}}\n\n",
            "event: content_block_stop\n",
            "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
            "event: content_block_start\n",
            "data: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"tool_use\",\"id\":\"toolu_9\",\"name\":\"bot_ticket_create\",\"input\":{}}}\n\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"title\\\":\\\"修\"}}\n\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"导出\\\"}\"}}\n\n",
            "event: content_block_stop\n",
            "data: {\"type\":\"content_block_stop\",\"index\":1}\n\n",
            "event: message_delta\n",
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":42}}\n\n",
            "event: message_stop\n",
            "data: {\"type\":\"message_stop\"}\n\n",
        );
        let mut decoder = SseDecoder::default();
        let mut parser = AnthropicParser::default();
        let mut events = Vec::new();
        // 故意按小块喂，验证跨块拼装。
        for chunk in sse.as_bytes().chunks(17) {
            for event in decoder.push_bytes(chunk) {
                events.extend(parser.push_event(&event).unwrap());
            }
        }
        assert_eq!(
            events,
            vec![
                StreamEvent::TextDelta("好的，".into()),
                StreamEvent::TextDelta("我来开单。".into()),
                StreamEvent::ToolCall {
                    id: "toolu_9".into(),
                    name: "bot_ticket_create".into(),
                    input: json!({"title": "修导出"}),
                },
                StreamEvent::Usage(Usage {
                    input_tokens: 120,
                    output_tokens: 42,
                    cache_read_tokens: 80,
                    cache_write_tokens: 10,
                }),
                StreamEvent::Done {
                    stop_reason: Some("tool_use".into()),
                },
            ]
        );
        assert!(parser.finish().is_empty());
    }

    #[test]
    fn tool_input_truncated_at_max_tokens_becomes_truncated_event() {
        let sse = concat!(
            "event: content_block_start\n",
            "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"id\":\"toolu_7\",\"name\":\"bot_ticket_create\",\"input\":{}}}\n\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"title\\\":\\\"修导出\\\",\\\"brief\\\":\\\"写到一半\"}}\n\n",
            "event: content_block_stop\n",
            "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
            "event: message_delta\n",
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"max_tokens\"},\"usage\":{\"output_tokens\":2048}}\n\n",
            "event: message_stop\n",
            "data: {\"type\":\"message_stop\"}\n\n",
        );
        let mut decoder = SseDecoder::default();
        let mut parser = AnthropicParser::default();
        let mut events = Vec::new();
        for event in decoder.push_bytes(sse.as_bytes()) {
            events.extend(parser.push_event(&event).expect("截断不该是协议错误"));
        }
        assert!(
            events.iter().any(|event| matches!(
                event,
                StreamEvent::ToolCallTruncated { id, name, .. }
                    if id == "toolu_7" && name == "bot_ticket_create"
            )),
            "{events:?}"
        );
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, StreamEvent::ToolCall { .. })),
            "半截参数不能当成工具调用发出：{events:?}"
        );
        assert!(events.iter().any(|event| matches!(
            event,
            StreamEvent::Done { stop_reason } if stop_reason.as_deref() == Some("max_tokens")
        )));
    }

    #[test]
    fn stream_cut_before_block_stop_still_reports_truncated_call() {
        let mut parser = AnthropicParser::default();
        let start = SseEvent {
            event: Some("content_block_start".into()),
            data: json!({"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"toolu_8","name":"bot_ticket_create","input":{}}}).to_string(),
        };
        let delta = SseEvent {
            event: Some("content_block_delta".into()),
            data: json!({"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{\"title\":\"半截"}}).to_string(),
        };
        assert!(parser.push_event(&start).unwrap().is_empty());
        assert!(parser.push_event(&delta).unwrap().is_empty());
        // 流在 content_block_stop 之前结束（连接断开 / 上游掐断）。
        let events = parser.finish();
        assert!(
            events.iter().any(|event| matches!(
                event,
                StreamEvent::ToolCallTruncated { name, .. } if name == "bot_ticket_create"
            )),
            "{events:?}"
        );
    }

    #[test]
    fn stream_error_becomes_protocol_error() {
        let mut parser = AnthropicParser::default();
        let error = parser
            .push_event(&SseEvent {
                event: Some("error".into()),
                data: json!({"type":"error","error":{"message":"overloaded"}}).to_string(),
            })
            .unwrap_err();
        assert!(error.to_string().contains("overloaded"));
    }
}
