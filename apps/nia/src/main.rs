//! nia — the command line with the engine linked in: `nia headless` runs
//! the engine alone, and the engine's other subcommands run here. It starts
//! local-only without credentials. `nia login` and `nia logout` select
//! the profile used by the next engine start without mutating a live runtime.
//!
//! The command line is `nia_cli`'s (shared with the engine helper and the
//! zgx interface). The desktop app is the zgx interface (apps/zgx), which
//! ships its own `nia`: this one opens no window.

use nia_cli::{Engines, Launch};

fn main() -> anyhow::Result<()> {
    // The engine runs its own executable as an agent's stdio MCP forwarder
    // (`nia headless`'s agents) and stateless agent CLI (`nia mcp tools|...`,
    // `nia tool ...`): first, before any setup, to stay tiny and ~2 ms fast.
    if std::env::args().nth(1).as_deref() == Some("mcp-proxy") {
        return nia_mcp::proxy::run();
    }
    if let Some(result) = nia_mcp::cli::try_fast_path() {
        return result;
    }
    match nia_cli::run(nia_update::current_version(), Engines::InProcess) {
        Launch::Done(result) => result,
        Launch::Engine(command) => nia_app::run_engine_command(command),
        #[cfg(target_os = "linux")]
        Launch::Appshot => anyhow::bail!("Appshots are the desktop app's: open Nia and use its shortcut"),
        Launch::Window { .. } => anyhow::bail!(
            "this `nia` has no window: open the Nia app, or run `nia headless` for the engine alone"
        ),
    }
}
