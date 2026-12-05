//! What the `nia` app/CLI and the `nia-engine` background engine share
//! that needs the engine: its env-resolved configuration, the allocator, the
//! MCP bridge agents run, the background engine's entry point, and the
//! subcommands that run the engine's code here (`nia_cli::EngineCommand`).
//! The command line itself, paths, logging and the rest are `nia_cli`'s.

#[cfg(target_os = "macos")]
pub mod allocator;
pub mod auth_cli;
pub mod background;
pub mod crash;
pub mod engine_commands;
pub mod ipc_cli;
pub mod mcp_cli;
pub mod plugin_cli;

pub use engine_commands::run_engine_command;
pub use nia_cli::{
    DEFAULT_RELAY_URL, init_logging, long_running_setup, open_log_file, paths, relay_url_from_env,
};

/// mimalloc, macOS only: libmalloc never returns the streaming churn's
/// high-water pages, so transient allocation became permanent RSS
/// (docs/memory-plan.md §1). Pinned to mimalloc v2 in the workspace manifest —
/// the crate's default v3 has the same pathology (churn retained as permanent
/// RSS, ~6x glibc's growth on identical workloads, no idle recovery). Linux
/// measured flat on glibc, so it keeps the system allocator. Its regions are
/// tagged as heap, not GPU memory ([`allocator`]).
#[cfg(target_os = "macos")]
#[global_allocator]
static ALLOC: allocator::Allocator = allocator::Allocator;

/// The env-resolved engine configuration shared by `headless`, `login`,
/// `logout`, and `status` — one resolution so the CLI auth commands always
/// operate on the exact session the daemon will load.
pub fn engine_config_from_env() -> nia_engine::EngineConfig {
    // (Every way an engine starts here resolves its configuration first.)
    #[cfg(target_os = "macos")]
    nia_engine::heap::set_trim(allocator::trim);
    // Dev-mode bearer (NIA_PAIRING=0): an explicit token enables sync.
    let edge_token = nia_env::var("EDGE_TOKEN");
    nia_engine::EngineConfig {
        data_dir: paths::data_dir(),
        edge_url: relay_url_from_env(),
        ipc_port: nia_cli::ipc_port_from_env(),
        default_harness: harness_from_env(),
        // A paired device's group wins; NIA_ORG_ID (dev default "dev-org")
        // scopes the workspace room otherwise.
        org_id: nia_env::var("ORG_ID"),
        edge_token,
    }
}

/// The engine's configuration as a *client* sees it: the port the engine
/// in that data dir actually serves on (it may have moved to the next free
/// one when something else held the one it asked for), not the one it
/// asked for.
pub fn client_config_from_env() -> nia_engine::EngineConfig {
    let mut config = engine_config_from_env();
    config.ipc_port = nia_cli::served_ipc_port(&config.data_dir, config.ipc_port);
    config
}

/// `NIA_HARNESS` (kebab-case id) picks the default harness for chats without a
/// config row — `mock` powers the e2e smoke; default `claude-code`.
pub fn harness_from_env() -> nia_engine::HarnessId {
    match nia_env::var("HARNESS").as_deref().map(str::trim) {
        Some("mock") => nia_engine::HarnessId::Mock,
        Some("codex") => nia_engine::HarnessId::Codex,
        Some("cursor") => nia_engine::HarnessId::Cursor,
        Some("devin") => nia_engine::HarnessId::Devin,
        Some("grok") => nia_engine::HarnessId::Grok,
        Some("hermes") => nia_engine::HarnessId::Hermes,
        Some("pi") => nia_engine::HarnessId::Pi,
        Some("antigravity") => nia_engine::HarnessId::Antigravity,
        Some("muse") => nia_engine::HarnessId::Muse,
        _ => nia_engine::HarnessId::ClaudeCode,
    }
}

/// `nia mcp`: one bridge per agent session, and it only relays — stdio
/// requests out to the engine over IPC and replies back. Two workers keep a
/// burst of parallel tool calls (large replies to encode) close to per-core
/// speed without a worker per core in every agent's bridge.
pub fn run_mcp() -> anyhow::Result<()> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let mut config = nia_mcp::McpConfig::from_env();
    // The engine's IPC bearer lives in its data dir (the injected
    // NIA_IPC_TOKEN_FILE wins when present).
    config.data_dir.get_or_insert_with(paths::data_dir);
    // The port the engine serves on: it may have moved to the next free
    // one when something else held the one it asked for, and says which
    // in its data dir.
    if let Some(dir) = &config.data_dir {
        config.ipc_port = nia_cli::served_ipc_port(dir, config.ipc_port);
    }
    runtime.block_on(nia_mcp::run(config))
}
