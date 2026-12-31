//! Bot storage on this device.
//!
//! A Bot is a folder (`<store>/bots/<folder>/` with `SOUL.md`, `MEMORY.md`,
//! `memory/`, `history.jsonl` and `home/`) plus one ledger row. The folder is
//! the human-readable truth; the ledger is only an index, so the two are
//! opened here together and handed out as one thing.
//!
//! The ledger is per scope: a local engine keeps `bots.sqlite3` under its
//! local profile root, a synced one under the account's root. Bot rows are
//! mirrored into the synced registry (`bots` kind) so the Bots module shows
//! every device's Bots side by side; the ledger and the folders stay local
//! to the device that owns the Bot, and so do its tickets and workers.

pub mod binder;
pub mod dispatch;
pub mod channel;
pub mod channel_host;
pub mod feishu;
pub mod feishu_webhook;
pub(crate) mod frontdesk;
pub(crate) mod follow_up;
pub mod heartbeat;
pub mod host;
pub mod intake;
pub mod lease;
pub mod memory;
pub mod model_sync;
pub mod native;
mod merge_risk;
mod outcome_action;
pub mod outbox;
pub mod prompt;
pub(crate) mod question;
pub mod provider_sources;
pub mod reporter;
pub mod reconcile;
pub mod rotate;
pub mod scheduler;
pub mod scheduled;
pub mod scheduled_tools;
pub mod scheduled_webhook;
pub mod service;
pub mod skills;
pub mod supervisor;
pub mod tasks;
pub(crate) mod tool_notice;
mod triage;
mod verified;
pub mod watcher;
pub mod worktrees;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use nia_bot::{BotStore, StoreError};
use nia_doc::SyncedBot;
use nia_proto::bot::{BotSummary, BotTaskSummary, InboxItem, ScheduledTask, TicketStatus, TicketSummary};
use tokio::sync::watch;

use crate::EngineError;

/// The ledger and the folders beside it.
#[derive(Clone)]
pub struct BotHost {
    store: Arc<BotStore>,
    root: PathBuf,
    /// Where custom avatars (their bytes kept in the ledger as a `data:`
    /// URL) are written as files the UI can show.
    avatar_dir: PathBuf,
    /// This engine's name for itself in the ledger. Dispatches are leased to
    /// it, so a lease held by another name belongs to an engine that is gone.
    owner: String,
    triage_slot: Arc<tokio::sync::Semaphore>,
    /// The ledger as lists, for the three watch streams. Every mutation calls
    /// [`BotHost::notify`]; a watcher that missed a frame still reads the
    /// whole list next time, so a lost send only costs a refresh.
    bots: watch::Sender<Vec<BotSummary>>,
    tickets: watch::Sender<Vec<TicketSummary>>,
    tasks: watch::Sender<Vec<BotTaskSummary>>,
    inbox: watch::Sender<Vec<InboxItem>>,
    /// Scheduled tasks (due times, last-run excerpts) as the task list shows them.
    scheduled: watch::Sender<Vec<ScheduledTask>>,
    /// Set once the engine is assembled: the registry mirror for this
    /// device's Bots and the source of peers' Bots.
    workspace: Arc<std::sync::Mutex<Option<crate::WorkspaceHost>>>,
    /// Bot rows in the registry whose ledger lives on another device.
    remote: Arc<std::sync::Mutex<Vec<SyncedBot>>>,
    /// The last local list written to the registry, so `notify` doesn't
    /// re-write (and bump HLCs) when nothing about the Bots changed.
    mirrored: Arc<std::sync::Mutex<Option<String>>>,
    /// Ticket summaries synced from other devices' ledgers.
    remote_tickets: Arc<std::sync::Mutex<Vec<TicketSummary>>>,
    /// The last local ticket list written to the registry.
    mirrored_tickets: Arc<std::sync::Mutex<Option<String>>>,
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
        let (tasks, _) = watch::channel(Vec::new());
        let (inbox, _) = watch::channel(Vec::new());
        let (scheduled, _) = watch::channel(Vec::new());
        let avatar_dir = store_root.join("bot-avatars");
        let host = Self {
            store,
            root,
            avatar_dir,
            owner,
            triage_slot: Arc::new(tokio::sync::Semaphore::new(1)),
            bots,
            tickets,
            tasks,
            inbox,
            scheduled,
            workspace: Arc::new(std::sync::Mutex::new(None)),
            remote: Arc::new(std::sync::Mutex::new(Vec::new())),
            mirrored: Arc::new(std::sync::Mutex::new(None)),
            remote_tickets: Arc::new(std::sync::Mutex::new(Vec::new())),
            mirrored_tickets: Arc::new(std::sync::Mutex::new(None)),
        };
        host.notify();
        Ok(host)
    }

    /// Give the host the workspace's synced registry: local Bot rows go into
    /// it (`bots` kind), and every device's Bot rows come back on
    /// [`BotHost::watch_bots`] beside the local ones.
    pub fn attach_workspace(&self, workspace: crate::WorkspaceHost) {
        let initial = workspace.read_synced_bots();
        let initial_tickets = workspace.read_synced_bot_tickets();
        let mut rx_bots = workspace.watch_synced_bots();
        let mut rx_tickets = workspace.watch_synced_bot_tickets();
        let mut rx_spaces = workspace.watch_spaces();
        let initial_spaces = rx_spaces.borrow_and_update().clone();
        if let Ok(mut remote) = self.remote.lock() {
            *remote = initial;
        }
        if let Ok(mut remote) = self.remote_tickets.lock() {
            *remote = initial_tickets;
        }
        if let Ok(mut slot) = self.workspace.lock() {
            *slot = Some(workspace.clone());
        }
        // Projects deleted while no engine was running (or synced from
        // another device) must not linger as bindings.
        self.forget_missing_projects(&initial_spaces);
        self.notify();
        let host = self.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    changed = rx_spaces.changed() => {
                        if changed.is_err() {
                            break;
                        }
                        let spaces = rx_spaces.borrow_and_update().clone();
                        host.forget_missing_projects(&spaces);
                    }
                    changed = rx_bots.changed() => {
                        if changed.is_err() {
                            break;
                        }
                        let rows = rx_bots.borrow_and_update().clone();
                        if let Ok(mut remote) = host.remote.lock() {
                            *remote = rows;
                        }
                        host.notify();
                    }
                    changed = rx_tickets.changed() => {
                        if changed.is_err() {
                            break;
                        }
                        let rows = rx_tickets.borrow_and_update().clone();
                        if let Ok(mut remote) = host.remote_tickets.lock() {
                            *remote = rows;
                        }
                        host.notify();
                    }
                }
            }
        });
    }

    /// Drop project bindings (and manual-removal marks) that point at Nia
    /// Spaces the workspace no longer knows. Called whenever the Space list
    /// changes, so deleting a Nia project cleans every Bot that referenced it
    /// and the synced Bot row stops carrying the stale alias/spaceId. Returns
    /// how many bindings were dropped.
    pub fn forget_missing_projects(&self, spaces: &[nia_proto::Space]) -> usize {
        let known: std::collections::HashSet<String> =
            spaces.iter().map(|space| space.id.clone()).collect();
        let removed = match self.store.forget_missing_projects(&known) {
            Ok(removed) => removed,
            Err(error) => {
                tracing::warn!(target: "nia::bot", %error, "could not prune deleted projects");
                0
            }
        };
        if removed > 0 {
            self.notify();
        }
        removed
    }

    /// Bot rows synced from other devices.
    pub fn synced_bots(&self) -> Vec<SyncedBot> {
        self.remote.lock().map(|r| r.clone()).unwrap_or_default()
    }

    /// A synced row for a Bot whose ledger is on another device.
    pub fn synced_bot(&self, bot_id: &str) -> Option<SyncedBot> {
        self.synced_bots().into_iter().find(|s| s.bot.id == bot_id)
    }

    /// Ticket summaries synced from other devices' ledgers.
    pub fn synced_tickets(&self) -> Vec<TicketSummary> {
        self.remote_tickets.lock().map(|r| r.clone()).unwrap_or_default()
    }

    /// A Bot's tickets, local ledger first, then read-only rows synced from
    /// the device that owns other Bots' ledgers.
    pub fn ticket_summaries(&self, bot_id: Option<&str>) -> Result<Vec<TicketSummary>, StoreError> {
        let local = self.store.ticket_summaries(bot_id)?;
        let local_device = self.local_device_id();
        let remote: Vec<TicketSummary> = self.synced_tickets();
        let mut out = local;
        let mut seen: std::collections::HashSet<(String, String)> = out
            .iter()
            .map(|ticket| (ticket.bot_id.clone(), ticket.id.clone()))
            .collect();
        for row in remote {
            if row.device_id.as_deref() == Some(local_device.as_str()) {
                continue;
            }
            if bot_id.is_some_and(|want| row.bot_id != want) {
                continue;
            }
            if !seen.insert((row.bot_id.clone(), row.id.clone())) {
                continue;
            }
            out.push(row);
        }
        Ok(out)
    }

    fn local_device_id(&self) -> String {
        self.workspace
            .lock()
            .ok()
            .and_then(|w| w.as_ref().map(|w| w.device_id().to_string()))
            .unwrap_or_default()
    }

    /// Whether this device's ledger owns the Bot (as opposed to a synced
    /// read-only row from another device).
    pub fn owns(&self, bot_id: &str) -> bool {
        self.store.bot(bot_id).ok().flatten().is_some()
    }

    /// A file holding a custom (`data:`) avatar, written under the store so
    /// `ui.image` can show it (it reads files, not data URLs). Named by
    /// content hash, so a replaced picture never serves a stale file.
    pub fn avatar_file(&self, bot_id: &str, avatar: Option<&str>) -> Option<String> {
        use base64::Engine as _;

        let rest = avatar?.strip_prefix("data:")?;
        let (header, payload) = rest.split_once(',')?;
        let ext = if header.contains("png") {
            "png"
        } else if header.contains("gif") {
            "gif"
        } else if header.contains("webp") {
            "webp"
        } else {
            "jpg"
        };
        let bytes = base64::engine::general_purpose::STANDARD.decode(payload).ok()?;
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        std::hash::Hash::hash(&bytes, &mut hasher);
        let hash = std::hash::Hasher::finish(&hasher);
        std::fs::create_dir_all(&self.avatar_dir).ok()?;
        let path = self.avatar_dir.join(format!("{bot_id}-{hash:016x}.{ext}"));
        if !path.exists() {
            std::fs::write(&path, &bytes).ok()?;
        }
        Some(path.to_string_lossy().into_owned())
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

    /// Background tasks as short rows (the Bot's task tab and board).
    pub fn watch_tasks(&self) -> watch::Receiver<Vec<BotTaskSummary>> {
        self.tasks.subscribe()
    }

    /// Tickets waiting on a person, across Bots.
    pub fn watch_inbox(&self) -> watch::Receiver<Vec<InboxItem>> {
        self.inbox.subscribe()
    }

    /// Scheduled tasks as the scheduled tasks screen lists them.
    pub fn watch_scheduled_tasks(&self) -> watch::Receiver<Vec<ScheduledTask>> {
        self.scheduled.subscribe()
    }

    /// Rebuild the watched lists from the ledger. Cheap enough to call after
    /// every write; an unreadable ledger keeps the last good lists.
    pub fn notify(&self) {
        let workspace = self.workspace.lock().ok().and_then(|w| w.clone());
        let local_device = workspace
            .as_ref()
            .map(|w| w.device_id().to_string())
            .unwrap_or_default();
        let local_tickets_result = self.store.ticket_summaries(None);
        let remote_tickets: Vec<TicketSummary> = self.synced_tickets();
        let all_tickets = merge_tickets(
            local_tickets_result
                .as_ref()
                .map(|tickets| tickets.clone())
                .unwrap_or_default(),
            remote_tickets,
            &local_device,
        );
        // Mirror the local ticket summaries into the registry (only when
        // they changed: every write takes a fresh HLC and wakes sync).
        if let (Ok(local_tickets), Some(workspace)) = (&local_tickets_result, &workspace) {
            let fingerprint = serde_json::to_string(local_tickets).unwrap_or_default();
            let changed = self
                .mirrored_tickets
                .lock()
                .map(|last| last.as_deref() != Some(fingerprint.as_str()))
                .unwrap_or(false);
            if changed {
                let known: std::collections::HashSet<String> = local_tickets
                    .iter()
                    .map(|ticket| nia_doc::bot_ticket_row_id(&ticket.bot_id, &ticket.id))
                    .collect();
                for ticket in local_tickets {
                    workspace.sync_bot_ticket(ticket);
                }
                // Tombstone rows this device used to publish and no longer
                // has; peers' rows are left alone.
                for row in workspace.read_synced_bot_tickets() {
                    if row.device_id.as_deref() == Some(local_device.as_str())
                        && !known
                            .contains(&nia_doc::bot_ticket_row_id(&row.bot_id, &row.id))
                    {
                        workspace.remove_synced_bot_ticket(&row.bot_id, &row.id);
                    }
                }
                if let Ok(mut last) = self.mirrored_tickets.lock() {
                    *last = Some(fingerprint);
                }
            }
        }
        if let Ok(bots) = self.store.bots() {
            let mut local_ids = std::collections::HashSet::new();
            let mut payload = Vec::with_capacity(bots.len());
            let mut summaries = Vec::with_capacity(bots.len());
            for bot in bots {
                local_ids.insert(bot.id.clone());
                let (running, todo) = self.store.ticket_counts(&bot.id).unwrap_or((0, 0));
                let soul_summary =
                    nia_bot::BotFiles::new(self.folder(&bot.folder)).soul_summary();
                payload.push((bot.clone(), soul_summary.clone()));
                let channel_chat_id = self
                    .store()
                    .channel_session_for_bot(&bot.id)
                    .ok()
                    .flatten()
                    .map(|session| session.chat_id);
                summaries.push(BotSummary {
                    soul_summary,
                    project_count: bot.projects.len(),
                    running_tickets: running as usize,
                    todo_tickets: todo as usize,
                    home_chat_id: bot.home_chat_id.clone(),
                    channel_chat_id,
                    avatar: bot.avatar.clone(),
                    device_id: None,
                    avatar_file: self.avatar_file(&bot.id, bot.avatar.as_deref()),
                    id: bot.id,
                    name: bot.name,
                    folder: bot.folder,
                    harness: bot.harness,
                    model: bot.model,
                    paused: bot.paused,
                    context_rotate_percent: bot.policy.context_rotate_percent,
                });
            }
            // Mirror the local list into the registry (only when it changed:
            // every write takes a fresh HLC and wakes sync).
            if let Some(workspace) = &workspace {
                let fingerprint = serde_json::to_string(
                    &payload
                        .iter()
                        .map(|(bot, soul)| {
                            serde_json::json!([
                                bot.id,
                                bot.name,
                                bot.folder,
                                bot.harness,
                                bot.model,
                                bot.home_chat_id,
                                bot.policy,
                                bot.projects,
                                bot.paused,
                                bot.avatar,
                                bot.updated_at,
                                soul,
                            ])
                        })
                        .collect::<Vec<_>>(),
                )
                .unwrap_or_default();
                let changed = self
                    .mirrored
                    .lock()
                    .map(|last| last.as_deref() != Some(fingerprint.as_str()))
                    .unwrap_or(false);
                if changed {
                    let known: std::collections::HashSet<String> = payload
                        .iter()
                        .map(|(bot, _)| bot.id.clone())
                        .collect();
                    for (bot, soul) in &payload {
                        workspace.sync_bot(bot, soul);
                    }
                    // Tombstone rows this device used to publish and no
                    // longer has. Peers' rows are left alone: only the
                    // owning device removes its own.
                    let device_id = workspace.device_id().to_string();
                    for row in workspace.read_synced_bots() {
                        if row.bot.device_id.as_deref() == Some(device_id.as_str())
                            && !known.contains(&row.bot.id)
                        {
                            workspace.remove_synced_bot(&row.bot.id);
                        }
                    }
                    if let Ok(mut last) = self.mirrored.lock() {
                        *last = Some(fingerprint);
                    }
                }
            }
            // Peers' Bots beside the local ones (read-only; the ledger and
            // workers stay on the device that owns them). Their running and
            // queued counts come from the synced ticket summaries, so the
            // list says the same thing on every device.
            let remote: Vec<SyncedBot> = self
                .remote
                .lock()
                .map(|r| r.clone())
                .unwrap_or_default();
            let mut seen: std::collections::HashSet<String> = local_ids.clone();
            for row in remote {
                if local_ids.contains(&row.bot.id) {
                    continue;
                }
                // A row this device published in an earlier session whose
                // ledger is gone for good (not a peer's).
                if row.bot.device_id.as_deref() == Some(local_device.as_str()) {
                    continue;
                }
                if !seen.insert(row.bot.id.clone()) {
                    continue;
                }
                let bot = row.bot;
                let running = all_tickets
                    .iter()
                    .filter(|ticket| ticket.bot_id == bot.id && ticket.status == TicketStatus::Running)
                    .count();
                let todo = all_tickets
                    .iter()
                    .filter(|ticket| ticket.bot_id == bot.id && ticket.status == TicketStatus::Todo)
                    .count();
                summaries.push(BotSummary {
                    soul_summary: row.soul_summary,
                    project_count: bot.projects.len(),
                    running_tickets: running,
                    todo_tickets: todo,
                    home_chat_id: bot.home_chat_id.clone(),
                    channel_chat_id: None,
                    avatar: bot.avatar.clone(),
                    device_id: bot.device_id.clone(),
                    avatar_file: self.avatar_file(&bot.id, bot.avatar.as_deref()),
                    id: bot.id,
                    name: bot.name,
                    folder: bot.folder,
                    harness: bot.harness,
                    model: bot.model,
                    paused: bot.paused,
                    context_rotate_percent: bot.policy.context_rotate_percent,
                });
            }
            // (`send_replace`, not `send`: a watch channel nobody reads yet
            // keeps no value, and the first reader would find an empty
            // list.)
            self.bots.send_replace(summaries);
        }
        if local_tickets_result.is_ok() || !all_tickets.is_empty() {
            self.tickets.send_if_modified(|current| {
                if *current == all_tickets {
                    false
                } else {
                    *current = all_tickets;
                    true
                }
            });
        }
        if let Ok(tasks) = self.store.task_summaries(None) {
            self.tasks.send_replace(tasks);
        }
        if let Ok(inbox) = self.store.inbox_items() {
            self.inbox.send_replace(inbox);
        }
        if let Ok(mut scheduled) = self.store.scheduled_tasks() {
            for task in &mut scheduled {
                scheduled_webhook::decorate_task(task);
            }
            self.scheduled.send_replace(scheduled);
        }
    }
}

/// Local ticket summaries followed by peers' synced ones (read-only). A row
/// this device published in an earlier session is skipped: the local ledger
/// is the truth for this device's Bots.
fn merge_tickets(
    local: Vec<TicketSummary>,
    remote: Vec<TicketSummary>,
    local_device: &str,
) -> Vec<TicketSummary> {
    let mut seen: std::collections::HashSet<(String, String)> = local
        .iter()
        .map(|ticket| (ticket.bot_id.clone(), ticket.id.clone()))
        .collect();
    let mut out = local;
    for row in remote {
        if row.device_id.as_deref() == Some(local_device) {
            continue;
        }
        if !seen.insert((row.bot_id.clone(), row.id.clone())) {
            continue;
        }
        out.push(row);
    }
    out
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

    fn summary(id: &str, bot_id: &str, status: TicketStatus, device: Option<&str>) -> TicketSummary {
        TicketSummary {
            id: id.into(),
            bot_id: bot_id.into(),
            number: 1,
            title: "t".into(),
            status,
            alias: "nia".into(),
            need_kind: None,
            need_note: None,
            pull_request: None,
            worker_chat_id: Some(format!("chat-{id}")),
            archived: false,
            updated_at: chrono::Utc::now(),
            device_id: device.map(str::to_string),
        }
    }

    #[test]
    fn remote_tickets_join_the_watched_list_but_this_devices_rows_win() {
        let dir = tempfile::tempdir().expect("temp dir");
        let host = BotHost::open(dir.path()).expect("open bot host");
        {
            let mut remote = host.remote_tickets.lock().unwrap();
            remote.push(summary("tk-1", "bot_remote", TicketStatus::Running, Some("dev-a")));
        }
        host.notify();
        let watched = host.watch_tickets().borrow().clone();
        assert_eq!(watched.len(), 1);
        assert_eq!(watched[0].id, "tk-1");
        assert_eq!(watched[0].bot_id, "bot_remote");
        assert_eq!(watched[0].device_id.as_deref(), Some("dev-a"));
        assert_eq!(host.ticket_summaries(Some("bot_remote")).unwrap().len(), 1);
        assert_eq!(host.ticket_summaries(Some("bot_local")).unwrap().len(), 0);
    }

    #[test]
    fn merge_tickets_skips_this_devices_stale_and_duplicate_rows() {
        let local = vec![summary("tk-1", "bot_local", TicketStatus::Running, None)];
        let remote = vec![
            // A row this device itself published earlier: the ledger is truth.
            summary("tk-2", "bot_local", TicketStatus::Running, Some("self")),
            // A duplicate under a local Bot's id is ignored.
            summary("tk-1", "bot_local", TicketStatus::Done, Some("peer")),
            // A peer's ticket under its own Bot is kept.
            summary("tk-1", "bot_peer", TicketStatus::Running, Some("peer")),
        ];
        let merged = merge_tickets(local, remote, "self");
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[1].bot_id, "bot_peer");
    }

    #[test]
    fn a_custom_avatar_is_written_as_a_file_named_by_content() {
        let dir = tempfile::tempdir().expect("temp dir");
        let host = BotHost::open(dir.path()).expect("open bot host");
        let url = "data:image/png;base64,iVBORw0KGgo=";
        let one = host.avatar_file("bot_1", Some(url)).expect("a file");
        assert!(std::path::Path::new(&one).is_file());
        assert!(one.ends_with(".png"), "{one}");
        assert_eq!(host.avatar_file("bot_1", Some(url)).as_deref(), Some(one.as_str()));
        // A preset and the default need no file.
        assert!(host.avatar_file("bot_1", Some("preset:orbit")).is_none());
        assert!(host.avatar_file("bot_1", None).is_none());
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
    pub channels: std::sync::Arc<channel_host::ChannelHost>,
    pub change_requests: crate::CheckoutChangeRequests,
}
