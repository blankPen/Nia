//! nia-mcp — a Model Context Protocol server over the running engine.
//!
//! `nia mcp` speaks MCP (JSON-RPC 2.0, newline-delimited) on stdin/stdout
//! and proxies every tool into the engine's localhost IPC — the same
//! `nia_rpc` WebSocket the headed app and `nia sync` dial. Nothing here
//! talks to the edge or touches the filesystem: the engine stays the single
//! authority for chats, devices, projects, and the command plane.
//!
//! The server is hand-rolled rather than an SDK: the MCP surface a stdio
//! tool server needs is five methods (`initialize`, `ping`, `tools/list`,
//! `tools/call`, and the `initialized` notification), and the repo already
//! owns JSON-RPC framing for the Codex and ACP drivers. Zero new crates.
//!
//! When the engine launches a harness it can inject this server into the
//! agent's MCP config with `NIA_CHAT_ID` / `NIA_DEVICE_ID` in the
//! environment. Every send from such an agent is then attributed to its
//! originating chat, and a chat can never message itself.

pub mod cli;
pub mod http;
mod jsonrpc;
pub mod pool;
pub mod proxy;
mod tools;
mod transcript;
mod nia;

pub use http::{ExternalMcpProxy, ExternalProxyRequest, ExternalProxyResponse};
pub use jsonrpc::{cli_instructions, serve_stdio};
pub use pool::{
    ExternalMcpPool, PoolFuture, PooledCallResult, PooledServerInfo, PooledToolSchema,
    PooledToolSummary,
};
pub use tools::{
    AuthenticatedToolDispatch, BlockingWaitObserver, ListedTool, ToolDef, ToolDispatchObserver,
    Tools,
};
pub use transcript::{RenderOptions, RenderedMessage, render_entries};
pub use nia::{Delegation, Origin, Nia};

/// How `nia mcp` finds the engine and who it speaks for.
#[derive(Debug, Clone)]
pub struct McpConfig {
    /// Loopback IPC port of the engine to proxy (`NIA_IPC_PORT`, default 28654).
    pub ipc_port: u16,
    /// The engine's data dir, whose `ipc-token-agent` authenticates the IPC
    /// dial (`NIA_DATA_DIR`; the `nia` binary fills in its default). The
    /// token itself is resolved at every dial — the `NIA_IPC_TOKEN_FILE`
    /// the engine injects, else `{data_dir}/ipc-token-agent`, never the
    /// app's full token — so a long-lived server follows the engine across
    /// restarts and reaches only what its tools need.
    pub data_dir: Option<std::path::PathBuf>,
    /// The chat whose agent spawned this server, when injected by the engine.
    pub origin: Origin,
}

impl McpConfig {
    /// Resolve from the process environment: `NIA_IPC_PORT` /
    /// `NIA_DATA_DIR` for the engine, `NIA_CHAT_ID` / `NIA_DEVICE_ID`
    /// for the originating chat. The first two also read the legacy
    /// `NIA_` names (crates/env).
    pub fn from_env() -> Self {
        let ipc_port = nia_env::var("IPC_PORT")
            .and_then(|p| p.parse().ok())
            .unwrap_or(28654);
        Self {
            ipc_port,
            data_dir: nia_env::var("DATA_DIR")
                .filter(|dir| !dir.is_empty())
                .map(std::path::PathBuf::from),
            origin: Origin::from_env(),
        }
    }
}

/// Run the MCP server on this process's stdin/stdout until stdin closes.
pub async fn run(config: McpConfig) -> anyhow::Result<()> {
    let nia = Nia::new(config.ipc_port, config.data_dir, config.origin);
    let tools = Tools::new(std::sync::Arc::new(nia));
    serve_stdio(std::sync::Arc::new(tools)).await
}
