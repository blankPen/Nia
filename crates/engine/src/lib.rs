//! nia-engine — the headless backend: sessions engine, doc host + command executor,
//! run journal + crash recovery, and the IPC RPC server.
//!
//! Spec: ARCHITECTURE.md §5.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
pub use nia_proto::{EngineInfo, HarnessId, WorkspaceScope};
use nia_rpc::{RpcError, RpcReply, RpcService, methods};

use nia_sync::DocsStore;

pub mod acp_registry;
pub mod activity;
pub mod agent_accounts;

/// Which build this engine is: its git commit and when its executable was
/// built (the file's modification time, in seconds), as
/// `"<commit>.<seconds>"`. Read once, as the engine starts: a binary replaced
/// on disk while it runs leaves its id as it was, so a client can compare it
/// with `nia-engine --build-id` of the binary there now.
pub fn build_id() -> &'static str {
    static ID: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    ID.get_or_init(|| {
        let built = std::env::current_exe()
            .and_then(std::fs::metadata)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs());
        format!("{}.{built}", env!("NIA_GIT_COMMIT"))
    })
}
pub mod auth;
pub mod bot;
mod change_request_store;
pub mod change_requests;
mod chat2_checkpoint;
pub mod chat2_host;
mod chat_persistence;
pub mod commands;
pub mod commit_credit;
mod composer_catalogs;
pub mod delegation;
pub mod orchestration;
pub mod pairing;
pub mod deferred;
pub mod desktop_notify;
pub mod device_stats;
pub mod diff_sync;
pub mod doc_host;
pub mod feedback;
mod fs_watch;
mod git_tree;
pub mod harness_updates;
pub(crate) mod home_index;
mod http_error;
pub mod instance_lock;
pub mod keep_running;
pub mod log_viewer;
pub mod heap;
pub mod managed;
pub mod mcp_servers;
mod hosted_models;
mod model_catalogs;
mod plugin_agents;
mod private_file;
pub mod plugins;
pub mod profile;
pub mod project_actions;
pub mod project_scan;
pub mod registry;
pub mod remote_terminals;
pub mod repos;
pub mod rpc;
pub mod run_journal;
pub mod self_schedule;
pub mod sessions;
pub mod session_search;
pub mod source_control;
pub mod spaces;
pub mod terminals;
pub mod titles;
pub mod tool_output;
mod transcript_history;
mod update_trial;
pub mod uploads;
pub mod voice;
pub mod workspace_files;
pub mod workspace_host;
pub mod workspace_search;
pub mod worktree_cleanup;
mod worktree_settings;

pub use agent_accounts::{AgentAccounts, AgentAccountsConfig};
pub use auth::{Auth, AuthConfig, AuthState, AuthUser};
pub use change_requests::{ChangeRequestCacheKey, CheckoutChangeRequests};
pub use diff_sync::{
    CheckoutDiffSync, DiffFileTextPair, DiffSidecar, DiffSnapshot, TreeSnapshot, TurnSnapshot,
    capture_commit_diff, capture_diff, capture_diff_against, capture_turn_diff,
    discard_working_tree, merge_base, read_diff_file_text, snapshot_tree, working_diff_base,
};
pub use doc_host::{ChatDocHandle, DocHost, DocHostConfig, EdgeConfig};
pub use instance_lock::InstanceLock;
pub use mcp_servers::McpServers;
pub use profile::EngineProfile;
pub use project_actions::ProjectActionsStore;
pub use registry::{HarnessDescriptor, HarnessRegistry, default_registry};
pub use repos::{
    BranchName, CheckoutIdentity, Repos, branch_leaf, is_nia_branch, parse_branch_hint,
    worktree_branch_from_hint, worktree_branch_from_title,
};
pub use rpc::EngineRpc;
pub use run_journal::{JournalError, RunJournal};
pub use sessions::{JournaledEvent, SessionsEngine, SteerOutcome};
pub use source_control::{
    BranchHeadContext, ChangeRequestError, ChangeRequestProvider, ChangeRequestResolution,
    ChangeRequestResolver, CheckoutChangeRequestLookup, CheckoutSourceContext, GitHubCli,
    GitRemote, parse_git_remote,
};
pub use spaces::SpacesSync;
pub use terminals::Terminals;
pub use titles::TitleGenerator;
pub use uploads::{AttachmentChunk, Uploads};
pub use workspace_files::WorkspaceFiles;
pub use workspace_host::{
    DEFAULT_ORG_ID, DEFAULT_USER_ID, WorkspaceHost, WorkspaceHostConfig,
};
pub use workspace_search::WorkspaceSearch;
pub use nia_preview::Scope as PreviewScope;

#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error(transparent)]
    Token(#[from] nia_rpc::TokenError),
    #[error("doc: {0}")]
    Doc(#[from] nia_doc::DocError),
    #[error("journal: {0}")]
    Journal(#[from] run_journal::JournalError),
    #[error("store: {0}")]
    Store(#[from] nia_sync::StoreError),
    #[error("harness: {0}")]
    Harness(#[from] nia_harness::HarnessError),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Other(String),
}

/// Epoch millis now — the doc/journal timestamp base.
pub(crate) fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

pub(crate) fn new_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

#[derive(Debug, Clone)]
pub struct EngineConfig {
    /// Data directory (default `~/.nia`, dev `~/.nia-dev`).
    pub data_dir: PathBuf,
    /// Edge base URL.
    pub edge_url: String,
    /// Explicit development bearer for edge room joins. A paired device's
    /// bearer comes from [`Auth`]; development stays offline when this is
    /// absent.
    pub edge_token: Option<String>,
    /// Localhost IPC port for the UI.
    pub ipc_port: u16,
    /// Harness for doc-command runs on chats without a workspace `config` row.
    pub default_harness: HarnessId,
    /// Workspace-doc org (`ws/{orgId}` room). `None` = `$NIA_ORG_ID` or the dev default.
    /// A paired device's group wins over it.
    pub org_id: Option<String>,
}

/// The assembled engine core — also constructible without the IPC server for tests
/// and the in-process (headed) mode.
pub struct EngineCore {
    pub sessions: SessionsEngine,
    pub doc_host: DocHost,
    pub workspace: WorkspaceHost,
    pub registry: Arc<HarnessRegistry>,
    pub repos: Repos,
    pub workspace_files: WorkspaceFiles,
    pub terminals: Terminals,
    /// The worktree cleanup of this device (Settings → Workspace cleanup).
    pub worktree_cleanup: Arc<worktree_cleanup::WorktreeCleanup>,
    /// Agents' shell commands on this device ([`commands`]).
    pub commands: commands::Commands,
    /// I/O routing for terminals on other devices (direct link or relay).
    pub remote_terminals: remote_terminals::RemoteTerminals,
    pub project_actions: ProjectActionsStore,
    /// Bots on this device: their ledger and their folders.
    pub bot: bot::BotHost,
    /// The deps handed to the Bot turn-end auto-rotate hook. Kept here as the
    /// sole strong owner: the hook (stored inside `sessions`) only holds a
    /// `Weak` to it, so the `sessions -> hook -> BotDeps.sessions` cycle never
    /// forms and a shut-down engine's `DocHost` can retire.
    /// Keeps the `Weak` rotate hook in `bot::rotate` alive for the engine's lifetime.
    #[allow(dead_code)]
    /// The engine-owned Bot reconcile loop — owned so shutdown can cancel and
    /// await it (it holds `doc_host` across its detached tick loop).
    bot_supervisor: bot::supervisor::Supervisor,
    /// The Feishu lark-cli event consumer, sharing the supervisor's cancel token.
    bot_feishu_webhook: std::sync::Mutex<Option<tokio::task::JoinHandle<()>>>,
    bot_scheduled_webhook: std::sync::Mutex<Option<tokio::task::JoinHandle<()>>>,
    pub previews: nia_preview::PreviewService,
    pub change_requests: CheckoutChangeRequests,
    pub diff_sync: CheckoutDiffSync,
    pub spaces_sync: SpacesSync,
    pub uploads: Uploads,
    pub agent_accounts: AgentAccounts,
    pub harness_updates: harness_updates::HarnessUpdateCoordinator,
    pub device_id: String,
    /// Which app windows are focused (desktop banners hold back while one is).
    pub viewport_focus: desktop_notify::ViewportFocus,
    /// Plugins under `{data}/plugins/` (the plugins contract).
    pub plugins: plugins::Plugins,
    /// Managed external MCP servers (local store + OAuth + loopback gateway).
    pub mcp_servers: Arc<mcp_servers::McpServers>,
    workspace_scope: WorkspaceScope,
    /// Auth service (attached by [`Engine::run`]; a lazy dev-mode instance otherwise).
    auth: std::sync::Mutex<Option<Auth>>,
    /// Peer link cache for `targetDeviceId` routing (attached when edge+auth are ready).
    links: std::sync::Mutex<Option<Arc<nia_rpc::LinkCache>>>,
    /// Release checker (attached by [`Engine::assemble_runtime`]) — the
    /// UpdateStatus stream + ApplyUpdate.
    updater: std::sync::Mutex<Option<nia_update::Updater>>,
    /// The updater's token-change wake forwarder — owned so shutdown can end it.
    updater_wake: std::sync::Mutex<Option<tokio::task::JoinHandle<()>>>,
    /// Engine-owned error-feedback controller: turns pending reports into
    /// background agent runs (no Nia chat). Kept here so shutdown can cancel
    /// and await it.
    feedback_runtime: std::sync::OnceLock<Arc<feedback::FeedbackRuntime>>,
    /// Exclusive data-dir lock — held for the engine's lifetime (single-instance).
    /// This process's agents, recorded in the data dir so that whatever
    /// a killed engine leaves running is ended by the next one.
    _agent_ledger: nia_harness::process::registry::Attachment,
    _instance_lock: InstanceLock,
}

/// The engine's IPC port when `NIA_IPC_PORT` says nothing: the release
/// default. (The listener is started later with the configured port; the
/// webhook listener only needs the same neighbourhood to pick its own port.)
fn default_ipc_port() -> u16 {
    std::env::var("NIA_IPC_PORT")
        .ok()
        .and_then(|value| value.parse::<u16>().ok())
        .unwrap_or(28654)
}

impl EngineCore {
    /// Open stores under `data_dir`, wire sessions ⇄ doc host ⇄ workspace host, and
    /// recover stale journals from a previous crash. Identity comes from
    /// `$NIA_ORG_ID` / `$NIA_USER_ID` (dev defaults `dev-org` / `dev-user`);
    /// use [`Self::assemble_with_identity`] to pass one explicitly.
    pub fn assemble(
        data_dir: &Path,
        registry: Arc<HarnessRegistry>,
        default_harness: HarnessId,
        edge: Option<EdgeConfig>,
    ) -> Result<Self, EngineError> {
        let org_id = env_or("NIA_ORG_ID", DEFAULT_ORG_ID);
        let user_id = env_or("NIA_USER_ID", DEFAULT_USER_ID);
        let profile = EngineProfile::development(data_dir, &org_id, &user_id);
        Self::assemble_with_profile(profile, registry, default_harness, edge)
    }

    pub fn assemble_with_identity(
        data_dir: &Path,
        registry: Arc<HarnessRegistry>,
        default_harness: HarnessId,
        edge: Option<EdgeConfig>,
        org_id: &str,
        user_id: &str,
    ) -> Result<Self, EngineError> {
        let profile = EngineProfile::synced(data_dir, org_id, user_id);
        Self::assemble_with_profile(profile, registry, default_harness, edge)
    }

    /// Assemble the engine against one resolved, immutable workspace profile.
    pub fn assemble_with_profile(
        profile: EngineProfile,
        registry: Arc<HarnessRegistry>,
        default_harness: HarnessId,
        edge: Option<EdgeConfig>,
    ) -> Result<Self, EngineError> {
        let data_dir = profile.device_root();
        std::fs::create_dir_all(data_dir)?;
        // Single-instance guard: two engines on one data dir would race the
        // SQLite snapshots + journals. Taken before any store opens or the IPC
        // port binds; held (and kernel-released on crash) for the engine's life.
        let lock = InstanceLock::acquire(data_dir)?;
        let device = device_identity(data_dir)?;
        Self::assemble_with_profile_locked(profile, registry, default_harness, edge, lock, device)
    }

    /// Assemble against a pre-acquired [`InstanceLock`]. The headed app takes
    /// the lock before binding the IPC port so the listener owner and the
    /// data-dir owner cannot diverge when several viewports bootstrap at once.
    pub fn assemble_with_profile_locked(
        profile: EngineProfile,
        registry: Arc<HarnessRegistry>,
        default_harness: HarnessId,
        edge: Option<EdgeConfig>,
        lock: InstanceLock,
        device: DeviceIdentity,
    ) -> Result<Self, EngineError> {
        let data_dir = profile.device_root();
        std::fs::create_dir_all(data_dir)?;
        update_trial::refuse_mid_update(data_dir)?;
        // Agents an engine on this data dir left running when it died (a
        // SIGKILL, a crash) are ended; ours are recorded for the next one
        // to do the same. Only with the data dir's lock held.
        let agent_ledger = nia_harness::process::registry::attach(data_dir);
        nia_harness::process::registry::sweep_in_background(data_dir);
        let device_id = device.id.clone();
        // This device's harness enablement (Settings → Providers) rides the
        // engine data dir — per-device, like the CLI installs it gates.
        registry.load_prefs(data_dir);
        // (Before the store: a first run has none.)
        let async_delegation = Arc::new(orchestration::AsyncDelegation::open(data_dir));
        let store = Arc::new(DocsStore::open(profile.store_root())?);
        let journal = Arc::new(RunJournal::open(profile.store_root().join("journals"))?);
        let sessions = SessionsEngine::new(device_id.clone(), journal, registry.clone());
        sessions.set_async_delegation(async_delegation.clone());
        sessions.set_delegations(delegation::Delegations::open(profile.store_root()));
        let doc_host = DocHost::new(
            store.clone(),
            DocHostConfig {
                device_id: device_id.clone(),
                default_harness,
                edge: edge.clone(),
            },
        );
        // A new version on trial may yet be undone, and a machine looking for
        // a release would cut off whatever started now: neither starts work
        // until it's decided (`update_trial`). Said before
        // the host is given anything to run: a message waiting on disk drains
        // as soon as it has its sessions, while the rest is being assembled.
        let holds_work = nia_update::transaction::in_trial();
        if holds_work {
            doc_host.hold_work();
        }
        let workspace = WorkspaceHost::open(
            store,
            WorkspaceHostConfig {
                device_id: device_id.clone(),
                device_name: local_device_name(&device_id),
                platform: device_platform(),
                org_id: profile.org_id().to_string(),
                user_id: profile.user_id().to_string(),
                edge: edge.clone(),
                local_only: matches!(profile.scope(), WorkspaceScope::Local),
            },
        )?;
        doc_host.set_workspace(workspace.clone());
        async_delegation.set_workspace(workspace.clone());
        doc_host.set_sessions(sessions.clone());
        sessions.follow_chat_deletions(workspace.watch_chats());
        let plugins = plugins::Plugins::new(data_dir, &device_id);
        plugins.set_workspace(workspace.clone());
        // A service's `nia.folders()`: where this device's chats and
        // projects are (the built-in Git service works in these alone).
        {
            let (workspace, device_id) = (workspace.clone(), device_id.clone());
            plugins.set_folders(move || {
                let chats = workspace.read_chats().unwrap_or_default();
                let spaces = workspace.read_spaces().unwrap_or_default();
                let mut folders: Vec<String> = chats
                    .into_iter()
                    .filter(|c| c.device_id == device_id)
                    .filter_map(|c| c.cwd)
                    .chain(spaces.into_iter().filter(|s| s.device_id == device_id).map(|s| s.path))
                    .filter(|f| !f.is_empty())
                    .collect();
                folders.sort();
                folders.dedup();
                folders
            });
        }
        // A plugin service's `nia.notify`: as `PostNotification` posts.
        let viewport_focus = desktop_notify::ViewportFocus::default();
        {
            let (data_dir, focus) = (data_dir.to_path_buf(), viewport_focus.clone());
            plugins.set_notifier(move |source, title, body, session| {
                let title: String = title.lines().next().unwrap_or_default().trim().chars().take(120).collect();
                desktop_notify::post_for(&data_dir, &focus, source, &title, body, session).to_owned()
            });
        }
        // No key directory: the hosted `/plugin-keys` service went with the
        // Workers edge, and the relay has no such route yet. Plugins still
        // verify their signatures; attribution ("Made by @name") reads as
        // unknown until a directory exists again (`plugins/keys.rs`).
        sessions.set_plugins(plugins.clone());
        let mcp_servers = mcp_servers::McpServers::new(&profile, data_dir);
        sessions.set_mcp_servers(mcp_servers.clone());
        if let Some(bin_dir) = managed::ensure_cli_shim(data_dir) {
            nia_harness::set_nia_cli_bin_dir(bin_dir);
            sessions.set_cli_shim_ready(true);
        } else {
            sessions.set_cli_shim_ready(false);
        }
        sessions.set_doc_host(doc_host.clone());
        let bot = bot::BotHost::open(profile.store_root())?;
        sessions.set_bot_host(bot.clone());
        doc_host.set_bot_host(bot.clone());
        // Recovering clears the journals' marks of what to resume, which a
        // rollback doesn't restore: it waits with all other new work.
        if !holds_work {
            match sessions.recover_stale() {
                Ok(0) => {}
                Ok(recovered) => tracing::info!(recovered, "stale sessions recovered on boot"),
                Err(err) => tracing::error!(error = %err, "stale-session recovery failed"),
            }
            doc_host.boot_recovery_finished();
        }
        doc_host.spawn_transcript_salvage(profile.store_root().join("journals"));
        let repos = Repos::new(data_dir, &device_id);
        // The cleanup reads and removes worktrees of this device: it needs
        // the repos (the checkouts), the workspace (the sessions that point
        // at them) and the sessions (the ones running right now).
        let worktree_cleanup = Arc::new(worktree_cleanup::WorktreeCleanup::open(
            data_dir,
            repos.clone(),
            workspace.clone(),
            sessions.clone(),
        ));
        sessions.set_scratch_root(repos.scratch_root());
        sessions.set_data_dir(repos.data_dir().to_path_buf());
        doc_host.set_repos(repos.clone());
        let change_requests = CheckoutChangeRequests::start(repos.clone(), &device_id);
        let workspace_files = WorkspaceFiles::new(repos.clone(), workspace.clone(), device_id.clone());
        let terminals = Terminals::new();
        sessions.track_terminal_activity(terminals.clone(), workspace.clone());
        delegation::Supervisor {
            tasks: sessions.delegations(),
            sessions: sessions.clone(),
            doc_host: doc_host.clone(),
            workspace: workspace.clone(),
        }
        .spawn();
        let commands = commands::Commands::default();
        // An agent's background commands end with its chat.
        commands.follow_chats(workspace.watch_chats());
        let project_actions = ProjectActionsStore::open(profile.store_root())?;
        // Bot rows travel through the synced registry so every device's Bots
        // module shows them side by side.
        bot.attach_workspace(workspace.clone());
        let migrated = bot::host::migrate_frontdesk(&bot);
        for change in &migrated {
            if let Some(chat_id) = change.home_chat_id.as_deref() {
                let _ = doc_host.queue_bot_notice(chat_id, &change.notice());
            }
        }
        let bot_deps = bot::BotDeps {
            bot: bot.clone(),
            workspace: workspace.clone(),
            repos: repos.clone(),
            doc_host: doc_host.clone(),
            sessions: sessions.clone(),
            channels: std::sync::Arc::new(bot::channel_host::from_env()),
            change_requests: change_requests.clone(),
        };
        // Repair heartbeat sessions written before the hidden marker existed
        // before the supervisor (and UI watches) can publish the chat list.
        bot::heartbeat::mark_existing_sessions(&bot_deps);
        // Native front desk is the only main-session runtime: every Bot home
        // chat goes through this in-process harness. Worker chats still use the
        // Bot's configured coding-agent harness.
        let native_deps = bot_deps.clone();
        sessions.set_native_frontdesk_factory(std::sync::Arc::new(
            move |bot, chat_id, message_id, harness_id| {
                let doc_host = native_deps.doc_host.clone();
                let home_chat_id = bot.home_chat_id.clone();
                let on_change = std::sync::Arc::new(move |old: &str, new: &str| {
                    if let Some(chat_id) = home_chat_id.as_deref() {
                        let notice = format!(
                            "原生前台模型 `{old}` 已不在在线模型目录中，已自动切换为 `{new}`。"
                        );
                        let _ = doc_host.queue_bot_notice(chat_id, &notice);
                    }
                });
                let model: std::sync::Arc<dyn nia_frontdesk::model::ChatModel> =
                    match bot::native::model_for_bot_with_callback(
                        bot,
                        &native_deps.bot,
                        Some(on_change),
                    ) {
                        Ok(model) => model,
                        Err(error) => {
                            tracing::warn!(
                                target: "nia::bot::native",
                                bot = %bot.id,
                                error = %error,
                                "native frontdesk model unavailable; reporting configuration error"
                            );
                            std::sync::Arc::new(bot::native::UnconfiguredModel::new(error))
                        }
                    };
                Some(std::sync::Arc::new(bot::native::NativeHarness::new(
                    native_deps.clone(),
                    bot.clone(),
                    model,
                    harness_id,
                    chat_id.to_owned(),
                    message_id.to_owned(),
                )) as std::sync::Arc<dyn nia_harness::Harness>)
            },
        ));
        let channel_turn_deps = bot_deps.clone();
        bot::intake::resume_pending_channel(&bot_deps);
        {
            let deps = bot_deps.clone();
            tokio::spawn(async move {
                let Ok(pending) = deps.bot.store().pending_desktop_requests() else { return; };
                for request in pending {
                    if let Err(error) = bot::intake::resume_desktop_request(&deps, &request).await {
                        tracing::warn!(target: "nia::bot", %error, "pending desktop intake resume failed");
                    }
                }
            });
        }
        let bot_supervisor = bot::supervisor::Supervisor::spawn(bot_deps.clone());
        // The optional Feishu webhook listener shares the supervisor's cancel
        // token, so shutdown ends both loops together.
        let bot_feishu_webhook = Some(bot::feishu_webhook::spawn_from_lark_cli(bot_deps.clone(), bot_supervisor.cancel_token()));
        // Scheduled-task webhooks listen on the port just above the IPC port
        // (never on the IPC port itself); same cancel token as the supervisor.
        let bot_scheduled_webhook = Some(bot::scheduled_webhook::spawn(
            bot_deps.clone(),
            default_ipc_port().saturating_add(1),
            bot_supervisor.cancel_token(),
        ));
        // Channel messages answer through the Outbox when their turn settles:
        // Channel-session and topic-bound worker chats send replies back to
        // their original Feishu conversation/topic.
        sessions.set_bot_turn_end_hook(std::sync::Arc::new(move |chat_id: &str| {
            let deps = channel_turn_deps.clone();
            let chat_id = chat_id.to_owned();
            tokio::spawn(async move {
                if let Err(error) = crate::bot::channel::on_turn_end(&deps, &chat_id).await {
                    tracing::debug!(target: "nia::bot", %chat_id, %error, "Channel reply skipped");
                }
            });
        }));
        doc_host.set_project_action_runtime(project_actions.clone(), terminals.clone());
        let previews = nia_preview::PreviewService::new(
            profile.store_root().join("previews.json"),
            device_id.clone(),
            local_device_name(&device_id),
        )
        .map_err(|e| EngineError::Other(e.to_string()))?;
        previews.serve_streams(
            terminals::link::SERVICE_PREFIX,
            Arc::new(terminals::link::Service::new(terminals.clone())),
        );
        let uploads = Uploads::from_root(profile.uploads_root());
        // Queued-attachment support: the doc host resolves `pending://` refs
        // against this store and pushes staged bytes to remote hosts.
        doc_host.set_uploads(uploads.clone());
        let agent_accounts_config = AgentAccountsConfig::detect(data_dir);
        let codex_home = agent_accounts_config.codex_home.clone();
        sessions.set_generated_images(uploads.clone(), codex_home.join("generated_images"));
        // Logins started from another device publish their callback port to
        // the P2P service, which serves it to that device alone.
        let agent_accounts =
            AgentAccounts::with_callback_routes(agent_accounts_config, previews.callback_routes());
        registry.set_account_environment(Arc::new(agent_accounts::PinRunEnvironment(
            agent_accounts.clone(),
        )));
        // A chat's first run asks the plugins that pin (`run.preparing`).
        {
            let agents = plugins.agents().clone();
            agent_accounts.set_pin_hook(Arc::new(move |harness, chat| {
                let agents = agents.clone();
                Box::pin(async move { agents.preparing(harness, &chat).await })
            }));
        }
        // Plugins' agent ops (usage, accounts, models: plugins/agents) reach
        // the engine as Settings and the composer do, and hear what changes.
        plugins.agents().set_host(Arc::new(plugin_agents::EngineAgentHost {
            accounts: agent_accounts.clone(),
            registry: registry.clone(),
            data_dir: repos.data_dir().to_path_buf(),
            workspace: workspace.clone(),
            sessions: sessions.clone(),
            doc_host: doc_host.clone(),
            default_harness,
        }));
        plugins.follow_agents(
            agent_accounts.watch_snapshots(),
            sessions.watch_sessions(),
            workspace.watch_chats(),
        );
        // Agents added from the ACP registry (this engine's own, under its
        // data dir): harnesses before the update coordinator lists them.
        acp_registry::start(data_dir, &registry);
        let harness_updates =
            harness_updates::HarnessUpdateCoordinator::new(data_dir, registry.clone());
        harness_updates.start();
        sessions.set_titles(TitleGenerator::new(
            workspace.clone(),
            registry.clone(),
            repos.clone(),
        ));
        let diff_sync = CheckoutDiffSync::start(repos.clone(), workspace.clone(), &device_id, edge);
        // Turn starts snapshot the checkout tree — the "Latest turn" diff base.
        let turn_diff = diff_sync.clone();
        sessions.set_turn_listener(Arc::new(move |chat_id, cwd| {
            turn_diff.note_turn_start(chat_id, cwd);
        }));
        let spaces_sync = SpacesSync::start(repos.clone(), workspace.clone(), &device_id);
        plugins.start();
        Ok(Self {
            sessions,
            doc_host,
            workspace,
            registry,
            repos,
            workspace_files,
            terminals,
            worktree_cleanup,
            commands,
            remote_terminals: Default::default(),
            project_actions,
            bot,
            bot_supervisor,
            bot_feishu_webhook: std::sync::Mutex::new(bot_feishu_webhook),
            bot_scheduled_webhook: std::sync::Mutex::new(bot_scheduled_webhook),
            previews,
            change_requests,
            diff_sync,
            spaces_sync,
            uploads,
            agent_accounts,
            harness_updates,
            device_id,
            plugins,
            mcp_servers,
            workspace_scope: profile.scope(),
            auth: std::sync::Mutex::new(None),
            links: std::sync::Mutex::new(None),
            updater: std::sync::Mutex::new(None),
            updater_wake: std::sync::Mutex::new(None),
            feedback_runtime: std::sync::OnceLock::new(),
            viewport_focus,
            _agent_ledger: agent_ledger,
            _instance_lock: lock,
        })
    }

    pub fn workspace_scope(&self) -> WorkspaceScope {
        self.workspace_scope
    }

    /// Start the periodic error-feedback scanner once the runtime is assembled.
    pub(crate) fn start_feedback_runtime(&self, deps: bot::BotDeps) {
        let runtime = feedback::FeedbackRuntime::start(self.repos.data_dir().to_path_buf(), deps);
        let _ = self.feedback_runtime.set(runtime);
    }

    /// The Bot dependencies this core was assembled with, for tests and
    /// engine-owned components that need to drive the Bot ledger.
    pub(crate) fn bot_deps(&self) -> bot::BotDeps {
        bot::BotDeps {
            bot: self.bot.clone(),
            workspace: self.workspace.clone(),
            repos: self.repos.clone(),
            doc_host: self.doc_host.clone(),
            sessions: self.sessions.clone(),
            channels: std::sync::Arc::new(bot::channel_host::from_env()),
            change_requests: self.change_requests.clone(),
        }
    }

    /// When an update may restart this engine: never under a live run, an open
    /// terminal or a running command.
    pub fn update_quiescence(&self) -> nia_update::QuiescentCheck {
        let sessions = self.sessions.clone();
        let terminals = self.terminals.clone();
        let commands = self.commands.clone();
        Arc::new(move || {
            !sessions.any_active() && !terminals.any_open() && commands.running() == 0
        })
    }

    /// Attach the auth service (before building the RPC service / relays).
    pub fn set_auth(&self, auth: Auth) {
        *self
            .auth
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(auth);
    }

    /// The attached auth service, or a lazily-created dev-mode one (in-process
    /// embeds that never attached one still answer AuthStatus honestly).
    pub fn auth(&self) -> Auth {
        let mut slot = self
            .auth
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        slot.get_or_insert_with(|| {
            let dev_user = std::env::var("NIA_EDGE_TOKEN")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "dev-user".into());
            let mut config = AuthConfig::new("http://localhost:27640", std::env::temp_dir());
            config.dev_user_id = dev_user;
            Auth::new(config)
        })
        .clone()
    }

    /// Attach the peer link cache — enables `targetDeviceId` routing,
    /// [`Self::dial_device`], and the doc host's queued-attachment transfers.
    pub fn set_links(&self, links: Arc<nia_rpc::LinkCache>) {
        self.doc_host.set_links(links.clone());
        self.plugins.set_links(links.clone());
        *self
            .links
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(links);
    }

    pub fn links(&self) -> Option<Arc<nia_rpc::LinkCache>> {
        self.links
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Attach the release checker (before building the RPC service).
    pub fn set_updater_wake(&self, handle: tokio::task::JoinHandle<()>) {
        *self
            .updater_wake
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(handle);
    }

    pub fn set_updater(&self, updater: nia_update::Updater) {
        *self
            .updater
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(updater);
    }

    pub fn updater(&self) -> Option<nia_update::Updater> {
        self.updater
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// A live RPC client to another device's engine through its relay DO (the router's
    /// dial seam). Cached per device; invalidated + re-dialed on failure.
    pub async fn dial_device(
        &self,
        device_id: &str,
    ) -> Result<Arc<nia_rpc::RpcClient>, EngineError> {
        let links = self
            .links()
            .ok_or_else(|| EngineError::Other("peer links unavailable (offline)".into()))?;
        links
            .client(device_id)
            .await
            .map_err(|e| EngineError::Other(e.to_string()))
    }

    /// Start hosting our device room: serve the full RPC surface to relay clients and
    /// warm-open chat docs on nudges (§7 cold-chat command delivery). The token source
    /// re-reads auth on every (re)dial, so token refreshes take effect at reconnect.
    pub fn start_host_relay(&self, edge_url: &str) -> nia_rpc::HostRelay {
        let auth = self.auth();
        let mut config =
            nia_rpc::HostRelayConfig::new(edge_url, self.device_id.clone(), Arc::new(auth));
        // Peer RPC carries workspace files, terminal output and ACP
        // credentials: seal it under the group key so the relay carries
        // ciphertext, not a byte pipe.
        config.group_key = self.doc_host.edge().and_then(|edge| edge.group_key_source());
        let doc_host = self.doc_host.clone();
        let on_nudge: nia_rpc::NudgeHandler = Arc::new(move |chat_id: String| {
            match doc_host.enqueue_wakeup(&chat_id) {
                Ok(()) => true,
                Err(err) => {
                    tracing::warn!(chat = %chat_id, %err, "nudge: durable admission failed; withholding ACK");
                    false
                }
            }
        });
        let service: Arc<dyn RpcService> = self.rpc_service();
        nia_rpc::HostRelay::spawn(config, service, on_nudge)
    }

    pub fn rpc_service(&self) -> Arc<EngineRpc> {
        let mut rpc = EngineRpc::new(
            self.sessions.clone(),
            self.doc_host.clone(),
            self.workspace.clone(),
            self.registry.clone(),
            self.repos.clone(),
            self.workspace_files.clone(),
            self.terminals.clone(),
            self.project_actions.clone(),
            self.change_requests.clone(),
            self.diff_sync.clone(),
            self.uploads.clone(),
            self.agent_accounts.clone(),
            self.workspace_scope,
        )
        .with_bot(self.bot.clone())
        .with_auth(self.auth())
        .with_previews(self.previews.clone())
        .with_remote_terminals(self.remote_terminals.clone())
        .with_commands(self.commands.clone())
        .with_harness_updates(self.harness_updates.clone())
        .with_viewport_focus(self.viewport_focus.clone())
        .with_plugins(self.plugins.clone())
        .with_mcp_servers(self.mcp_servers.clone())
        .with_worktree_cleanup(self.worktree_cleanup.clone());
        if let Some(links) = self.links() {
            rpc = rpc.with_links(links);
        }
        if let Some(updater) = self.updater() {
            rpc = rpc.with_updater(updater);
        }
        Arc::new(rpc)
    }

    /// Revoke every account-scoped transport before any slower graceful
    /// draining. Connected sockets remain authorized by their handshake, so
    /// clearing credentials alone is not a security boundary.
    pub fn disconnect_edge(&self) {
        self.previews.stop();
        if let Some(links) = self.links() {
            links.disconnect_all();
        }
        self.doc_host.disconnect_edge();
        self.workspace.disconnect_edge();
    }

    /// Graceful teardown: settle live runs (streaming entries stamped `aborted`),
    /// kill live PTYs, stamp our workspace `lastSeenAt`, and flush every open doc
    /// snapshot.
    pub async fn shutdown(&self) {
        if let Some(runtime) = self.feedback_runtime.get() {
            runtime.shutdown().await;
        }
        self.plugins.shutdown();
        self.mcp_servers.shutdown();
        self.previews.shutdown().await;
        self.harness_updates.shutdown().await;
        // End the Bot supervisor (and abort its delivery watchers) before
        // queues freeze: its loop dispatches work and writes the ledger, and
        // its detached tasks hold `doc_host`, which keeps the engine from
        // retiring. The Feishu webhook listener shares the same cancel token.
        self.bot_supervisor.shutdown().await;
        if let Some(listener) = self
            .bot_feishu_webhook
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            listener.abort();
            let _ = listener.await;
        }
        if let Some(listener) = self
            .bot_scheduled_webhook
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            listener.abort();
            let _ = listener.await;
        }
        // A run interruption transitions its chat to Idle, and Idle normally
        // releases the next queued row. Freeze first so quitting never starts
        // recovered work while the engine is being torn down.
        self.doc_host.pause_all_queues();
        // Decided here, from the auth state at the stop, so every way an
        // engine goes down (headless, background, in-process) agrees.
        let auth = self
            .auth
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if auth.is_some_and(|auth| {
            forgoes_revival(self.workspace_scope, &auth.state(), auth.in_a_group())
        }) {
            self.sessions.forgo_revival();
        }
        self.sessions.shutdown().await;
        self.terminals.shutdown();
        self.commands.shutdown().await;
        self.sessions.stop_activity_projection().await;
        self.agent_accounts.shutdown();
        self.change_requests.shutdown();
        // Cancel + await every worker that can reach Edge before flushing: a
        // replaced synced runtime must not keep polling releases or draining
        // the attachment outbox under the old identity after Local boots.
        let wake = self
            .updater_wake
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(wake) = wake {
            wake.abort();
            let _ = wake.await;
        }
        let updater = self
            .updater
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(updater) = updater {
            updater.shutdown().await;
        }
        self.diff_sync.shutdown().await;
        self.workspace_files.shutdown().await;
        self.spaces_sync.shutdown().await;
        self.doc_host.shutdown_workers().await;
        self.doc_host.flush_all();
        self.workspace.shutdown();
        // Last: the WAL into the database file, so a stopped engine leaves one
        // self-contained file.
        self.doc_host.checkpoint_store();
        // Break the sessions ⇄ doc-host retain cycle so the replaced graph can
        // actually be freed once the last handle drops.
        self.sessions.clear_doc_host();
    }
}

pub struct Engine {
    pub config: EngineConfig,
}

/// A fully assembled identity-scoped engine plus the relay handle whose lifetime
/// keeps this device reachable. Used by both the headless server and the headed
/// in-process engine so their production authentication paths cannot diverge.
pub struct EngineRuntime {
    core: EngineCore,
    host_relay: std::sync::Mutex<Option<nia_rpc::HostRelay>>,
    /// Desktop banners for this engine's sessions (desktop engines only).
    notifier: std::sync::Mutex<Option<tokio::task::JoinHandle<()>>>,
}

/// IPC-only lifecycle control owned by `nia headless`. The regular
/// [`EngineRpc`] deliberately does not expose this method, so a viewport
/// attached to another headed process cannot shut down that process's engine.
struct HeadlessRpc {
    inner: Arc<dyn RpcService>,
    doc_host: DocHost,
    stop_tx: tokio::sync::mpsc::UnboundedSender<()>,
}

#[async_trait]
impl RpcService for HeadlessRpc {
    async fn handle(&self, method: &str, params: serde_json::Value) -> Result<RpcReply, RpcError> {
        if method == methods::QUIESCE_FOR_SLEEP {
            // Local IPC only (never relayed): a quiesce's last check.
            return RpcReply::value(&match self.doc_host.quiesce_for_sleep().await {
                Ok(()) => {
                    // The provider snapshots the disk from outside once the
                    // engine stops: the docs written so far go into the store,
                    // and the store's WAL into its file, now. The stop does it
                    // again, and the stop command flushes the disk after.
                    let doc_host = self.doc_host.clone();
                    let checkpointed = tokio::task::spawn_blocking(move || {
                        doc_host.flush_all();
                        doc_host.checkpoint_store()
                    })
                    .await
                    .unwrap_or(false);
                    serde_json::json!({ "quiesced": true, "checkpointed": checkpointed })
                }
                Err(busy) => serde_json::json!({ "quiesced": false, "busy": busy }),
            });
        }
        if method != methods::STOP_ENGINE {
            return self.inner.handle(method, params).await;
        }

        let stop_tx = self.stop_tx.clone();
        // Let the unary success frame reach the client before `Engine::run`
        // aborts the IPC server and drains the runtime.
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            let _ = stop_tx.send(());
        });
        RpcReply::value(&serde_json::json!({ "ok": true }))
    }
}

impl EngineRuntime {
    pub fn core(&self) -> &EngineCore {
        &self.core
    }

    pub fn workspace_scope(&self) -> WorkspaceScope {
        self.core.workspace_scope()
    }

    pub fn disconnect_edge(&self) {
        // Revoke remote reachability before graceful draining. Sessions may
        // need time to settle; no authenticated relay RPC may enter during
        // that window after sign-out.
        self.host_relay
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        self.core.disconnect_edge();
    }

    pub async fn shutdown(&self) {
        self.stop_notifier();
        self.disconnect_edge();
        self.core.shutdown().await;
    }

    fn stop_notifier(&self) {
        if let Some(task) = self
            .notifier
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            task.abort();
        }
    }
}

impl Drop for EngineRuntime {
    fn drop(&mut self) {
        if let Some(runtime) = self.core.feedback_runtime.get() {
            runtime.cancel();
        }
        self.stop_notifier();
        self.host_relay
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
    }
}

impl Engine {
    pub fn new(config: EngineConfig) -> Self {
        Self { config }
    }

    /// Resolve the shared auth configuration for headed and headless modes.
    /// A clean pairing boot deliberately probes nothing: a device that is not
    /// paired yet starts locally, without network access.
    pub async fn build_auth(config: &EngineConfig) -> Auth {
        let mut auth_config = AuthConfig::new(config.edge_url.clone(), config.data_dir.clone());
        // Device pairing (`docs/plans/2026-12-02-device-pairing.md`) is the
        // identity: a launch pairs this device with another's code.
        // `NIA_PAIRING=0` still starts the dev identity, for tests.
        auth_config.pairing = pairing_enabled();
        if let Some(token) = &config.edge_token {
            auth_config.dev_user_id = token.clone();
        }
        Auth::new(auth_config)
    }

    /// Capture the workspace boundary once, before a pairing change can
    /// mutate auth.
    pub fn initial_workspace_scope(auth: &Auth) -> WorkspaceScope {
        if auth.pairing_enabled() {
            // A paired device syncs through the relay; until its first
            // pairing it is an ordinary local installation (a single device
            // still works, offline, with no group to sync). "Keep chats
            // local" pins a paired device to the local workspace as well.
            //
            // A device that is IN a group but still waits for the group key
            // belongs to that group's workspace: its chats live there. It is
            // not signed in yet (the key is what makes it able to open the
            // group's rooms), but the workspace it opens is the group's, not
            // this device's empty local one. Opening the local workspace
            // here hid every chat the device had, and — since a synced
            // engine stops itself when it sees no group — restarted the
            // engine on the local scope for ever.
            return if auth.in_a_group() && !auth.keeps_chats_local() {
                WorkspaceScope::Synced
            } else {
                WorkspaceScope::Local
            };
        }
        WorkspaceScope::Development
    }

    /// Resolve a profile for the captured scope. A synced session without an
    /// organization returns `None` until onboarding selects one; it never falls
    /// through to the local or development profile.
    pub fn resolve_profile(
        config: &EngineConfig,
        auth: &Auth,
        scope: WorkspaceScope,
    ) -> Result<Option<EngineProfile>, EngineError> {
        match scope {
            WorkspaceScope::Local => EngineProfile::local(&config.data_dir).map(Some),
            WorkspaceScope::Development => {
                let dev_token_org = config
                    .edge_token
                    .as_deref()
                    .and_then(|token| token.split_once('@'))
                    .map(|(_, org)| org.to_string())
                    .filter(|org| !org.is_empty());
                let org_id = dev_token_org
                    .or(config.org_id.clone())
                    .unwrap_or_else(|| env_or("NIA_ORG_ID", DEFAULT_ORG_ID));
                let user_id = auth
                    .user_id()
                    .unwrap_or_else(|| env_or("NIA_USER_ID", DEFAULT_USER_ID));
                Ok(Some(EngineProfile::development(
                    &config.data_dir,
                    &org_id,
                    &user_id,
                )))
            }
            WorkspaceScope::Synced => {
                let state = auth.state();
                let Some(user) = state.user() else {
                    return Err(EngineError::Other(
                        "captured synced session no longer exposes its user identity".into(),
                    ));
                };
                // A paired device reads the installation's one stable
                // workspace; the legacy account modes keep `orgs/<org>/<user>/`.
                if auth.pairing_enabled() {
                    // The group is what the device is in, whether or not the
                    // key has arrived: a device waiting for a member to hand
                    // the key over is a member, and its chats are in the
                    // group's store. Only a device that is in no group at
                    // all has no profile to open.
                    let Some(org_id) = auth.pairing().and_then(|p| p.member_group_id()) else {
                        return Ok(None);
                    };
                    return Ok(Some(EngineProfile::paired(
                        &config.data_dir,
                        &org_id,
                        &user.id,
                    )));
                }
                let Some(org_id) = state.org_id() else {
                    return Ok(None);
                };
                Ok(Some(EngineProfile::synced(
                    &config.data_dir,
                    org_id,
                    &user.id,
                )))
            }
        }
    }

    /// Resolve the one-shot identity served before profile stores are available.
    pub fn engine_info(
        config: &EngineConfig,
        workspace_scope: WorkspaceScope,
    ) -> Result<EngineInfo, EngineError> {
        std::fs::create_dir_all(&config.data_dir)?;
        Ok(EngineInfo {
            device_id: device_identity(&config.data_dir)?.id,
            workspace_scope,
            cursor_sdk_version: Some(nia_harness::CursorHarness::sdk_version().into()),
            capabilities: {
                let mut capabilities = nia_proto::capabilities::current();
                if desktop_notify::enabled() {
                    capabilities
                        .push(nia_proto::capabilities::DESKTOP_NOTIFICATIONS_V1.to_string());
                }
                capabilities
            },
            build: Some(crate::build_id().to_owned()),
        })
    }

    /// Open one already-resolved profile. Synced profiles always keep their
    /// Edge supervisors alive; temporary token or network failures are runtime
    /// states, not a reason to permanently assemble an offline engine.
    pub async fn assemble_runtime(
        config: &EngineConfig,
        auth: Auth,
        profile: EngineProfile,
    ) -> anyhow::Result<EngineRuntime> {
        Self::assemble_runtime_inner(config, auth, profile, None).await
    }

    /// Like [`Self::assemble_runtime`], but against an [`InstanceLock`] the
    /// caller already holds on the profile's device root (headed bootstrap
    /// acquires it before binding IPC).
    pub async fn assemble_runtime_with_lock(
        config: &EngineConfig,
        auth: Auth,
        profile: EngineProfile,
        lock: InstanceLock,
    ) -> anyhow::Result<EngineRuntime> {
        Self::assemble_runtime_inner(config, auth, profile, Some(lock)).await
    }

    async fn assemble_runtime_inner(
        config: &EngineConfig,
        auth: Auth,
        profile: EngineProfile,
        lock: Option<InstanceLock>,
    ) -> anyhow::Result<EngineRuntime> {
        // Structured activity logs power the local log viewer, the AI log
        // query tool and the optional error feedback; initialize once per
        // process here so every runtime path (headless, managed, deferred)
        // records.
        std::fs::create_dir_all(&config.data_dir)?;
        activity::init(&config.data_dir);
        let _ = log_viewer::ensure_started(&config.data_dir);
        let edge_enabled = match profile.scope() {
            WorkspaceScope::Local => false,
            WorkspaceScope::Synced => {
                // Warm the bearer in the BACKGROUND (a paired device mints
                // its relay JWT locally), so assembly — and the viewport
                // blocked on it — never waits on the identity. Everything
                // shown at boot is local anyway.
                let auth_probe = auth.clone();
                tokio::spawn(async move {
                    let _ = auth_probe.access_token().await;
                });
                true
            }
            // Dev Auth always exposes `dev_user_id` as its synthetic access
            // token. Only an explicitly configured, non-empty bearer opts
            // this runtime into Edge rooms and relays.
            WorkspaceScope::Development => config
                .edge_token
                .as_deref()
                .is_some_and(|token| !token.trim().is_empty()),
        };
        // The relay's address is the deployment's own to choose, and a
        // self-hosted relay is often plain `http`. It is used as it is; this
        // is where the engine admits what that costs, once at startup.
        if edge_enabled {
            nia_sync::dial::warn_if_plaintext(&config.edge_url);
            // OS network-path events (macOS NWPathMonitor): the instant the
            // path returns every parked reconnect backoff redials, and while
            // the OS says there is no path the dial loops park instead of
            // burning attempts. No-op on platforms without a monitor.
            nia_sync::net_path::spawn_path_monitor();
        }
        let device = device_identity(profile.device_root())?;
        let device_id = device.id.clone();
        let edge = edge_enabled.then(|| {
            EdgeConfig::new(config.edge_url.clone(), Arc::new(auth.clone()))
                .with_device(device_id)
                // The group's key seals every payload this engine sends, so
                // the relay stores ciphertext only.
                .with_group_key(Arc::new(crate::pairing::PairingKeySource::new(
                    auth.pairing_shared(),
                )))
        });

        let preview_org = profile.org_id().to_string();
        let registry = Arc::new(default_registry());
        let core = match lock {
            Some(lock) => EngineCore::assemble_with_profile_locked(
                profile,
                registry,
                config.default_harness,
                edge.clone(),
                lock,
                device,
            )?,
            None => EngineCore::assemble_with_profile(
                profile,
                registry,
                config.default_harness,
                edge.clone(),
            )?,
        };
        core.set_auth(auth.clone());
        // The cleanup's timer lives in the engine, not the desktop app: the
        // app may be closed while the engine keeps running, and a worktree
        // nobody asked for still goes on its own.
        core.worktree_cleanup.spawn_timer();
        // Agents' commits credit Nia (per the device's setting).
        core.registry
            .set_commit_credit(Arc::new(commit_credit::CommitCredit::open(
                &config.data_dir,
            )));
        // The chats as last published (the list every view watches), not a
        // fresh parse of every chat row on each scan.
        let preview_chats = core.workspace.watch_chats();
        let preview_device = core.device_id.clone();
        let preview_terminals = core.terminals.clone();
        let preview_sessions = core.sessions.clone();
        let projects = Arc::new(move || nia_preview::Scope {
            chats: preview_chats
                .borrow()
                .iter()
                .filter(|chat| chat.device_id == preview_device)
                .filter_map(|chat| Some((chat.id.clone(), std::path::PathBuf::from(chat.cwd.clone()?))))
                .collect(),
            terminals: preview_terminals.chats(),
            reserved_ports: nia_harness::agent_ports::reserved(),
            live: preview_sessions.active_count() > 0 || preview_terminals.any_open(),
        });
        // Discovery parks while nothing Nia started is alive. A run
        // changing state (a turn starting) or a terminal opening is what can
        // start a server: wake it then. It keeps its cadence from there for
        // as long as the run, the terminal, or anything they started lives.
        // The chats it serves changing (one arriving here with its folder,
        // as the registry loads after a restart) also wakes it: a server
        // one of them left running belongs to it from then on.
        {
            let previews = core.previews.clone();
            let mut sessions = core.sessions.watch_sessions();
            let mut terminals = core.terminals.watch_opened();
            let mut chats = core.workspace.watch_chats();
            let device = core.device_id.clone();
            let folders = move |chats: &[nia_proto::Chat]| -> Vec<(String, Option<String>)> {
                chats
                    .iter()
                    .filter(|chat| chat.device_id == device)
                    .map(|chat| (chat.id.clone(), chat.cwd.clone()))
                    .collect()
            };
            let mut served = folders(&chats.borrow_and_update());
            tokio::spawn(async move {
                loop {
                    tokio::select! {
                        changed = sessions.changed() => if changed.is_err() { break },
                        changed = terminals.changed() => if changed.is_err() { break },
                        changed = chats.changed() => {
                            if changed.is_err() { break }
                            let now = folders(&chats.borrow_and_update());
                            if now == served { continue }
                            served = now;
                        }
                    }
                    previews.rescan();
                }
            });
        }
        let preview_signaling = edge_enabled.then(|| nia_preview::signaling::Config {
            edge_url: config.edge_url.clone(),
            org_id: preview_org,
            tokens: Arc::new(auth.clone()),
        });
        core.previews.start(projects, preview_signaling).await;
        // Release checker: polls {edge}/releases hourly (wall clock); headless
        // installs with NIA_AUTO_UPDATE=1 apply + restart themselves — gated
        // on quiescence so a restart never lands under a live run or open PTY.
        // Spawned for every install: application updates must not depend on
        // workspace sync being enabled — the feed is the public release feed
        // (served without authentication), not an edge feature.
        let quiescent = core.update_quiescence();
        core.harness_updates.set_compatibility_feed(format!(
            "{}/releases/harness-compatibility.json",
            config.edge_url.trim_end_matches('/')
        ));
        // The release channel a macOS app install follows lives in the data
        // dir (update-channel.json), so this report follows the app's choice.
        nia_update::channel::set_data_dir(&config.data_dir);
        let updater = nia_update::Updater::spawn(config.edge_url.clone(), Some(quiescent));
        // A check that came due while the machine slept runs as it wakes,
        // so the loop needn't look at the clock each minute.
        updater.follow_wakes(nia_sync::wake::subscribe());
        // Whatever restarts this engine into another version (an update, a
        // newer install, a channel switch's update), the store it leaves is
        // one every version reads.
        // (Held weakly: the hook is process-wide and outlives this graph;
        // a strong hold kept a shut-down engine's whole graph alive.)
        let version_change_docs = core.doc_host.downgrade();
        let version_change_registry = core.workspace.downgrade();
        nia_update::set_before_restart(move || {
            // Only this process's live engine restarts it: with its graph
            // gone there is nothing left to prepare.
            let (Some(version_change_docs), Some(version_change_registry)) =
                (version_change_docs.upgrade(), version_change_registry.upgrade())
            else {
                return;
            };
            // No more deltas from here (a debounced registry save is whole
            // too), the registry saved whole (older builds don't read row
            // deltas), then every chat saved whole and the WAL folded in.
            version_change_docs.store().stop_snapshot_deltas();
            version_change_registry.flush();
            version_change_docs.prepare_for_version_change();
        });
        if let Some(mut token_changes) = edge.as_ref().and_then(EdgeConfig::token_changes)
        {
            let updater_for_tokens = updater.clone();
            let wake = tokio::spawn(async move {
                while token_changes.changed().await.is_ok() {
                    updater_for_tokens.check_now();
                }
            });
            core.set_updater_wake(wake);
        }
        core.set_updater(updater);
        core.start_feedback_runtime(core.bot_deps());
        tracing::info!(device_id = %core.device_id, "engine core assembled");
        // Managed ACP adapters install in the background at boot (agents
        // whose CLI is present but whose adapter isn't yet), so a first chat
        // never waits on — or dies inside — an npm run.
        nia_harness::acp::prewarm_managed_adapters();

        let host_relay = edge.as_ref().map(|edge| {
            let mut link_config =
                nia_rpc::LinkCacheConfig::new(edge.url.clone(), Arc::new(auth.clone()));
            link_config.group_key = edge.group_key_source();
            // Registry-dark dial gate: devices with no recent presence fail
            // fast with zero dials; presence returning un-parks them (the
            // peer-alive hook below clears any cooldown at the same moment).
            let workspace_for_liveness = core.workspace.clone();
            link_config.liveness = Some(Arc::new(move |device_id: &str| {
                workspace_for_liveness.peer_liveness(device_id)
            }));
            // Prove which device dials (its registered plugin key), so the
            // peer's edge stamps it and the peer knows who's asking
            // (`Caller::Peer{device}`); without a key, dials go unstamped.
            let (proof_dir, proof_device) = (config.data_dir.clone(), core.device_id.clone());
            link_config.caller_proof = Some(Arc::new(move |target: &str, conn_id: &str, ts: i64| {
                let (key, signature) =
                    plugins::signing::device_link_proof(&proof_dir, target, conn_id, ts)?;
                Some(nia_rpc::CallerProof { device: proof_device.clone(), key, signature })
            }));
            let links = nia_rpc::LinkCache::new(link_config);
            let links_for_presence = links.clone();
            core.workspace
                .set_peer_alive_hook(Arc::new(move |device_id: &str| {
                    links_for_presence.reset_cooldown(device_id);
                }));
            core.set_links(links);
            core.start_host_relay(&edge.url)
        });

        let notifier = desktop_notify::enabled()
            .then(|| desktop_notify::spawn(&core, config.data_dir.clone()));
        Ok(EngineRuntime {
            core,
            host_relay: std::sync::Mutex::new(host_relay),
            notifier: std::sync::Mutex::new(notifier),
        })
    }

    /// Run until ctrl-c: auth (pairing or dev), sessions engine + doc host + command
    /// executor, IPC server, and — when edge+auth are ready — the device-room host
    /// relay + peer link cache (targetDeviceId routing).
    pub async fn run(self) -> anyhow::Result<()> {
        let config = self.config;
        tracing::info!(data_dir = %config.data_dir.display(), "engine starting");
        sessions::expect_ipc_port(true);

        std::fs::create_dir_all(&config.data_dir)?;
        activity::init(&config.data_dir);
        let _ = log_viewer::ensure_started(&config.data_dir);
        update_trial::boot(&config.data_dir)?;
        let auth = Self::build_auth(&config).await;
        let pairing_watch = watch_pairing_handover(auth.clone());
        let mut auth_state = auth.watch_state();
        let workspace_scope = Self::initial_workspace_scope(&auth);
        let profile = Self::resolve_profile(&config, &auth, workspace_scope)?;
        let profile = profile
            .ok_or_else(|| EngineError::Other("synced workspace profile is not ready".into()))?;

        // The auth is kept here too: the sign-out watcher asks it whether
        // the device is still in a group, and the runtime takes it over.
        let group_watch = auth.clone();
        let runtime = Self::assemble_runtime(&config, auth, profile).await?;
        // The desktop app or `nia update` may install a newer binary under
        // a running service; restart into it once no run or terminal is live.
        if let Some(updater) = runtime.core().updater() {
            updater.restart_when_superseded();
        }

        // A daemon exists to serve this port, so a bind failure is fatal here —
        // unlike the headed app, which can still work over its in-process
        // transport (see `serve_ipc`). A port taken by something else is not
        // a failure: the engine serves on the next free one and says which.
        let (stop_tx, mut stop_rx) = tokio::sync::mpsc::unbounded_channel();
        let service: Arc<dyn RpcService> = Arc::new(HeadlessRpc {
            inner: runtime.core().rpc_service(),
            doc_host: runtime.core().doc_host.clone(),
            stop_tx,
        });
        let (served_port, server) =
            serve_ipc_or_next(config.ipc_port, &config.data_dir, service).await?;
        // Only a port this process actually serves goes to agents: the
        // injected MCP server must dial back into THIS engine. (Its bearer
        // first: a run revived on boot waits on the port, then reads both.)
        runtime
            .core()
            .sessions
            .set_ipc_token_file(nia_rpc::ipc_auth::agent_token_path(&config.data_dir));
        // Agents' Nia tools come from this engine itself (before the port:
        // a run revived on boot waits on the port, then reads both).
        if let Err(err) = runtime
            .core()
            .sessions
            .serve_mcp_endpoint(runtime.core().rpc_service())
            .await
        {
            tracing::warn!(error = %err, "agent MCP endpoint not served; agents get `nia mcp`");
        }
        runtime.core().sessions.set_ipc_port(served_port);
        update_trial::prove_and_commit(runtime.core(), &config);
        let corruption_watch =
            watch_store_corruption(runtime.core().doc_host.store().path().to_path_buf(), false);

        tokio::select! {
            result = shutdown_signal() => {
                // Stopped from outside mid-trial (a sleep, a restart): not the
                // release's fault, and the record should say so.
                nia_update::transaction::note_trial_interrupted();
                result?
            }
            requested = stop_rx.recv() => {
                if requested.is_some() {
                    tracing::info!("headless shutdown requested over IPC");
                }
            }
            _ = wait_for_signed_out(&mut auth_state, || group_watch.in_a_group()),
                if workspace_scope == WorkspaceScope::Synced =>
            {
                // Edge transports observe the same auth signal and close at
                // once. Leave a brief reply window for a SignOut RPC before
                // the localhost server itself is aborted.
                runtime.disconnect_edge();
                tracing::info!("headless authentication revoked; stopping synced runtime");
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
        }
        tracing::info!("shutting down");
        corruption_watch.abort();
        pairing_watch.abort();
        server.abort();
        runtime.shutdown().await;
        Ok(())
    }
}

/// How often a member looks for a device waiting for the group key.
const PAIRING_HANDOVER_INTERVAL: std::time::Duration = std::time::Duration::from_secs(30);

/// Keep handing the group key to the devices that joined later.
///
/// The key of a group that already had one is not derived by the joiner: a
/// member wraps it to the joiner's key and the relay carries it. Nothing
/// pushes it — the joiner asks, and a member answers. So a member has to
/// look, and it has to look on its own: the hand-over rode along with the
/// pairing panel (an RPC the UI calls), which left a joiner waiting for a
/// key that only arrived when a human opened the settings on another
/// device. The engine looks every half minute instead.
fn watch_pairing_handover(auth: Auth) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        if !auth.pairing_enabled() {
            return;
        }
        loop {
            tokio::time::sleep(PAIRING_HANDOVER_INTERVAL).await;
            // A device that has never paired has nothing to collect and
            // nothing to hand over: don't ask the relay on its behalf.
            let Some(pairing) = auth.pairing() else { continue };
            if !pairing.looks_for_a_group() {
                continue;
            }
            if let Err(err) = auth.pairing_status().await {
                tracing::debug!(error = %err, "pairing: the relay did not answer");
            }
        }
    })
}

/// A docs store that reports corruption while running can't be trusted with
/// another write, and every chat it holds is stuck behind it. Its next open
/// checks it in full and rebuilds it ([`nia_sync::DocsStore::open`]). A
/// headless machine restarts at once for that (its unit starts it again in a
/// second): nobody is there to restart it, and a waiting message would wait for
/// good. Elsewhere the next start does it.
fn watch_store_corruption(store: PathBuf, restart: bool) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            if nia_sync::corruption_seen() {
                nia_sync::request_store_check(&store);
                if restart {
                    tracing::error!("the docs store is damaged; restarting to rebuild it");
                    std::process::exit(STORE_DAMAGED_EXIT);
                }
                tracing::error!("the docs store is damaged; it's rebuilt on the next start");
                return;
            }
        }
    })
}

/// An engine restarting to rebuild a damaged store.
const STORE_DAMAGED_EXIT: i32 = 70;

/// Whether a stopping engine's cut-off turns stay ended rather than revive on
/// the next boot ([`EngineCore::shutdown`] asks): a synced engine whose group
/// is gone by the time it stops, whichever stop reached it first — the auth
/// watcher, or the app's StopEngine right after its SignOut. Leaving the group
/// is the user ending the session, like a Stop; the device identity stays. A
/// local engine has no group as a matter of course.
///
/// A device that is in a group but still waits for the group's key has no
/// `org_id` yet — it is not signed in, but it has not left the group either.
/// It must revive: it is waiting for a member to hand the key over, and the
/// member is what revives it.
pub(crate) fn forgoes_revival(
    scope: WorkspaceScope,
    auth: &AuthState,
    in_group: bool,
) -> bool {
    scope == WorkspaceScope::Synced && auth.org_id().is_none() && !in_group
}

/// Wait for the session to end: the device has no group any more.
///
/// A device that is in a group but still waits for the group's key has no
/// `org_id` yet — it is not signed in, but it has NOT left the group either.
/// Stopping there ended the engine for a device that was only waiting for a
/// member to hand the key over, and it came back on the local workspace
/// (where none of its chats are), for ever.
///
/// `in_group` says whether the device is still a member of a group; only a
/// device that is in no group at all has ended its session.
async fn wait_for_signed_out(
    state: &mut tokio::sync::watch::Receiver<AuthState>,
    in_group: impl Fn() -> bool,
) {
    loop {
        if state.borrow().org_id().is_none() && !in_group() {
            return;
        }
        if state.changed().await.is_err() {
            return;
        }
    }
}

/// Ctrl-C or SIGTERM. systemd/launchd stop (and the auto-updater's service
/// restart) deliver SIGTERM — without catching it the daemon dies mid-write
/// and every stop takes the crash-recovery path instead of the graceful drain.
async fn shutdown_signal() -> std::io::Result<()> {
    #[cfg(unix)]
    {
        let mut sigterm =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
        tokio::select! {
            result = tokio::signal::ctrl_c() => result,
            _ = sigterm.recv() => Ok(()),
        }
    }
    #[cfg(not(unix))]
    {
        tokio::signal::ctrl_c().await
    }
}

/// Serve the typed RPC on the localhost IPC port.
///
/// Both engines call this: the headless daemon, and the headed app's embedded
/// engine. That second case is the point — an embedded engine that keeps the
/// port to itself forces anyone wanting a second viewport (the terminal app) to
/// stop the desktop app, start a daemon, and start it again in the right order.
/// Serving here means any viewport can just attach.
///
/// Localhost only, exactly as before: this widens *which process* can serve the
/// port, not who can reach it.
///
/// Every call mints a fresh bearer at `{data_dir}/ipc-token` (0600) that each
/// handshake must present ([`nia_rpc::ipc_auth`]); viewports and the CLI
/// read it at dial time. Agents' `nia mcp` servers get the agent-scoped
/// one (`{data_dir}/ipc-token-agent`), which reaches only their tools'
/// methods ([`nia_rpc::agent_allowed`]). The caller owns `data_dir` (it holds the
/// [`InstanceLock`]), so rotating the file before binding cannot strand
/// another engine's clients — and a client that sees the port open always
/// finds the new token already published.
///
/// The port asked for, or an error: the engine serves on exactly this one.
/// Returns the port served on.
pub async fn serve_ipc(
    port: u16,
    data_dir: &Path,
    service: std::sync::Arc<dyn nia_rpc::RpcService>,
) -> std::io::Result<(u16, tokio::task::JoinHandle<()>)> {
    let tokens = nia_rpc::ipc_auth::issue_tokens(data_dir)?;
    let service = activity::observe(service);
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await?;
    tracing::info!(port, "IPC server listening");
    // Which port it ended up on, said in its data dir: whoever talks to
    // this engine asks there, not at the port it wished for.
    let _ = nia_launch::publish_port(data_dir, port);
    let server = tokio::spawn(nia_rpc::serve_ws_listener_scoped(
        listener, service, tokens,
    ));
    Ok((port, server))
}

/// The port asked for, or the next free one after it when something else
/// holds it: another Nia install, or an unrelated program that took the
/// port. A taken port must not stop the engine (and leave the app mute).
///
/// Which port it ended up on is said in `{data_dir}/ipc-port`
/// ([`nia_launch::publish_port`]), so the app that started it finds it
/// there.
pub async fn serve_ipc_or_next(
    port: u16,
    data_dir: &Path,
    service: std::sync::Arc<dyn nia_rpc::RpcService>,
) -> std::io::Result<(u16, tokio::task::JoinHandle<()>)> {
    // The tokens first, before any port opens: a client that sees the port
    // open must find the new token already published (the caller holds
    // the data dir, so rotating the file strands nobody).
    let tokens = nia_rpc::ipc_auth::issue_tokens(data_dir)?;
    let service = activity::observe(service);
    let mut last = std::io::Error::other("no free IPC port");
    for candidate in port..port.saturating_add(nia_launch::PORT_SEARCH) {
        match tokio::net::TcpListener::bind(("127.0.0.1", candidate)).await {
            Ok(listener) => {
                if candidate != port {
                    tracing::warn!(
                        port,
                        served = candidate,
                        "the IPC port was taken; serving on the next free one"
                    );
                }
                tracing::info!(port = candidate, "IPC server listening");
                let _ = nia_launch::publish_port(data_dir, candidate);
                let server = tokio::spawn(nia_rpc::serve_ws_listener_scoped(
                    listener, service, tokens,
                ));
                return Ok((candidate, server));
            }
            Err(error) => last = error,
        }
    }
    Err(last)
}

/// Best-effort human name for this device's registry row.
/// This device's platform name, as its registry row records it:
/// `NIA_DEVICE_PLATFORM` when set, else the OS.
fn device_platform() -> String {
    std::env::var("NIA_DEVICE_PLATFORM")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| std::env::consts::OS.to_string())
}

fn local_device_name(device_id: &str) -> String {
    select_local_device_name(
        [
            nia_env::var("DEVICE_NAME"),
            native_friendly_device_name(),
            std::env::var("HOSTNAME").ok(),
            gethostname::gethostname().into_string().ok(),
            std::fs::read_to_string("/etc/hostname").ok(),
        ],
        device_id,
        std::env::consts::OS,
    )
}

fn select_local_device_name(
    candidates: impl IntoIterator<Item = Option<String>>,
    device_id: &str,
    platform: &str,
) -> String {
    candidates
        .into_iter()
        .flatten()
        .map(|name| name.trim().to_string())
        .find(|name| !name.is_empty())
        .unwrap_or_else(|| {
            let platform = match platform {
                "macos" => "macOS",
                "windows" => "Windows",
                "linux" => "Linux",
                _ => "Local",
            };
            let short_id: String = device_id.chars().take(8).collect();
            format!("{platform} device {short_id}")
        })
}

#[cfg(target_os = "macos")]
fn native_friendly_device_name() -> Option<String> {
    let output = std::process::Command::new("/usr/sbin/scutil")
        .args(["--get", "ComputerName"])
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

#[cfg(not(target_os = "macos"))]
fn native_friendly_device_name() -> Option<String> {
    #[cfg(target_os = "windows")]
    return std::env::var("COMPUTERNAME").ok();

    #[cfg(not(target_os = "windows"))]
    None
}

#[cfg(all(test, windows))]
mod identity_lock_retry_tests {
    use super::*;

    /// A concurrent holder of the lock file (share_mode(0)) fails the open
    /// with ERROR_SHARING_VIOLATION, which Rust reports as
    /// ErrorKind::Uncategorized, not PermissionDenied. acquire must retry
    /// through that error until the holder releases; before the fix the
    /// retry loop never matched it and startup failed outright.
    #[test]
    fn acquire_retries_through_sharing_violations() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("device-id.lock");

        // Hold the file exclusively for 50ms, then release. The retry loop
        // has a 200 x 5ms budget, so the timing is comfortable.
        {
            use std::os::windows::fs::OpenOptionsExt;
            let holder = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .share_mode(0)
                .open(&path)
                .unwrap();
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(50));
                drop(holder);
            });
        }

        let lock = DeviceIdentityLock::acquire(dir.path());
        assert!(
            lock.is_ok(),
            "acquire did not retry through the sharing violation"
        );
    }
}

#[cfg(test)]
mod device_name_tests {
    use super::select_local_device_name;

    fn name(candidates: &[Option<&str>], device_id: &str, platform: &str) -> String {
        select_local_device_name(
            candidates
                .iter()
                .map(|candidate| candidate.map(str::to_string)),
            device_id,
            platform,
        )
    }

    #[test]
    fn explicit_override_wins_and_is_trimmed() {
        assert_eq!(
            name(
                &[Some("  Studio Mac  "), Some("system-host")],
                "17bc0aa2-rest",
                "macos"
            ),
            "Studio Mac"
        );
    }

    #[test]
    fn native_friendly_name_wins_over_hostnames() {
        assert_eq!(
            name(
                &[
                    None,
                    Some("MacBook Pro de Jose"),
                    None,
                    Some("MacBook-Pro.local"),
                ],
                "17bc0aa2-rest",
                "macos"
            ),
            "MacBook Pro de Jose"
        );
    }

    #[test]
    fn windows_computer_name_is_used_when_present() {
        assert_eq!(
            name(
                &[None, Some("DESKTOP-123"), Some("shell-host")],
                "17bc0aa2-rest",
                "windows"
            ),
            "DESKTOP-123"
        );
    }

    #[test]
    fn blank_candidates_are_ignored() {
        assert_eq!(
            name(
                &[Some("  "), None, Some("\n"), Some("linux-box")],
                "17bc0aa2-rest",
                "linux"
            ),
            "linux-box"
        );
    }

    #[test]
    fn final_fallback_is_platform_specific_and_distinct() {
        assert_eq!(
            name(&[None, Some(" ")], "17bc0aa2-rest", "linux"),
            "Linux device 17bc0aa2"
        );
    }
}

/// Trimmed env var or the given default.
fn env_or(key: &str, default: &str) -> String {
    std::env::var(key)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| default.to_string())
}

/// Whether this engine runs in device-pairing mode
/// (`docs/plans/2026-12-02-device-pairing.md`): the device's own key is its
/// identity, and the group replaces the organization. `NIA_PAIRING=0` keeps
/// the historical account/dev identity, for tests.
pub fn pairing_enabled() -> bool {
    std::env::var("NIA_PAIRING")
        .map(|value| !matches!(value.trim(), "0" | "false" | "no"))
        .unwrap_or(true)
}

/// This installation's device identity: the id peers address this device by.
///
/// In pairing mode the id IS the device's fingerprint — the relay knows
/// devices by that id, the workspace's device rows carry it, and every
/// peer-to-peer call is addressed by it. Without pairing the installation's
/// own id file names it.
#[derive(Debug, Clone)]
pub struct DeviceIdentity {
    /// The id this device is known by.
    pub id: String,
}

/// This installation's device identity.
pub fn device_identity(data_dir: &Path) -> Result<DeviceIdentity, EngineError> {
    std::fs::create_dir_all(data_dir)?;
    let pairing_id = if pairing_enabled() {
        // The pairing identity is created once per data dir; hold the identity
        // lock so two processes racing for it cannot end up with two ids.
        let _identity_lock = DeviceIdentityLock::acquire(data_dir)?;
        nia_client::pairing::DeviceIdentity::load(data_dir)
            .ok()
            .flatten()
            .map(|identity| identity.device_id().to_owned())
    } else {
        None
    };
    Ok(DeviceIdentity {
        id: match pairing_id {
            Some(id) => id,
            // No pairing identity: the installation's own id file.
            None => load_or_create_device_id(data_dir)?,
        },
    })
}

/// Stable per-installation device id, persisted at `{data_dir}/device-id`.
fn load_or_create_device_id(data_dir: &Path) -> Result<String, EngineError> {
    std::fs::create_dir_all(data_dir)?;
    // EngineInfo is resolved before the lifetime InstanceLock is acquired, so
    // identity creation and legacy repair need their own short critical section.
    // The OS releases this lock after a crash; unlike a create_new lockfile it
    // cannot strand an installation permanently.
    let _identity_lock = DeviceIdentityLock::acquire(data_dir)?;
    let path = data_dir.join("device-id");
    let recovering_empty = match std::fs::read_to_string(&path) {
        Ok(id) if !id.trim().is_empty() => return Ok(id.trim().to_string()),
        // Older releases used truncate+write. A crash between those operations
        // left a zero-byte file that is safe to replace with a fresh identity.
        Ok(_) => true,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => false,
        Err(err) => return Err(err.into()),
    };

    let id = new_id();
    let temp_path = data_dir.join(format!(
        ".device-id.tmp-{}-{}",
        std::process::id(),
        new_id()
    ));
    let write_result = (|| -> Result<(), EngineError> {
        let mut temp = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp_path)?;
        temp.write_all(id.as_bytes())?;
        temp.sync_all()?;
        Ok(())
    })();
    if let Err(err) = write_result {
        let _ = std::fs::remove_file(&temp_path);
        return Err(err);
    }

    // Fresh installs use create-if-absent. Legacy empty files need an atomic
    // same-directory replacement on Unix; the Windows fallback runs under the
    // identity lock and remains recoverable if interrupted.
    let publish_result = if recovering_empty {
        match std::fs::read_to_string(&path) {
            Ok(id) if !id.trim().is_empty() => {
                let _ = std::fs::remove_file(&temp_path);
                return Ok(id.trim().to_string());
            }
            Ok(_) => replace_empty_device_id(&temp_path, &path),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                std::fs::hard_link(&temp_path, &path)
            }
            Err(err) => Err(err),
        }
    } else {
        std::fs::hard_link(&temp_path, &path)
    };
    let _ = std::fs::remove_file(&temp_path);
    match publish_result {
        Ok(()) => Ok(id),
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
            let winner = std::fs::read_to_string(&path)?;
            if winner.trim().is_empty() {
                Err(EngineError::Other(format!(
                    "invalid device identity {}: file is empty",
                    path.display()
                )))
            } else {
                Ok(winner.trim().to_string())
            }
        }
        Err(err) => Err(err.into()),
    }
}

struct DeviceIdentityLock {
    _file: std::fs::File,
}

/// This data dir's device-identity lock, held while an identity is created.
///
/// The OS releases it when the process dies, so it cannot strand an
/// installation; a failure to take it is not fatal (the identity is still
/// created, two racing processes may disagree on it).
pub(crate) fn identity_lock(data_dir: &Path) -> Option<DeviceIdentityLock> {
    match DeviceIdentityLock::acquire(data_dir) {
        Ok(lock) => Some(lock),
        Err(err) => {
            tracing::warn!(error = %err, "could not lock the device identity");
            None
        }
    }
}

impl DeviceIdentityLock {
    fn acquire(data_dir: &Path) -> Result<Self, EngineError> {
        let path = data_dir.join("device-id.lock");
        let mut options = std::fs::OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);

        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.share_mode(0);
            let mut retries = 200;
            let file = loop {
                match options.open(&path) {
                    Ok(file) => break file,
                    // share_mode(0) means a concurrent holder fails the open
                    // with ERROR_SHARING_VIOLATION (raw os error 32), which
                    // Rust maps to ErrorKind::Uncategorized, not
                    // PermissionDenied. Retry through both.
                    Err(err)
                        if (err.raw_os_error()
                            == Some(
                                windows_sys::Win32::Foundation::ERROR_SHARING_VIOLATION as i32,
                            )
                            || err.kind() == std::io::ErrorKind::PermissionDenied)
                            && retries > 0 =>
                    {
                        retries -= 1;
                        std::thread::sleep(std::time::Duration::from_millis(5));
                    }
                    Err(err) => return Err(err.into()),
                }
            };
            return Ok(Self { _file: file });
        }

        #[cfg(not(windows))]
        let file = options.open(&path)?;

        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
            loop {
                if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) } == 0 {
                    break;
                }
                let err = std::io::Error::last_os_error();
                if err.raw_os_error() != Some(libc::EINTR) {
                    return Err(err.into());
                }
            }
        }

        #[cfg(not(windows))]
        Ok(Self { _file: file })
    }
}

fn replace_empty_device_id(temp_path: &Path, path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        std::fs::rename(temp_path, path)
    }
    #[cfg(not(unix))]
    {
        match std::fs::remove_file(path) {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(err),
        }
        std::fs::hard_link(temp_path, path)
    }
}

#[cfg(test)]
mod revival_tests {
    use super::*;

    #[test]
    fn only_an_ungrouped_synced_engine_forgoes_revival() {
        assert!(forgoes_revival(
            WorkspaceScope::Synced,
            &AuthState::SignedOut,
            false
        ));
        let user = AuthUser {
            id: "u".into(),
            email: "u@example.com".into(),
            name: None,
        };
        assert!(!forgoes_revival(
            WorkspaceScope::Synced,
            &AuthState::SignedIn {
                user: user.clone(),
                org_id: Some("o".into()),
            },
            true
        ));
        // A paired device that left its group is signed in as itself but has
        // no session left to revive.
        assert!(forgoes_revival(
            WorkspaceScope::Synced,
            &AuthState::SignedIn {
                user: user.clone(),
                org_id: None,
            },
            false
        ));
        // A device that is in a group but still waits for the group's key is
        // not signed in, but it has not left the group: it must revive, or
        // the member that hands the key over has nothing to hand it to.
        assert!(!forgoes_revival(
            WorkspaceScope::Synced,
            &AuthState::SignedIn {
                user: user.clone(),
                org_id: None,
            },
            true
        ));
        for scope in [WorkspaceScope::Local, WorkspaceScope::Development] {
            assert!(!forgoes_revival(scope, &AuthState::SignedOut, false));
            assert!(!forgoes_revival(scope, &AuthState::SignedOut, true));
        }
    }
}
