//! Bot storage on this device.
//!
//! A Bot is a folder (`<store>/bots/<folder>/` with `SOUL.md`, `MEMORY.md`,
//! `memory/`, `history.jsonl` and `home/`) plus one ledger row. The folder is
//! the human-readable truth; the ledger is only an index, so the two are
//! opened here together and handed out as one thing.
//!
//! The ledger is per scope: a local engine keeps `bots.sqlite3` under its
//! local profile root, a synced one under the account's root. Bots are not
//! synced across devices in this phase.

pub mod dispatch;
pub mod host;
pub mod prompt;
pub mod reporter;
pub mod scheduler;
pub mod watcher;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use nia_bot::{BotStore, StoreError};

use crate::EngineError;

/// The ledger and the folders beside it.
#[derive(Clone)]
pub struct BotHost {
    store: Arc<BotStore>,
    root: PathBuf,
}

impl std::fmt::Debug for BotHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BotHost")
            .field("root", &self.root)
            .finish_non_exhaustive()
    }
}

impl BotHost {
    /// Open the ledger under `store_root` and make sure the Bot folders
    /// exist. A ledger that can't be opened is fatal for the engine: without
    /// it no Bot can be created, and silently continuing would lose tickets.
    pub fn open(store_root: &Path) -> Result<Self, EngineError> {
        let store = BotStore::open(store_root.join("bots.sqlite3"))
            .map_err(|error| EngineError::Other(format!("open bot ledger: {error}")))?;
        let store = Arc::new(store);
        let root = store_root.join("bots");
        std::fs::create_dir_all(&root)?;
        Ok(Self { store, root })
    }

    /// The ledger (`bots.sqlite3`).
    pub fn store(&self) -> &BotStore {
        &self.store
    }

    /// Where Bot folders live (`<store_root>/bots/<folder>/`).
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Where one Bot's folder lives.
    pub fn folder(&self, folder: &str) -> PathBuf {
        self.root.join(folder)
    }
}

impl From<StoreError> for EngineError {
    fn from(error: StoreError) -> Self {
        EngineError::Other(error.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opening_the_host_makes_the_ledger_and_the_folders() {
        let dir = tempfile::tempdir().expect("temp dir");
        let host = BotHost::open(dir.path()).expect("open bot host");
        assert!(dir.path().join("bots.sqlite3").exists());
        assert!(host.root().is_dir());
        assert_eq!(host.folder("alpha"), host.root().join("alpha"));
    }
}

/// The services a Bot action needs, gathered so the same code serves the
/// engine core and the RPC seam (which holds the services, not the core).
///
/// Every field is a cheap clone of a shared handle.
#[derive(Clone)]
pub struct BotDeps {
    pub bot: BotHost,
    pub workspace: crate::WorkspaceHost,
    pub repos: crate::Repos,
    pub doc_host: crate::DocHost,
    pub sessions: crate::SessionsEngine,
}
