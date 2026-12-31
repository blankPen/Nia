//! 工具执行接口：前台循环只认这个 trait，引擎在进程内实现它。

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use nia_proto::{UserInputAnswer, UserInputQuestion};
use tokio::sync::oneshot;

use crate::tools::ToolCall;

/// The run's bridge for asking the person a question: the host injects it
/// into `ToolContext`, the tool sends questions and awaits the answers the
/// person actually picked or typed. No answers (empty list or dropped
/// sender) means the person closed the questions or the run stopped waiting.
pub type AskUserFn = Arc<
    dyn Fn(Vec<UserInputQuestion>) -> oneshot::Receiver<Vec<UserInputAnswer>> + Send + Sync,
>;

/// Per-run input bridge: the ask function plus the answers the person gave
/// mid-turn. Each answer is user input for the rest of the turn, so tools
/// that verify a verbatim user quote see it alongside `user_text`.
#[derive(Clone)]
pub struct InputBridge {
    ask: AskUserFn,
    answers: Arc<Mutex<Vec<String>>>,
}

impl std::fmt::Debug for InputBridge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InputBridge")
            .field("answers", &self.answers.lock().map(|v| v.clone()).unwrap_or_default())
            .finish_non_exhaustive()
    }
}

impl InputBridge {
    pub fn new(ask: AskUserFn) -> Self {
        Self { ask, answers: Arc::new(Mutex::new(Vec::new())) }
    }

    /// Send the questions to the person and wait for their answer.
    pub fn ask(&self, questions: Vec<UserInputQuestion>) -> oneshot::Receiver<Vec<UserInputAnswer>> {
        (self.ask)(questions)
    }

    /// Remember words the person picked/typed as an answer in this turn.
    pub fn record_answer(&self, text: impl Into<String>) {
        let text = text.into();
        if text.trim().is_empty() {
            return;
        }
        if let Ok(mut answers) = self.answers.lock() {
            answers.push(text);
        }
    }

    pub fn answers(&self) -> Vec<String> {
        self.answers.lock().map(|answers| answers.clone()).unwrap_or_default()
    }
}

/// 当前轮次的上下文。`user_text` 是这一轮真正的用户原话（事件回合为空），
/// 工具用它做原话校验；`authorized` 为 false 时（notice/回报回合）不能派单。
/// `input` 是本轮向用户提问并等待回答的通道；用户点选/键入的回答会记入
/// [`ToolContext::user_words`]，成为本轮的用户输入。
#[derive(Debug, Clone, Default)]
pub struct ToolContext {
    pub turn_id: String,
    pub message_id: String,
    pub source: String,
    pub authorized: bool,
    pub user_text: String,
    /// 群聊/共享场景：记忆检索不召回私人偏好。
    pub shared: bool,
    pub input: Option<InputBridge>,
}

impl ToolContext {
    /// 本轮用户说过的全部文字：原始原话加上进行中提问的回答。原话校验与
    /// 授权判断用这个，而不是只看最初的 `user_text`。
    pub fn user_words(&self) -> String {
        let mut out = self.user_text.clone();
        if let Some(input) = &self.input {
            for answer in input.answers() {
                if !out.is_empty() {
                    out.push('\n');
                }
                out.push_str(&answer);
            }
        }
        out
    }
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
