//! Nia 的原生前台（Native FrontDesk）。
//!
//! 这个 crate 只负责「和用户说话的那一层」：拼模型请求、跑一个有限轮次的
//! Agent Loop、执行 Bot 专属工具、折叠过长的历史。它不读仓库、不改文件、
//! 不跑 shell —— 写代码和排查交给 harness 驱动的 worker。
//!
//! 纯逻辑，不依赖引擎和存储：模型通过 [`ChatModel`] 注入，工具通过
//! [`ToolExecutor`] 注入，测试里用 [`testing::ScriptedModel`] 驱动。

pub mod agent;
pub mod context;
pub mod executor;
pub mod follow_through;
pub mod history;
pub mod metrics;
pub mod model;
pub mod pricing;
pub mod provider;
pub mod retry;
pub mod sse;
pub mod testing;
pub mod tools;

pub use agent::{Agent, AgentEvent, AgentLimits, TurnInput, TurnResult};
pub use context::{ContextBudget, ContextLayers, ContextStats, assemble, estimate_tokens};
pub use executor::{ToolContext, ToolExecutor, ToolOutcome};
pub use history::{Checkpoint, compact, extract_anchors, prune_tool_results};
pub use metrics::{
    LatencyPercentiles, LatencySummary, TurnMetrics, percentiles, summarize, summarize_turns,
};
pub use retry::RetryingModel;
pub use model::{
    Block, ChatModel, InlineImage, Message, ModelError, ModelRequest, ModelStream, Role,
    StreamEvent, ToolSpec, Usage,
};
pub use tools::{ToolCall, ToolRecord, bot_tools, verify_quote};
pub use pricing::estimate_cost_usd;
