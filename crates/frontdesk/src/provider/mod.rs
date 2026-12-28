//! 模型供应商适配器：把统一请求转成各家协议，再把 SSE 归一成事件。

pub mod anthropic;
pub mod openai;

pub use anthropic::AnthropicModel;
pub use openai::{OpenAiCompatModel, OpenAiModel};
