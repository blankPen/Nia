//! 模型侧的最小抽象：请求、消息、流式事件与 [`ChatModel`]。

use std::pin::Pin;

use async_trait::async_trait;
use futures::Stream;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// 一个可调用的工具。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    User,
    Assistant,
}

/// 一张内联进用户消息的图片：base64 原文 + 媒体类型。只活在转发的
/// 请求里，不写进轮次账本（`frontdesk.jsonl` 只存文本）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InlineImage {
    pub media_type: String,
    pub data: String,
}

impl InlineImage {
    pub fn new(media_type: impl Into<String>, data: impl Into<String>) -> Self {
        Self {
            media_type: media_type.into(),
            data: data.into(),
        }
    }
}

/// 消息里的一块内容。内部用统一的块表示，各家协议在 provider 层转换。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "camelCase")]
pub enum Block {
    Text(String),
    /// 模型可直接查看的图片（多模态 image 内容块）。
    Image(InlineImage),
    ToolUse {
        id: String,
        name: String,
        input: Value,
    },
    ToolResult {
        tool_use_id: String,
        name: String,
        content: String,
        is_error: bool,
    },
}

impl Block {
    pub fn text(&self) -> Option<&str> {
        match self {
            Block::Text(text) => Some(text),
            _ => None,
        }
    }

    pub fn is_tool_result(&self) -> bool {
        matches!(self, Block::ToolResult { .. })
    }

    pub fn is_tool_use(&self) -> bool {
        matches!(self, Block::ToolUse { .. })
    }

    pub fn image(&self) -> Option<&InlineImage> {
        match self {
            Block::Image(image) => Some(image),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Message {
    pub role: Role,
    pub content: Vec<Block>,
}

impl Message {
    pub fn user(text: impl Into<String>) -> Self {
        Self {
            role: Role::User,
            content: vec![Block::Text(text.into())],
        }
    }

    pub fn assistant(text: impl Into<String>) -> Self {
        Self {
            role: Role::Assistant,
            content: vec![Block::Text(text.into())],
        }
    }

    pub fn blocks(role: Role, content: Vec<Block>) -> Self {
        Self { role, content }
    }

    /// 非工具结果的纯文本，按出现顺序拼接。
    pub fn text(&self) -> String {
        self.content
            .iter()
            .filter_map(Block::text)
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub fn tool_uses(&self) -> impl Iterator<Item = (&str, &str, &Value)> {
        self.content.iter().filter_map(|block| match block {
            Block::ToolUse { id, name, input } => Some((id.as_str(), name.as_str(), input)),
            _ => None,
        })
    }

    pub fn has_tool_use(&self) -> bool {
        self.content.iter().any(Block::is_tool_use)
    }

    pub fn has_tool_result(&self) -> bool {
        self.content.iter().any(Block::is_tool_result)
    }
}

/// 发给模型的一次完整请求。
#[derive(Debug, Clone, PartialEq)]
pub struct ModelRequest {
    pub system: String,
    pub messages: Vec<Message>,
    pub tools: Vec<ToolSpec>,
    pub max_tokens: u32,
    pub temperature: Option<f32>,
}

impl ModelRequest {
    pub fn new(system: impl Into<String>, messages: Vec<Message>, tools: Vec<ToolSpec>) -> Self {
        Self {
            system: system.into(),
            messages,
            tools,
            max_tokens: 2048,
            temperature: None,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Usage {
    /// 输入 token（含缓存读取/写入，如果供应商这样报）。
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
}

impl Usage {
    pub fn add(&mut self, other: Usage) {
        self.input_tokens += other.input_tokens;
        self.output_tokens += other.output_tokens;
        self.cache_read_tokens += other.cache_read_tokens;
        self.cache_write_tokens += other.cache_write_tokens;
    }

    pub fn is_empty(&self) -> bool {
        self.input_tokens == 0
            && self.output_tokens == 0
            && self.cache_read_tokens == 0
            && self.cache_write_tokens == 0
    }

    /// 实际进入模型的新输入 token（输入总量减去缓存命中）。
    pub fn fresh_input(&self) -> u64 {
        self.input_tokens
            .saturating_sub(self.cache_read_tokens)
            .max(0)
    }
}

/// 流式事件。provider 负责把各家 SSE 归一成这些事件。
#[derive(Debug, Clone, PartialEq)]
pub enum StreamEvent {
    TextDelta(String),
    /// 推理/思考内容，不进入正文，也不计入首字。
    ReasoningDelta(String),
    /// 一个完整的工具调用（参数已拼好）。
    ToolCall {
        id: String,
        name: String,
        input: Value,
    },
    /// 工具调用的参数流被截断（输出达到长度上限、流中途结束等），拼不完整：
    /// 这条调用不执行，由 Agent 决定重试或给出可恢复的提示。
    ToolCallTruncated {
        id: String,
        name: String,
        detail: String,
    },
    Usage(Usage),
    Done {
        stop_reason: Option<String>,
    },
}

#[derive(Debug, thiserror::Error)]
pub enum ModelError {
    #[error("http error: {0}")]
    Http(String),
    #[error("model returned status {status}: {body}")]
    Status { status: u16, body: String },
    #[error("model protocol error: {0}")]
    Protocol(String),
    /// 模型回复在工具调用参数中途被截断，重试后仍未恢复。不是协议损坏，
    /// 而是可恢复的长度上限问题：调用方应提示用户重发或拆小请求。
    #[error("上一条回复在调用工具时因输出长度上限被截断，参数没有写完，因此没有执行任何工具（{tools}）。请重试，或把请求拆小后再发。")]
    TruncatedToolCall { tools: String },
    #[error("Bot 没有生成可见回复。请重试或换一种问法。")]
    NoReply,
    #[error("模型长时间没有返回内容，已结束等待。请核对已经执行的操作后再重试。")]
    ResponseTimeout,
    #[error("model is not configured: {0}")]
    Config(String),
}

pub type ModelStream = Pin<Box<dyn Stream<Item = Result<StreamEvent, ModelError>> + Send>>;

impl ModelError {
    /// 上下文超长（各家措辞不同），调用方可更激进折叠历史后重试一次。
    pub fn is_context_overflow(&self) -> bool {
        let text = self.to_string().to_lowercase();
        [
            "context length",
            "context window",
            "context_length_exceeded",
            "prompt is too long",
            "maximum context",
            "too many tokens",
            "input length and `max_tokens`",
            "request too large",
        ]
        .iter()
        .any(|needle| text.contains(needle))
    }
}

/// [`ModelError::is_context_overflow`] 的便捷形式。
pub fn is_context_overflow(error: &ModelError) -> bool {
    error.is_context_overflow()
}

#[async_trait]
pub trait ChatModel: Send + Sync {
    async fn stream(&self, request: ModelRequest) -> Result<ModelStream, ModelError>;

    /// 日志和指标里用的名字，不含凭据。
    fn name(&self) -> &str {
        "model"
    }
}
