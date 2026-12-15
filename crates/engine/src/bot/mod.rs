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
pub mod lease;
pub mod prompt;
pub mod reporter;
pub mod scheduler;
pub mod watcher;
pub mod worktrees;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use nia_bot::{BotStore, StoreError};
use nia_proto::bot::{BotSummary, InboxItem, TicketSummary};
use tokio::sync::watch;

use crate::EngineError;

/// The ledger and the folders beside it.
#[derive(Clone)]
pub struct BotHost {
    store: Arc<BotStore>,
    root: PathBuf,
    /// This engine's name for itself in the ledger. Dispatches are leased to
    /// it, so a lease held by another name belongs to an engine that is gone.
    owner: String,
    /// The ledger as lists, for the three watch streams. Every mutation calls
    /// [`BotHost::notify`]; a watcher that missed a frame still reads the
    /// whole list next time, so a lost send only costs a refresh.
    bots: watch::Sender<Vec<BotSummary>>,
    tickets: watch::Sender<Vec<TicketSummary>>,
    inbox: watch::Sender<Vec<InboxItem>>,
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
        let owner = lease::new_owner();
        // The engine that held these leases is gone — its watchers died with
        // it, so nothing is keeping them alive. Recover before anything can
        // dispatch: a ticket whose worker never existed goes back to the
        // queue, a ticket whose worker may still be running waits for a
        // person to look at it.
        let _ = store.register_owner(&owner, std::process::id() as i64);
        let recovered = lease::recover_stale(&store, &owner);
        if !recovered.is_empty() {
            tracing::info!(target: "nia::bot", count = recovered.len(), "recovered stale dispatches");
        }
        let store = Arc::new(store);
        let root = store_root.join("bots");
        std::fs::create_dir_all(&root)?;
        let (bots, _) = watch::channel(Vec::new());
        let (tickets, _) = watch::channel(Vec::new());
        let (inbox, _) = watch::channel(Vec::new());
        let host = Self {
            store,
            root,
            owner,
            bots,
            tickets,
            inbox,
        };
        host.notify();
        Ok(host)
    }

    /// The ledger (`bots.sqlite3`).
    pub fn store(&self) -> &BotStore {
        &self.store
    }

    /// This engine's name for itself in the ledger. Dispatches are leased to
    /// it, and a lease held under another name belongs to an engine that is
    /// gone.
    pub fn owner(&self) -> &str {
        &self.owner
    }

    /// Where Bot folders live (`<store_root>/bots/<folder>/`).
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Where one Bot's folder lives.
    pub fn folder(&self, folder: &str) -> PathBuf {
        self.root.join(folder)
    }

    /// The Bot list the sidebar shows; current value first, then every change.
    pub fn watch_bots(&self) -> watch::Receiver<Vec<BotSummary>> {
        self.bots.subscribe()
    }

    /// Every ticket as a summary row (board and "all tickets" view).
    pub fn watch_tickets(&self) -> watch::Receiver<Vec<TicketSummary>> {
        self.tickets.subscribe()
    }

    /// Tickets waiting on a person, across Bots.
    pub fn watch_inbox(&self) -> watch::Receiver<Vec<InboxItem>> {
        self.inbox.subscribe()
    }

    /// Rebuild the watched lists from the ledger. Cheap enough to call after
    /// every write; an unreadable ledger keeps the last good lists.
    pub fn notify(&self) {
        if let Ok(bots) = self.store.bots() {
            let summaries = bots
                .into_iter()
                .map(|bot| {
                    let (running, todo) = self.store.ticket_counts(&bot.id).unwrap_or((0, 0));
                    BotSummary {
                        soul_summary: nia_bot::BotFiles::new(self.folder(&bot.folder))
                            .soul_summary(),
                        project_count: bot.projects.len(),
                        running_tickets: running as usize,
                        todo_tickets: todo as usize,
                        home_chat_id: bot.home_chat_id.clone(),
                        id: bot.id,
                        name: bot.name,
                        folder: bot.folder,
                        harness: bot.harness,
                        model: bot.model,
                        paused: bot.paused,
                    }
                })
                .collect();
            // (`send_replace`, not `send`: a watch channel nobody reads yet
            // keeps no value, and the first reader would find an empty
            // list.)
            self.bots.send_replace(summaries);
        }
        if let Ok(tickets) = self.store.ticket_summaries(None) {
            self.tickets.send_replace(tickets);
        }
        if let Ok(inbox) = self.store.inbox_items() {
            self.inbox.send_replace(inbox);
        }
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
