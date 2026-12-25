//! 工具执行接口：前台循环只认这个 trait，引擎在进程内实现它。

use async_trait::async_trait;

use crate::tools::ToolCall;

/// 当前轮次的上下文。`user_text` 是这一轮真正的用户原话（事件回合为空），
/// 工具用它做原话校验；`authorized` 为 false 时（notice/回报回合）不能派单。
#[derive(Debug, Clone, Default)]
pub struct ToolContext {
    pub turn_id: String,
    pub message_id: String,
    pub source: String,
    pub authorized: bool,
    pub user_text: String,
    /// 群聊/共享场景：记忆检索不召回私人偏好。
    pub shared: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ToolOutcome {
    /// 作为 tool_result 回给模型的文本（通常是 JSON）。
    pub content: String,
    pub is_error: bool,
    /// 给用户看的即时回执（例如「tk-8 已排队」）；有就立刻上屏，不等第二轮。
    pub receipt: Option<String>,
}

impl ToolOutcome {
    pub fn ok(content: impl Into<String>) -> Self {
        Self {
            content: content.into(),
            is_error: false,
            receipt: None,
        }
    }

    pub fn error(content: impl Into<String>) -> Self {
        Self {
            content: content.into(),
            is_error: true,
            receipt: None,
        }
    }

    pub fn with_receipt(mut self, receipt: impl Into<String>) -> Self {
        self.receipt = Some(receipt.into());
        self
    }
}

#[async_trait]
pub trait ToolExecutor: Send + Sync {
    async fn execute(&self, call: &ToolCall, context: &ToolContext) -> ToolOutcome;
}
