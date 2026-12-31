//! EngineRpc — the engine-side `RpcService`: sessions + docs + the workspace-doc
//! entity surface.
//!
//! Methods (feature-inventory §2):
//! - `ListHarnesses` → `[HarnessDescriptor]`
//! - `ListModels {harness}` → `[Model]`
//! - `QueueCommand {chatId, command}` → `{commandId}` (durable doc command)
//! - `WatchDocMessages {chatId}` → stream of joined `SessionMessageEntry[]`,
//!   re-emitted on every doc change
//! - `WatchChats` / `WatchDevices` → streams of the workspace doc's entity rows
//! - `WatchSessions` → stream of `Session[]`: this engine's live statuses merged with
//!   remote devices' workspace session rows
//! - `Mutate {op, …}` → `{ok}` — workspace entity mutations (createChat, renameChat,
//!   setChatArchived, deleteChat, renameDevice, removeDevice, markChatSeen)
//! - `EngineInfo` → `{deviceId, workspaceScope}` — this runtime's fixed identity
//!   and data boundary (never forwarded)
//! - `LocalDevice` → `{deviceId}` — legacy engine identity (never forwarded)
//! - AuthRpc (feature-inventory §2): `AuthStatus` (stream) and `SignOut` —
//!   the device's own pairing identity, no account and no provider
//! - Repos (§3.5): `ListRepos`, `AddRepo {path}`, `CloneRepo {url}`,
//!   `CreateRepo {name}`, `ListBranches {repoPath}` (default branch first),
//!   `ListFolders {path?}`, `CreateWorktree {repoPath, branch}`, `DeleteWorktree
//!   {repoPath, worktreePath}`; `WatchCheckoutDiffs` → stream of `CheckoutDiff[]`
//! - Workspace files: lazy directory listing, recursive path search, bounded text
//!   reads, hash-guarded writes, and a checkout-scoped filesystem change stream.
//! - Terminals (§3.4): `OpenTerminal {chatId, cols, rows, cwd?}` → `TerminalSession`,
//!   `SubscribeTerminal {terminalId, afterSeq?}` → stream of `TerminalEvent`
//!   (replay then live tail), `WriteTerminal {terminalId, data}`, `ResizeTerminal`,
//!   `CloseTerminal`. M5 is single-user local: per-user owner checks land with
//!   real multi-account auth in M6.
//! - Agent accounts (§3.7): `ListAgentAccounts {forceUsage?}` →
//!   `AgentAccountsSnapshot`, `ActivateAgentAccount`/`ForgetAgentAccount`
//!   `{harness, accountId}` → snapshot, `StartAgentLogin {harness}` →
//!   `{loginId, url, mode}`, `CompleteAgentLogin {loginId, code}` → snapshot,
//!   `PollAgentLogin {loginId}`, `CancelAgentLogin {loginId}`.
//! - Uploads (§3.7): `UploadChunk {uploadId, data, seq?}`,
//!   `UploadCommit {uploadId, fileName}` → `{path}`,
//!   `ReadAttachmentChunk {path, offset}` → `{name, mimeType, data, nextOffset,
//!   done}` (path-jailed to the uploads dir + workspace-known chat cwds),
//!   `ReadChatImageChunk {chatId, path, offset}` → the same reply, for an image
//!   a reply names in Markdown (jailed to that one chat's working folder, no
//!   link followed).
//! - Tool outputs: `ReadToolOutput {chatId, toolId, offset}` → `ToolOutputChunk`
//!   (`{text, nextOffset, done, bytes, lines, trimmed, exitCode?}`): one command's
//!   whole output from this host's run journal, redacted as the doc's tail is
//!   ([`crate::tool_output`]). Answered only by the chat's host; a command it
//!   has no record of fails `tool_output.unavailable`, one still running
//!   `tool_output.not_finished` (capability error codes).
//!
//! ## Device-addressed routing (`targetDeviceId`, feature-inventory §2.1)
//!
//! ControlRpc methods are relay-forwardable: params may carry `targetDeviceId`. When it
//! names another device, the call is forwarded verbatim over that device's relay DO via
//! the [`LinkCache`] — the remote engine sees its own id and handles locally, so the
//! forward can never loop. Streaming methods are proxied by re-subscribing remotely and
//! piping items. To make another method device-addressable, nothing per-method is needed
//! beyond listing it in [`forwardable`] (and [`is_stream_method`] if it streams);
//! handlers stay transport-agnostic. This includes the workspace file surface,
//! whose checkout always lives on the routed target device.

mod agent_gate;
mod device_stats;
mod remote_plugins;
mod voice_chat;
mod voice_remote;
use async_trait::async_trait;
use base64::Engine as _;
use futures::StreamExt;
use futures::stream::BoxStream;
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::time::Duration;
use tokio::sync::watch;

use nia_doc::{MessagePart, SessionCommandPayload};
use nia_proto::{
    AgentEvent, ChatConfig, CreateWorktreeOutcome, EngineInfo, HarnessId, HarnessUpdatePolicy,
    ProjectActionDraft, Space, ToolCall, WorkspaceScope,
};
use nia_rpc::{
    LinkCache, RpcError, RpcReply, RpcService, capability_errors, methods, parse_params,
};

use crate::agent_accounts::AgentAccounts;
use crate::auth::Auth;
use crate::change_requests::CheckoutChangeRequests;
use crate::diff_sync::CheckoutDiffSync;
use crate::doc_host::DocHost;
use crate::project_actions::ProjectActionsStore;
use crate::registry::HarnessRegistry;
use crate::repos::{Repos, session_home_dir};
use crate::sessions::SessionsEngine;
use crate::source_control::{ChangeRequestError, GitHubCli};
use crate::terminals::Terminals;
use crate::uploads::Uploads;
use crate::workspace_host::WorkspaceHost;

const FILE_SEARCH_RPC_TIMEOUT: Duration = Duration::from_secs(6);
const FILE_SEARCH_FEATURED_PATHS: usize = 32;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ChatParams {
    chat_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListModelsParams {
    harness: HarnessId,
    #[serde(default)]
    force: bool,
}

/// Where a composer catalog is read: a chat's folder, a project's, or a path,
/// on this device.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ComposerCatalogParams {
    harness: HarnessId,
    #[serde(default)]
    chat_id: Option<String>,
    #[serde(default)]
    space_id: Option<String>,
    #[serde(default)]
    path: Option<String>,
    /// Ask the provider again even when a kept catalog is fresh (a plugin or
    /// account just changed).
    #[serde(default)]
    force: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SetHarnessEnabledParams {
    harness: HarnessId,
    enabled: bool,
}

async fn update_harness_enabled(
    registry: &HarnessRegistry,
    harness: HarnessId,
    enabled: bool,
) -> Result<(), RpcError> {
    registry
        .set_enabled(harness, enabled)
        .map_err(RpcError::Failed)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct HarnessUpdateParams {
    #[serde(default)]
    harness: Option<HarnessId>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DismissHarnessUpdateParams {
    harness: HarnessId,
    #[serde(default)]
    version: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SetHarnessUpdatePolicyParams {
    harness: HarnessId,
    policy: HarnessUpdatePolicy,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct QueueCommandParams {
    chat_id: String,
    command: SessionCommandPayload,
    /// Queued attachments (bytes already committed locally as `pending://`
    /// refs) the engine delivers to a remote host AFTER the command is
    /// durably queued — never as a gate in front of it.
    #[serde(default)]
    transfers: Vec<crate::uploads::AttachmentTransfer>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RelayCommandParams {
    chat_id: String,
    /// The full command entry, client-minted id included — the exactly-once
    /// key the host claims in its processed ledger before executing.
    entry: nia_doc::SessionCommandEntry,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TakeProjectActionSetupParams {
    chat_id: String,
    command_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct QueueMessageParams {
    chat_id: String,
    text: String,
    #[serde(default)]
    attachments: Vec<String>,
    /// Keep this row visible during the current turn even when the harness
    /// supports mid-turn steering.
    #[serde(default)]
    hold_for_turn_end: bool,
    /// The row's `pending://` bytes, already committed locally. A Cloud-hosted
    /// chat's row waits until they're in the edge's store.
    #[serde(default)]
    transfers: Vec<crate::uploads::AttachmentTransfer>,
    /// Chat config picked when this message was queued (e.g. a provider or
    /// model switch made while the previous turn was still running).
    #[serde(default)]
    config: Option<ChatConfig>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct QueuedMessageParams {
    chat_id: String,
    id: String,
    /// Present for UpdateQueuedMessage only; empty text deletes the row.
    #[serde(default)]
    text: String,
    /// Present for MoveQueuedMessage only.
    #[serde(default)]
    to_index: usize,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BeginQueuedMessageEditParams {
    chat_id: String,
    id: String,
    editor_device_id: String,
    editor_instance_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RenewQueuedMessageEditParams {
    chat_id: String,
    id: String,
    lease_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
enum FinishQueuedMessageEditAction {
    Commit,
    Cancel,
    Discard,
    ReleaseUnchanged,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FinishQueuedMessageEditParams {
    chat_id: String,
    id: String,
    lease_id: String,
    action: FinishQueuedMessageEditAction,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    expected_text_hash: Option<String>,
    #[serde(default)]
    attachments: Option<Vec<String>>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RepoPathParams {
    /// `repoPath` per §3.5 (the §2.1 shorthand `repo` is accepted as an alias).
    #[serde(alias = "repo")]
    repo_path: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CheckoutChangeRequestParams {
    cwd: String,
    #[serde(default)]
    branch: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SwitchRefParams {
    /// The checkout to switch — a session's cwd (main folder or worktree).
    repo_path: String,
    ref_name: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreateWorktreeParams {
    #[serde(alias = "repo")]
    repo_path: String,
    branch: String,
    #[serde(default)]
    space_id: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DeleteWorktreeParams {
    #[serde(alias = "repo")]
    repo_path: String,
    #[serde(alias = "path")]
    worktree_path: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DiscardWorkingTreeParams {
    chat_id: String,
    checkout_id: String,
    expected_checksum: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListProjectActionsParams {
    space_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpsertProjectActionParams {
    space_id: String,
    #[serde(default)]
    action_id: Option<String>,
    action: ProjectActionDraft,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DeleteProjectActionParams {
    space_id: String,
    action_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BackgroundTaskParams {
    chat_id: String,
    task_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AwaitBackgroundParams {
    chat_id: String,
    task_ids: Vec<String>,
    #[serde(default)]
    waiting: Option<bool>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StopWaitingParams {
    chat_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RegisterDelegatedParams {
    chat_id: String,
    child_chat_id: String,
    message_id: String,
    mode: Option<nia_proto::DelegationMode>,
    completion_wake: Option<nia_proto::CompletionWake>,
    title: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpdateDelegatedParams {
    chat_id: String,
    task_id: String,
    action: String,
    status: Option<nia_proto::DelegatedStatus>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct NoteHandedParams {
    chat_id: String,
    index: usize,
    handed_chat_id: String,
    title: Option<String>,
    #[serde(default)]
    message: bool,
}

#[derive(Debug, Deserialize)]
struct AsyncDelegationParams {
    enabled: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RunProjectActionParams {
    space_id: String,
    chat_id: String,
    action_id: String,
    cols: u16,
    rows: u16,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListFoldersParams {
    #[serde(default)]
    path: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FileSearchParams {
    query: String,
    #[serde(default)]
    chat_id: Option<String>,
    #[serde(default)]
    space_id: Option<String>,
    /// Existing linked worktree selected for a new chat. The engine accepts it
    /// only after verifying it against the space repository's worktree list.
    #[serde(default)]
    path: Option<String>,
}

fn tool_file_path(call: &ToolCall) -> Option<&str> {
    match call {
        ToolCall::ReadFile { path }
        | ToolCall::WriteFile { path, .. }
        | ToolCall::EditFile { path, .. } => Some(path),
        ToolCall::ApplyPatch { path } | ToolCall::Search { path, .. } => path.as_deref(),
        ToolCall::Exec { .. }
        | ToolCall::Glob { .. }
        | ToolCall::WebFetch { .. }
        | ToolCall::WebSearch { .. }
        | ToolCall::Todo { .. }
        | ToolCall::Mcp { .. }
        | ToolCall::Unknown { .. } => None,
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct OpenTerminalParams {
    chat_id: String,
    cols: u16,
    rows: u16,
    /// Explicit working directory (new-chat canvas: the selected project
    /// folder, or `~`). When omitted, the chat row's cwd is used, then the
    /// space named by a `space-canvas:{spaceId}` chat id.
    #[serde(default)]
    cwd: Option<String>,
}

/// Matches the UI canvas panel key (`AppState::panel_session_key`).
const CANVAS_TERMINAL_PREFIX: &str = "space-canvas:";

/// The folder a chat with this `cwd` may show reply images from (see
/// `chat_image_sources`), as configured: the jail matches a reply's path against
/// it raw or canonical. Fails closed: no folder of its own (a legacy
/// projectless chat runs in home), a relative or missing folder, and any
/// folder that is `home` or above it, or holds one of `data` (Nia's own
/// dirs), are refused, comparing canonical forms. A scratch folder is
/// resolved under `scratch_root`, never created: only a run creates it.
fn chat_image_folder(
    cwd: Option<&str>,
    scratch_root: &std::path::Path,
    home: &std::path::Path,
    data: &[std::path::PathBuf],
) -> Result<std::path::PathBuf, &'static str> {
    let cwd = cwd
        .filter(|cwd| !nia_proto::projectless::is_home_cwd(cwd))
        .ok_or("the chat has no working folder of its own")?;
    let folder = if nia_proto::projectless::is_scratch_cwd(cwd) {
        scratch_root.join(cwd.trim().rsplit('/').next().unwrap_or_default())
    } else {
        std::path::PathBuf::from(crate::repos::expand_home(cwd)?)
    };
    if !folder.is_absolute() {
        return Err("the chat's folder is not an absolute path");
    }
    let canonical =
        std::fs::canonicalize(&folder).map_err(|_| "the chat's folder doesn't exist")?;
    let home = std::fs::canonicalize(home).map_err(|_| "this host's home folder is unknown")?;
    if home.starts_with(&canonical)
        || canonical.parent().is_none()
        || data
            .iter()
            .filter_map(|dir| std::fs::canonicalize(dir).ok())
            .any(|dir| dir.starts_with(&canonical))
    {
        return Err("the chat works in the home folder, above it, or around Nia's data");
    }
    Ok(folder)
}

/// A cwd the user (or a project-less chat) meant as "host home", not a folder.
fn meaningful_cwd(cwd: Option<String>) -> Option<String> {
    cwd.filter(|cwd| {
        let trimmed = cwd.trim();
        !trimmed.is_empty() && trimmed != "~"
    })
}

/// Space id encoded in a new-chat canvas terminal key, if any.
fn canvas_space_id(chat_id: &str) -> Option<&str> {
    chat_id
        .strip_prefix(CANVAS_TERMINAL_PREFIX)
        .filter(|id| !id.is_empty())
}

/// Resolve the PTY cwd: a real explicit path wins, then the chat row, then
/// the project folder named by `space-canvas:{spaceId}`, then `~`.
/// The portable `~` marker is a fallback, not an override — otherwise a
/// canvas OpenTerminal that still says `~` (spaces watch not landed in the
/// UI) would ignore the selected project encoded in `chatId`.
fn resolve_open_terminal_cwd(
    explicit: Option<String>,
    chat_cwd: Option<String>,
    space_cwd: Option<String>,
    scratch_root: &std::path::Path,
) -> Result<String, String> {
    let raw = meaningful_cwd(explicit)
        .or_else(|| meaningful_cwd(chat_cwd))
        .or_else(|| meaningful_cwd(space_cwd))
        .unwrap_or_else(|| "~".to_string());
    crate::repos::resolve_chat_cwd(&raw, scratch_root)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RunCommandParams {
    command: String,
    #[serde(default)]
    cwd: Option<String>,
    /// The calling chat: its folder is the default, when it runs here.
    #[serde(default)]
    chat_id: Option<String>,
    #[serde(default)]
    timeout_ms: Option<u64>,
    /// Leave it running and reply at once (`CommandStatus`).
    #[serde(default)]
    background: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CommandIdParams {
    id: String,
    /// The newest output, for a person looking: what its agent reads next
    /// stays as it was.
    #[serde(default)]
    tail: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TerminalIdParams {
    terminal_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReadTerminalParams {
    terminal_id: String,
    /// Newest lines of output to return.
    #[serde(default)]
    lines: Option<u32>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SubscribeTerminalParams {
    terminal_id: String,
    #[serde(default)]
    after_seq: Option<u64>,
    /// The viewer leaves terminal queries to the host
    /// (`TerminalSession::host_replies`); older viewers answer them itself.
    #[serde(default)]
    host_replies: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WriteTerminalParams {
    terminal_id: String,
    /// Base64 input bytes (plain UTF-8 accepted leniently).
    data: String,
    /// Remote viewers number their input so a replay after a path change
    /// is applied once ([`Terminals::write_sequenced`]).
    #[serde(default)]
    client_id: Option<String>,
    #[serde(default)]
    input_seq: Option<u64>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ResizeTerminalParams {
    terminal_id: String,
    cols: u16,
    rows: u16,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListAgentAccountsParams {
    #[serde(default)]
    force_usage: Option<bool>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AgentAccountParams {
    harness: HarnessId,
    account_id: String,
}

/// `AddAgentApiKey`. The key is never logged: this type has no `Debug`.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AddAgentApiKeyParams {
    harness: HarnessId,
    provider: String,
    key: String,
    /// What to call it (no secret); none: "<Provider> ···<last4>".
    #[serde(default)]
    name: Option<String>,
    /// The device the app meant: only ever this one (refused otherwise —
    /// a key is never forwarded).
    #[serde(default)]
    target_device_id: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RenameAgentAccountParams {
    harness: HarnessId,
    account_id: String,
    name: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ConsumeCodexResetCreditParams {
    account_id: String,
    credit_id: String,
    idempotency_key: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StartAgentLoginParams {
    harness: HarnessId,
    /// Stamped by the requesting engine when it forwards the start: the
    /// device whose browser finishes the sign-in. The login's callback port
    /// is served over P2P to that device alone.
    #[serde(default)]
    requester_device_id: Option<String>,
    /// For agents that keep a login per model provider (OpenCode, Pi,
    /// Hermes): which provider to sign in to; `None` = the agent's default.
    #[serde(default)]
    provider: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LoginIdParams {
    login_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CompleteAgentLoginParams {
    login_id: String,
    code: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UploadChunkParams {
    upload_id: String,
    /// Base64 payload chunk.
    data: String,
    #[serde(default)]
    seq: Option<u64>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UploadCommitParams {
    upload_id: String,
    file_name: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReadAttachmentChunkParams {
    path: String,
    #[serde(default)]
    offset: u64,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReadToolOutputParams {
    /// The doc the tool part is in: a chat, or a subagent's doc in it.
    chat_id: String,
    tool_id: String,
    /// Host-minted unique execution key disambiguating reused tool IDs across
    /// runs or within one segment. Optional for legacy clients (which fail
    /// closed with `tool_output.unavailable` if `tool_id` is ambiguous).
    #[serde(default)]
    execution_key: Option<String>,
    #[serde(default)]
    offset: u64,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReadChatImageChunkParams {
    chat_id: String,
    path: String,
    #[serde(default)]
    offset: u64,
}

const _: () = assert!(nia_proto::VISUAL_MAX_BYTES == nia_visual::MAX_SCRIPT_BYTES);
const _: () = assert!(nia_proto::VISUAL_MAX_ASSETS == nia_visual::assets::MAX_ASSETS);
const _: () = assert!(nia_proto::VISUAL_MAX_ASSET_BYTES == nia_visual::assets::MAX_ASSET_BYTES);
const _: () = assert!(
    nia_proto::VISUAL_MAX_TOTAL_ASSET_BYTES == nia_visual::assets::MAX_TOTAL_ASSET_BYTES
);

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PublishVisualParams {
    chat_id: String,
    title: String,
    script: String,
    /// Files the script uses, base64 by name.
    #[serde(default)]
    assets: std::collections::BTreeMap<String, String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PublishImageParams {
    chat_id: String,
    /// The file name shown with the image.
    name: String,
    /// The image file, base64.
    data: String,
}

fn no_turn_for_visual() -> RpcError {
    no_turn_for("show_visual")
}

fn no_turn_for(tool: &str) -> RpcError {
    RpcError::Failed(format!(
        "This chat has no running turn on this device; {tool} only works from inside a turn."
    ))
}

/// Decode and bound a visual's assets.
fn decode_visual_assets(
    assets: &std::collections::BTreeMap<String, String>,
) -> Result<Vec<(String, Vec<u8>)>, RpcError> {
    use base64::Engine as _;
    use nia_visual::assets::{MAX_ASSET_BYTES, MAX_ASSETS, MAX_TOTAL_ASSET_BYTES, valid_name};
    if assets.len() > MAX_ASSETS {
        return Err(RpcError::BadParams(format!(
            "a visual takes at most {MAX_ASSETS} assets"
        )));
    }
    let mut total = 0;
    let mut out = Vec::with_capacity(assets.len());
    let mut seen = std::collections::HashSet::new();
    for (name, data) in assets {
        if !valid_name(name) {
            return Err(RpcError::BadParams(format!(
                "asset name '{name}' must be a plain file name"
            )));
        }
        // Stored as files, and file systems often ignore case.
        if !seen.insert(name.to_ascii_lowercase()) {
            return Err(RpcError::BadParams(format!(
                "asset names must differ by more than case ('{name}')"
            )));
        }
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(data)
            .map_err(|e| RpcError::BadParams(format!("asset '{name}' is not base64: {e}")))?;
        total += bytes.len();
        if bytes.len() > MAX_ASSET_BYTES || total > MAX_TOTAL_ASSET_BYTES {
            return Err(RpcError::BadParams(format!(
                "asset '{name}' is too large ({} MB each, {} MB together)",
                MAX_ASSET_BYTES / (1024 * 1024),
                MAX_TOTAL_ASSET_BYTES / (1024 * 1024)
            )));
        }
        out.push((name.clone(), bytes));
    }
    Ok(out)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FetchToolBlobParams {
    /// Doc-resident sidecar ref (`{chatId}/{partId}` or `…​.diff`).
    blob_ref: String,
}

/// The Mutate surface (feature-inventory §2 DataRpc), tagged by `op`.
#[derive(Debug, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
enum MutateParams {
    #[serde(rename_all = "camelCase")]
    CreateChat {
        chat_id: String,
        /// The project the chat is created in — fixes host device + base cwd.
        /// `None` mints a project-less chat: `deviceId` picks the host and the
        /// cwd defaults to `~` (expanded on the host at run time).
        #[serde(default)]
        space_id: Option<String>,
        /// Host device for a project-less chat; ignored when `spaceId` is set.
        #[serde(default)]
        device_id: Option<String>,
        #[serde(default)]
        config: Option<ChatConfig>,
        /// The picked ref, named on the row from the first frame (the footer
        /// read "Select ref" until the diff reconciler stamped it).
        #[serde(default)]
        branch: Option<String>,
        /// Cwd override (isolated-worktree path); default = the space's folder.
        #[serde(default)]
        cwd: Option<String>,
        /// The chat whose agent is creating this one (Nia MCP); recorded
        /// on the row as `parentChatId` for orchestration trees.
        #[serde(default)]
        parent_chat_id: Option<String>,
        /// What the child is to its parent (`childKind`: `side` | `subagent`,
        /// the Nia MCP's `kind`): kept on the row only with a parent. An
        /// unknown kind reads as none (a side chat).
        #[serde(default, deserialize_with = "nia_proto::lenient_child_kind")]
        child_kind: Option<nia_proto::ChildKind>,
    },
    /// Create a space (device + folder pair). Idempotent by id; a live
    /// duplicate `(deviceId, path)` no-ops. `gitDetected` is seeded from the
    /// picker's FolderEntry — the owning device's SpacesSync re-verifies.
    #[serde(rename_all = "camelCase")]
    CreateSpace {
        space_id: String,
        device_id: String,
        path: String,
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        git_detected: bool,
    },
    /// LWW display-name set; `name: None` clears back to basename(path).
    #[serde(rename_all = "camelCase")]
    RenameSpace {
        space_id: String,
        #[serde(default)]
        name: Option<String>,
    },
    /// LWW picture set, whole; `icon: None` (or an empty one) clears back to
    /// the default tile.
    #[serde(rename_all = "camelCase")]
    SetSpaceIcon {
        space_id: String,
        #[serde(default)]
        icon: Option<nia_proto::SpaceIcon>,
    },
    /// Hard delete: cascades to every chat (and session row) in the space.
    /// Live runs hosted here are interrupted best-effort.
    #[serde(rename_all = "camelCase")]
    DeleteSpace { space_id: String },
    #[serde(rename_all = "camelCase")]
    RenameChat { chat_id: String, title: String },
    /// Set the chat's checkout branch label — the sidebar's
    /// "project · branch" sub-line.
    #[serde(rename_all = "camelCase")]
    SetChatBranch { chat_id: String, branch: String },
    /// Retarget a chat onto another folder — mid-session switch to an
    /// EXISTING worktree (the picked ref's checkout). Next run starts a
    /// fresh harness conversation there (resume is cwd-scoped).
    #[serde(rename_all = "camelCase")]
    SetChatCwd { chat_id: String, cwd: String },
    /// Backdate a chat's activity timestamps (epoch ms) — the sidebar's
    /// relative-time column. Used by tooling/seeds; the doc fold sets these on
    /// real message traffic.
    #[serde(rename_all = "camelCase")]
    SetChatActivity {
        chat_id: String,
        #[serde(default)]
        last_message_at: Option<i64>,
        #[serde(default)]
        created_at: Option<i64>,
    },
    /// Re-home a chat to another device (tooling/seeds; device migration later).
    #[serde(rename_all = "camelCase")]
    SetChatHost { chat_id: String, device_id: String },
    #[serde(rename_all = "camelCase")]
    SetChatArchived { chat_id: String, archived: bool },
    /// Change one pin without replacing another device's edits.
    #[serde(rename_all = "camelCase")]
    ChangeSidebarPin {
        change: nia_proto::SidebarPinChange,
    },
    /// Full-config replace on the chat row (nia `SetChatConfig`): the
    /// composer's mid-session model / reasoning / options changes, LWW-synced
    /// so they survive restarts and reach every device.
    #[serde(rename_all = "camelCase")]
    SetChatConfig { chat_id: String, config: ChatConfig },
    /// Tombstone: removes the chats-map row; the session doc remains.
    #[serde(rename_all = "camelCase")]
    DeleteChat { chat_id: String },
    #[serde(rename_all = "camelCase")]
    RenameDevice { device_id: String, name: String },
    /// Another of your devices removed from the account (Settings →
    /// Devices): its row tombstoned, so no device lists or dials it. Its chats
    /// and projects stay. Refused for this device (`this_device`: its own
    /// engine writes its row back at every boot) and for one online now
    /// (`device_online`: its engine is running, maybe with live chats, and
    /// would drop out from under them).
    #[serde(rename_all = "camelCase")]
    RemoveDevice { device_id: String },
    /// Synced seen marker (LWW + monotonic guard): clears the "completed"
    /// badge on every device. `at` is epoch ms; default = now.
    #[serde(rename_all = "camelCase")]
    MarkChatSeen {
        chat_id: String,
        #[serde(default)]
        at: Option<i64>,
    },
    /// The person puts a chat to sleep until `until` (epoch ms), or wakes it
    /// (`until` absent). Synced; its host wakes it early when it asks.
    #[serde(rename_all = "camelCase")]
    SetChatSleep {
        chat_id: String,
        #[serde(default)]
        until: Option<i64>,
    },
}

#[derive(Clone)]
pub struct EngineRpc {
    voice: crate::voice::VoiceManager,
    sessions: SessionsEngine,
    /// Bots on this device (absent in bare test assemblies).
    bot: Option<crate::bot::BotHost>,
    doc_host: DocHost,
    workspace: WorkspaceHost,
    registry: std::sync::Arc<HarnessRegistry>,
    repos: Repos,
    workspace_files: crate::WorkspaceFiles,
    terminals: Terminals,
    remote_terminals: crate::remote_terminals::RemoteTerminals,
    /// Agents' shell commands here ([`crate::commands`]).
    commands: crate::commands::Commands,
    project_actions: ProjectActionsStore,
    previews: Option<nia_preview::PreviewService>,
    change_requests: CheckoutChangeRequests,
    github: GitHubCli,
    diff_sync: CheckoutDiffSync,
    uploads: Uploads,
    agent_accounts: AgentAccounts,
    auth: Option<Auth>,
    links: Option<std::sync::Arc<LinkCache>>,
    updater: Option<nia_update::Updater>,
    harness_updates: Option<crate::harness_updates::HarnessUpdateCoordinator>,
    /// Viewports' window focus, for desktop banners.
    viewport_focus: crate::desktop_notify::ViewportFocus,
    /// The plugins service (absent in bare test assemblies).
    plugins: Option<crate::plugins::Plugins>,
    /// The worktree cleanup of this device (absent in bare test assemblies).
    worktree_cleanup: Option<std::sync::Arc<crate::worktree_cleanup::WorktreeCleanup>>,
    /// Managed external MCP servers (absent in bare test assemblies).
    mcp_servers: Option<std::sync::Arc<crate::mcp_servers::McpServers>>,
    /// The composer's kept command/skill lists, by agent and workspace.
    composer_catalogs: std::sync::Arc<crate::composer_catalogs::ComposerCatalogs>,
    /// Workspace roots resolved for a composer catalog, briefly: a chat's
    /// project folder changes rarely, and resolving one runs git.
    catalog_roots:
        std::sync::Arc<std::sync::Mutex<HashMap<String, (std::time::Instant, std::path::PathBuf)>>>,
    engine_info: EngineInfo,
}

impl EngineRpc {
    #[allow(clippy::too_many_arguments)] // engine assembly seam, not a public API
    pub fn new(
        sessions: SessionsEngine,
        doc_host: DocHost,
        workspace: WorkspaceHost,
        registry: std::sync::Arc<HarnessRegistry>,
        repos: Repos,
        workspace_files: crate::WorkspaceFiles,
        terminals: Terminals,
        project_actions: ProjectActionsStore,
        change_requests: CheckoutChangeRequests,
        diff_sync: CheckoutDiffSync,
        uploads: Uploads,
        agent_accounts: AgentAccounts,
        workspace_scope: WorkspaceScope,
    ) -> Self {
        sessions.track_terminal_activity(terminals.clone(), workspace.clone());
        let engine_info = EngineInfo {
            device_id: doc_host.device_id().to_string(),
            workspace_scope,
            cursor_sdk_version: Some(nia_harness::CursorHarness::sdk_version().into()),
            capabilities: {
                let mut capabilities = nia_proto::capabilities::current();
                if crate::desktop_notify::enabled() {
                    capabilities
                        .push(nia_proto::capabilities::DESKTOP_NOTIFICATIONS_V1.to_string());
                }
                capabilities
            },
            build: Some(crate::build_id().to_owned()),
        };
        let github = GitHubCli::new().with_store(repos.data_dir());
        let composer_catalogs = std::sync::Arc::new({
            let data = repos.data_dir().to_path_buf();
            let registry = registry.clone();
            crate::composer_catalogs::ComposerCatalogs::new(
                data,
                std::sync::Arc::new(
                    move |harness, root| -> std::pin::Pin<
                        Box<
                            dyn std::future::Future<
                                    Output = crate::composer_catalogs::ComposerCatalog,
                                > + Send,
                        >,
                    > {
                        let registry = registry.clone();
                        Box::pin(async move {
                            match registry.discover_composer_catalog(harness, &root).await {
                                Ok((commands, skills)) => {
                                    crate::composer_catalogs::ComposerCatalog {
                                        commands: commands.map_err(|error| error.to_string()),
                                        skills: skills.map_err(|error| error.to_string()),
                                    }
                                }
                                Err(error) => crate::composer_catalogs::ComposerCatalog {
                                    commands: Err(error.to_string()),
                                    skills: Err(error.to_string()),
                                },
                            }
                        })
                    },
                ),
            )
        });
        Self {
            voice: sessions.voice_manager(),
            sessions,
            bot: None,
            doc_host,
            workspace,
            registry,
            repos,
            workspace_files,
            terminals,
            remote_terminals: Default::default(),
            commands: Default::default(),
            project_actions,
            previews: None,
            change_requests,
            github,
            diff_sync,
            uploads,
            agent_accounts,
            auth: None,
            links: None,
            updater: None,
            harness_updates: None,
            viewport_focus: Default::default(),
            plugins: None,
            mcp_servers: None,
            worktree_cleanup: None,
            composer_catalogs,
            catalog_roots: Default::default(),
            engine_info,
        }
    }

    /// Attach the plugins service (the Plugin* methods).
    /// Attach the Bot host (ledger + folders) so the Bot RPCs answer.
    pub fn with_bot(mut self, bot: crate::bot::BotHost) -> Self {
        self.bot = Some(bot);
        self
    }

    pub fn with_plugins(mut self, plugins: crate::plugins::Plugins) -> Self {
        self.plugins = Some(plugins);
        self
    }

    /// Attach the managed external MCP servers service.
    pub fn with_mcp_servers(
        mut self,
        mcp_servers: std::sync::Arc<crate::mcp_servers::McpServers>,
    ) -> Self {
        self.mcp_servers = Some(mcp_servers);
        self
    }

    pub fn with_previews(mut self, previews: nia_preview::PreviewService) -> Self {
        self.previews = Some(previews);
        self
    }

    /// Share the engine-wide routing state for terminals on other devices.
    /// The engine's agents' commands (one service per engine).
    pub fn with_commands(mut self, commands: crate::commands::Commands) -> Self {
        self.commands = commands;
        self
    }

    /// The worktree cleanup of this device.
    pub fn with_worktree_cleanup(
        mut self,
        cleanup: std::sync::Arc<crate::worktree_cleanup::WorktreeCleanup>,
    ) -> Self {
        self.worktree_cleanup = Some(cleanup);
        self
    }

    pub fn with_remote_terminals(
        mut self,
        remote_terminals: crate::remote_terminals::RemoteTerminals,
    ) -> Self {
        self.remote_terminals = remote_terminals;
        self
    }

    /// Attach the auth service (AuthStatus + AuthRpc mutations).
    pub fn with_auth(mut self, auth: Auth) -> Self {
        self.auth = Some(auth);
        self
    }

    /// Attach the peer link cache — enables `targetDeviceId` relay forwarding.
    pub fn with_links(mut self, links: std::sync::Arc<LinkCache>) -> Self {
        self.links = Some(links);
        self
    }

    /// Attach the release checker (UpdateStatus stream + ApplyUpdate).
    pub fn with_updater(mut self, updater: nia_update::Updater) -> Self {
        self.updater = Some(updater);
        self
    }

    /// Share the core's viewport focus (`SetViewportFocus` writes it).
    pub fn with_viewport_focus(mut self, focus: crate::desktop_notify::ViewportFocus) -> Self {
        self.viewport_focus = focus;
        self
    }

    pub fn with_harness_updates(
        mut self,
        coordinator: crate::harness_updates::HarnessUpdateCoordinator,
    ) -> Self {
        self.harness_updates = Some(coordinator);
        self
    }

    #[cfg(test)]
    pub(crate) fn with_github(mut self, github: GitHubCli) -> Self {
        self.github = github;
        self
    }

    fn auth(&self) -> Result<&Auth, RpcError> {
        self.auth
            .as_ref()
            .ok_or_else(|| RpcError::Failed("auth unavailable".into()))
    }

    /// Whether the engine hosting `chat_id` can switch its provider: this one
    /// can; a peer (a Cloud machine included) says so on its device row.
    fn host_switches_providers(&self, chat_id: &str) -> bool {
        let Some(device_id) = self
            .workspace
            .chat(chat_id)
            .ok()
            .flatten()
            .map(|chat| chat.device_id)
        else {
            return true;
        };
        device_id == self.workspace.device_id()
            || self.workspace.read_devices().is_ok_and(|devices| {
                devices.iter().any(|device| {
                    device.id == device_id
                        && device.supports(nia_proto::capabilities::PROVIDER_SWITCH_V1)
                })
            })
    }

    fn updater(&self) -> Result<&nia_update::Updater, RpcError> {
        self.updater
            .as_ref()
            .ok_or_else(|| RpcError::Failed("updates unavailable".into()))
    }

    fn harness_updates(
        &self,
    ) -> Result<&crate::harness_updates::HarnessUpdateCoordinator, RpcError> {
        self.harness_updates
            .as_ref()
            .ok_or_else(|| RpcError::Failed("agent updates unavailable".into()))
    }


    fn bot_host(&self) -> Result<crate::bot::BotHost, RpcError> {
        self.bot
            .clone()
            .ok_or_else(|| RpcError::Failed("bots are unavailable on this engine".into()))
    }

    /// What a Bot action needs, from this seam's services.
    fn bot_deps(&self) -> Result<crate::bot::BotDeps, RpcError> {
        Ok(crate::bot::BotDeps {
            bot: self.bot_host()?,
            workspace: self.workspace.clone(),
            repos: self.repos.clone(),
            doc_host: self.doc_host.clone(),
            sessions: self.sessions.clone(),
            channels: std::sync::Arc::new(crate::bot::channel_host::from_env()),
            change_requests: self.change_requests.clone(),
        })
    }

    /// The Bot an agent caller acts for: the Bot whose main chat it is in.
    /// An agent in an ordinary chat has none, and may not use a Bot's
    /// tools (the app and the CLI may: they are the person's).
    fn bot_caller(&self) -> Option<nia_proto::Bot> {
        let nia_rpc::Caller::Agent { chat: Some(chat) } = nia_rpc::caller() else {
            return None;
        };
        self.bot_host()
            .ok()?
            .store()
            .bot_for_chat(&chat)
            .ok()?
    }

    /// Called only after verifying the chat owns the Bot/ticket. A tool may
    /// identify an utterance by excerpt but cannot supply the resulting words.
    fn verified_turn(
        &self,
        chat: &str,
        quote: &str,
    ) -> Result<std::sync::Arc<crate::bot::frontdesk::BotTurn>, RpcError> {
        let turn = self.sessions.bot_turn(chat).ok_or_else(|| {
            RpcError::Failed(
                "本轮没有用户原话。自动通知和历史消息不能授权操作，请等待用户明确指派。".into(),
            )
        })?;
        turn.verify(quote)
            .map_err(|error| RpcError::Failed(error.into()))?;
        Ok(turn)
    }

    /// The projects a Bot may work in: the spaces this device knows, plus
    /// whatever the Bot was bound to before (older rows). A Bot picks its
    /// own project by name, so the pool is a list, not a binding set.
    fn bot_project_pool(
        &self,
        bot: &nia_proto::Bot,
    ) -> Result<Vec<nia_proto::ProjectBinding>, RpcError> {
        let spaces = self
            .workspace
            .read_spaces()
            .map_err(|error| RpcError::Failed(error.to_string()))?;
        let excluded: std::collections::HashSet<String> = self
            .bot_host()?
            .store()
            .project_exclusions(&bot.id)
            .map_err(|error| RpcError::Failed(error.to_string()))?
            .into_iter()
            .collect();
        Ok(crate::bot::frontdesk::project_pool(
            bot,
            &spaces,
            &self.engine_info.device_id,
            &excluded,
        ))
    }

    /// Give bindings that came in without a base branch the repository's
    /// detected default (older rows, or a UI that only picked the project).
    async fn fill_empty_base_branches(&self, projects: &mut [nia_proto::ProjectBinding]) {
        for project in projects {
            if !project.base_branch.trim().is_empty() {
                continue;
            }
            let Ok(Some(space)) = self.workspace.space(&project.space_id) else {
                continue;
            };
            project.base_branch = self
                .repos
                .default_branch(std::path::Path::new(&space.path))
                .await
                .unwrap_or_default();
        }
    }

    /// The same pool, with what the Bot needs to choose by meaning: where
    /// the project is and what it holds, plus the branches the person can
    /// pick a base from.
    async fn bot_project_rows(
        &self,
        bot: &nia_proto::Bot,
    ) -> Result<Vec<serde_json::Value>, RpcError> {
        let mut pool = self.bot_project_pool(bot)?;
        self.fill_empty_base_branches(&mut pool).await;
        let spaces = self
            .workspace
            .read_spaces()
            .map_err(|error| RpcError::Failed(error.to_string()))?;
        let mut rows = Vec::with_capacity(pool.len());
        for project in &pool {
            let space = spaces.iter().find(|space| space.id == project.space_id);
            let path = space.map(|space| space.path.clone()).unwrap_or_default();
            let repo = std::path::Path::new(&path);
            let branches = if path.is_empty() {
                Vec::new()
            } else {
                self.repos.branches(repo).await.unwrap_or_default()
            };
            let detected = if path.is_empty() {
                String::new()
            } else {
                self.repos
                    .default_branch(repo)
                    .await
                    .unwrap_or_default()
            };
            let base_branch = project.base_branch.trim();
            let base_valid = !base_branch.is_empty()
                && !path.is_empty()
                && self.repos.branch_resolves(repo, base_branch).await;
            rows.push(serde_json::json!({
                "spaceId": project.space_id,
                "alias": project.alias,
                "path": path,
                "git": space.map(|space| space.git_detected).unwrap_or(false),
                "repository": space
                    .and_then(|space| space.repository_id.clone())
                    .unwrap_or_default(),
                "baseBranch": project.base_branch,
                "baseBranchValid": base_valid,
                "detectedBaseBranch": detected,
                "branches": branches,
                "checkout": project.checkout,
                "instructions": project.instructions,
                "bound": bot.projects.iter().any(|bound| bound.space_id == project.space_id),
            }));
        }
        Ok(rows)
    }

    /// Whether the caller may act for this Bot. The person (the app, the
    /// CLI) may, for every Bot. An agent may only for the Bot whose main
    /// chat it is in: a Bot's tools are its own.
    fn bot_scope(&self, bot_id: &str) -> Result<(), RpcError> {
        match nia_rpc::caller() {
            nia_rpc::Caller::Local => Ok(()),
            nia_rpc::Caller::Peer { .. } => Err(RpcError::Failed(
                "a Bot's tools are for the Bot's own agent".into(),
            )),
            nia_rpc::Caller::Agent { .. } => {
                let bot = self.bot_caller().ok_or_else(|| {
                    RpcError::Failed(
                        "only a Bot's main chat may use a Bot's tools".to_string(),
                    )
                })?;
                if bot.id == bot_id {
                    Ok(())
                } else {
                    Err(RpcError::Failed("that Bot is not yours".into()))
                }
            }
        }
    }

    /// The same, for a ticket: the Bot that owns it, then that Bot's scope.
    /// A paired device (the person's app on another device, forwarded over
    /// the relay) edits this device's tickets as the person does: the ledger
    /// lives here, and its local row is only a read-only mirror. The Bot's
    /// settings (`bot_scope` itself) stay out of a peer's reach.
    fn bot_scope_for_ticket(&self, ticket_id: &str) -> Result<(), RpcError> {
        let bot_id = self
            .bot_host()?
            .store()
            .ticket(ticket_id)
            .map_err(|error| RpcError::Failed(error.to_string()))?
            .ok_or_else(|| RpcError::Failed(format!("no such ticket: {ticket_id}")))?
            .bot_id;
        if let nia_rpc::Caller::Peer { device } = nia_rpc::caller() {
            let known = device.as_deref().is_some_and(|device| {
                device == self.workspace.device_id()
                    || self
                        .workspace
                        .read_devices()
                        .is_ok_and(|devices| devices.iter().any(|row| row.id == device))
            });
            if !known {
                return Err(RpcError::Failed(
                    "无法确认对端设备，请重新连接后重试。".into(),
                ));
            }
            return Ok(());
        }
        self.bot_scope(&bot_id)
    }

    /// The Bot whose tickets an agent caller may see: its own. An agent in
    /// a chat that is no Bot's main chat may see none; the person (the app,
    /// the CLI) may see any (`None` says: as asked).
    fn bot_caller_id(&self) -> Result<Option<String>, RpcError> {
        match nia_rpc::caller() {
            nia_rpc::Caller::Local => Ok(None),
            nia_rpc::Caller::Peer { .. } => Err(RpcError::Failed(
                "a Bot's tools are for the Bot's own agent".into(),
            )),
            nia_rpc::Caller::Agent { .. } => {
                let bot = self.bot_caller().ok_or_else(|| {
                    RpcError::Failed(
                        "only a Bot's main chat may use a Bot's tools".to_string(),
                    )
                })?;
                Ok(Some(bot.id))
            }
        }
    }

    fn local_project_action_space(&self, space_id: &str) -> Result<Space, RpcError> {
        let space = self
            .workspace
            .space(space_id)
            .map_err(|err| RpcError::Failed(err.to_string()))?
            .ok_or_else(|| RpcError::Failed("Project space not found".into()))?;
        if space.device_id != self.doc_host.device_id() {
            return Err(RpcError::Failed(
                "Project space belongs to another device".into(),
            ));
        }
        Ok(space)
    }

    /// Resolve a mention-search root from synced workspace rows. A client may
    /// name an existing linked worktree for a new chat, but it is verified
    /// against the space repository before any filesystem walk begins.
    async fn file_search_root(&self, p: &FileSearchParams) -> Result<std::path::PathBuf, RpcError> {
        let target = nia_proto::WorkspaceTarget {
            chat_id: p.chat_id.clone(),
            space_id: p.space_id.clone(),
            checkout_path: p.path.clone(),
        };
        self.workspace_files
            .resolve_target(&target)
            .await
            .map(|workspace| workspace.root)
            .map_err(Into::into)
    }

    /// Catalogs also serve projectless sessions, which have no workspace space.
    /// Keep workspace validation for project targets and use only a known local
    /// chat's persisted cwd (or home) for a projectless conversation.
    async fn catalog_root(&self, p: &FileSearchParams) -> Result<std::path::PathBuf, RpcError> {
        if p.space_id.is_none() && p.path.is_none() {
            let Some(chat_id) = &p.chat_id else {
                return session_home_dir().map_err(|error| RpcError::Failed(error.to_string()));
            };
            let chat = self
                .workspace
                .chat(chat_id)
                .map_err(|e| RpcError::Failed(e.to_string()))?
                .ok_or_else(|| RpcError::BadParams("chat not found".into()))?;
            if chat.device_id != self.doc_host.device_id() {
                return Err(RpcError::BadParams("chat belongs to another device".into()));
            }
            if chat.space_id.is_none() {
                let cwd = chat.cwd.as_deref().unwrap_or("~");
                return crate::repos::resolve_chat_cwd(cwd, &self.repos.scratch_root())
                    .map(std::path::PathBuf::from)
                    .map_err(RpcError::Failed);
            }
        }
        self.file_search_root(p).await
    }

    /// [`Self::catalog_root`], kept briefly: resolving a project chat's folder
    /// runs git (`worktree list`, `rev-parse`) and canonicalizes paths. The
    /// composer asks on every open; the folder changes far less often than
    /// that. `force` (an explicit refresh) reads it again.
    async fn catalog_root_kept(
        &self,
        p: &FileSearchParams,
        force: bool,
    ) -> Result<std::path::PathBuf, RpcError> {
        const KEPT: Duration = Duration::from_secs(15);
        let mut key = format!(
            "{}|{}|{}",
            p.chat_id.as_deref().unwrap_or(""),
            p.space_id.as_deref().unwrap_or(""),
            p.path.as_deref().unwrap_or(""),
        );
        // A chat's persisted folder is what the resolution reads it from; a
        // chat moved to another worktree must not get the old one's root back.
        if let Some(chat_id) = &p.chat_id
            && let Ok(Some(chat)) = self.workspace.chat(chat_id)
        {
            key.push_str("|cwd:");
            key.push_str(chat.cwd.as_deref().unwrap_or(""));
        }
        if !force {
            let kept = self
                .catalog_roots
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .get(&key)
                .filter(|(at, _)| at.elapsed() < KEPT)
                .map(|(_, root)| root.clone());
            if let Some(root) = kept {
                return Ok(root);
            }
        }
        let root = self.catalog_root(p).await?;
        self.catalog_roots
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert(key, (std::time::Instant::now(), root.clone()));
        Ok(root)
    }

    /// The workspace root and the kept composer catalog for it. One root
    /// resolution serves commands and skills alike.
    async fn composer_catalog(
        &self,
        p: &ComposerCatalogParams,
    ) -> Result<(std::path::PathBuf, crate::composer_catalogs::ComposerCatalog), RpcError> {
        let root = self
            .catalog_root_kept(
                &FileSearchParams {
                    query: String::new(),
                    chat_id: p.chat_id.clone(),
                    space_id: p.space_id.clone(),
                    path: p.path.clone(),
                },
                p.force,
            )
            .await?;
        let catalog = self
            .composer_catalogs
            .get(p.harness, &root, self.registry.generation(), p.force)
            .await;
        Ok((root, catalog))
    }

    /// Where a local chat's reply images (`![alt](path)`) may come from: its
    /// own working folder when that folder is usable, and always Nia's uploads
    /// folder (where screenshots agents publish for replies live). The chat
    /// itself must exist on this host, and never runs elsewhere or in/above
    /// home or around Nia's own data — so a reply can never show an image from
    /// all of home, or another chat's attachments.
    fn chat_image_sources(
        &self,
        chat_id: &str,
    ) -> Result<(Option<std::path::PathBuf>, std::path::PathBuf), RpcError> {
        let refused = |why: &str| RpcError::BadParams(why.into());
        let chat = self
            .workspace
            .chat(chat_id)
            .map_err(|e| RpcError::Failed(e.to_string()))?
            .ok_or_else(|| refused("chat not found"))?;
        if chat.device_id != self.doc_host.device_id() {
            return Err(refused("chat belongs to another device"));
        }
        let home = session_home_dir().map_err(refused)?;
        // The data dir always exists; uploads and scratch may live elsewhere.
        let data = [
            self.repos.data_dir().to_path_buf(),
            self.uploads.dir().to_path_buf(),
            self.repos.scratch_root(),
        ];
        let folder = chat_image_folder(
            chat.cwd.as_deref(),
            &self.repos.scratch_root(),
            &home,
            &data,
        )
        .ok();
        Ok((folder, self.uploads.dir().to_path_buf()))
    }

    /// Accept only a checkout already named by a local chat or contained in a
    /// local space. Remote clients must not turn this RPC into an arbitrary path probe.
    ///
    /// Clients watch a chat's `sourceContext.repoRoot`, which the engine
    /// captured from that chat's own checkout, so it is accepted like the
    /// chat's cwd without asking git. That root is canonical (`\\?\C:\…` on
    /// Windows) and never equals the cwd there, so before this every watch
    /// ran `git worktree list` once per local space, and a chat outside every
    /// space failed and was retried that way for as long as it stayed open.
    async fn change_request_root(&self, cwd: &str) -> Result<std::path::PathBuf, RpcError> {
        let requested = std::path::PathBuf::from(cwd);
        let unknown = || RpcError::BadParams("cwd is not a known checkout on this device".into());
        let local_device = self.doc_host.device_id();
        let mut chats_rx = self.workspace.watch_chats();
        let mut spaces_rx = self.workspace.watch_spaces();
        let deadline = tokio::time::Instant::now() + Duration::from_millis(250);
        loop {
            let chats = chats_rx.borrow_and_update().clone();
            if chats.iter().any(|chat| {
                chat.device_id == local_device
                    && (chat.cwd.as_deref().map(std::path::Path::new) == Some(requested.as_path())
                        || chat.source_context.as_ref().is_some_and(|source| {
                            std::path::Path::new(&source.repo_root) == requested.as_path()
                        }))
            }) {
                // A removed worktree is still named by its chats; it has no
                // checkout to resolve and no PR to watch. Checked only once a
                // chat names the path, so an unknown path's answer never
                // depends on whether it exists.
                return if crate::repos::Repos::path_exists(&requested).await {
                    Ok(requested)
                } else {
                    Err(unknown())
                };
            }

            let spaces = spaces_rx.borrow_and_update().clone();
            for space in spaces
                .iter()
                .filter(|space| space.device_id == local_device)
            {
                let space_path = std::path::Path::new(&space.path);
                // `git worktree list` in a plain folder walks every parent
                // directory looking for a repository first.
                if !space.git_detected {
                    if let Some(folder) = self.repos.same_folder(space_path, &requested).await {
                        return Ok(folder);
                    }
                    continue;
                }
                if let Some(checkout) = self.repos.workspace_checkout(space_path, &requested).await
                {
                    return Ok(checkout);
                }
            }

            if tokio::time::Instant::now() >= deadline {
                break;
            }
            tokio::select! {
                _ = chats_rx.changed() => {}
                _ = spaces_rx.changed() => {}
                _ = tokio::time::sleep_until(deadline) => break,
            }
        }
        Err(unknown())
    }

    /// Most-recent-first paths the current chat actually touched, followed by
    /// files still changed in its checkout. The search worker validates and
    /// normalizes them against the resolved root before using them as ranking
    /// hints, so stale or out-of-workspace tool paths simply disappear.
    fn featured_file_paths(&self, chat_id: &str) -> Vec<String> {
        let mut paths = Vec::new();
        let mut seen = HashSet::new();
        if let Ok(handle) = self.doc_host.open(chat_id)
            && let Ok(entries) = handle.doc().read_entries()
        {
            for entry in entries.into_iter().rev() {
                for part in entry.parts.into_iter().rev() {
                    if let MessagePart::Tool { call, .. } = part
                        && let Some(path) = tool_file_path(&call)
                        && !path.trim().is_empty()
                        && seen.insert(path.to_string())
                    {
                        paths.push(path.to_string());
                        if paths.len() == FILE_SEARCH_FEATURED_PATHS {
                            break;
                        }
                    }
                }
                if paths.len() == FILE_SEARCH_FEATURED_PATHS {
                    break;
                }
            }
        }

        if let Ok(Some(chat)) = self.workspace.chat(chat_id) {
            let diffs = self.diff_sync.watch_diffs().borrow().clone();
            let diff = chat
                .checkout_id
                .as_deref()
                .and_then(|id| diffs.iter().find(|diff| diff.checkout_id == id))
                .or_else(|| {
                    chat.cwd
                        .as_deref()
                        .and_then(|cwd| diffs.iter().find(|diff| diff.cwd == cwd))
                });
            if let Some(diff) = diff {
                for file in &diff.files {
                    if paths.len() == FILE_SEARCH_FEATURED_PATHS {
                        break;
                    }
                    if seen.insert(file.path.clone()) {
                        paths.push(file.path.clone());
                    }
                }
            }
        }
        paths
    }

    /// An agent login runs on `target`, but the browser that finishes it runs
    /// HERE: while the login waits on a loopback callback, this device's same
    /// port forwards to it over P2P ([`nia_preview::login`]). The forwarder
    /// opens when a reply first names the port and closes when the login
    /// finishes, fails, is cancelled or its time runs out; a port taken here
    /// fails the login with that reason instead of stranding the browser.
    async fn forward_agent_login(
        &self,
        target: &str,
        method: &str,
        mut params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        use nia_proto::{AgentLoginPoll, AgentLoginStart, AgentLoginStatus};
        let login_id = params
            .get("loginId")
            .and_then(|v| v.as_str())
            .map(str::to_string);
        if method == methods::START_AGENT_LOGIN
            && let Some(object) = params.as_object_mut()
        {
            object.insert(
                "requesterDeviceId".into(),
                serde_json::json!(self.doc_host.device_id()),
            );
        }
        let reply = self.forward(target, method, params).await;
        let Some(previews) = &self.previews else {
            return reply;
        };
        let value = match &reply {
            Ok(RpcReply::Value(value)) => Some(value.clone()),
            _ => None,
        };
        match method {
            methods::START_AGENT_LOGIN => {
                let Some(start) =
                    value.and_then(|v| serde_json::from_value::<AgentLoginStart>(v).ok())
                else {
                    return reply;
                };
                if let Some(port) = start.callback_port
                    && let Err(error) = if crate::agent_accounts::tunnel_port_allowed(
                        port,
                        Some(start.url.as_str()),
                    ) {
                        previews
                            .open_login_tunnel(&start.login_id, target, port, LOGIN_TUNNEL_TTL)
                            .await
                    } else {
                        Err(anyhow::anyhow!(
                            "The other device reported an unexpected sign-in port."
                        ))
                    }
                {
                    self.cancel_remote_login(target, &start.login_id).await;
                    return Err(RpcError::Failed(error.to_string()));
                }
                reply
            }
            methods::POLL_AGENT_LOGIN => {
                let Some(login_id) = login_id else {
                    return reply;
                };
                let poll = value.and_then(|v| serde_json::from_value::<AgentLoginPoll>(v).ok());
                match poll {
                    Some(poll) if poll.status == AgentLoginStatus::Pending => {
                        if let Some(port) = poll.callback_port
                            && let Err(error) = if crate::agent_accounts::tunnel_port_allowed(
                                port,
                                poll.url.as_deref(),
                            ) {
                                previews
                                    .open_login_tunnel(&login_id, target, port, LOGIN_TUNNEL_TTL)
                                    .await
                            } else {
                                Err(anyhow::anyhow!(
                                    "The other device reported an unexpected sign-in port."
                                ))
                            }
                        {
                            self.cancel_remote_login(target, &login_id).await;
                            return RpcReply::value(&AgentLoginPoll {
            code: None,
                                status: AgentLoginStatus::Error,
                                message: Some(error.to_string()),
                                url: None,
                                callback_port: None,
                            });
                        }
                        reply
                    }
                    // Done, failed, expired, or unreachable: the login is over.
                    _ => {
                        previews.close_login_tunnel(&login_id);
                        reply
                    }
                }
            }
            _ => {
                if let Some(login_id) = login_id {
                    previews.close_login_tunnel(&login_id);
                }
                reply
            }
        }
    }

    async fn cancel_remote_login(&self, target: &str, login_id: &str) {
        let params = serde_json::json!({ "loginId": login_id, "targetDeviceId": target });
        if let Err(error) = self
            .forward(target, methods::CANCEL_AGENT_LOGIN, params)
            .await
        {
            tracing::debug!(%error, "cancelling the remote login failed (best-effort)");
        }
    }

    /// Forward a device-addressed call over the target device's relay. On transport
    /// failure the cached link is invalidated so the next call re-dials.
    /// Another device's `UpdateStatus`, followed through its restarts: whoever
    /// asked is there to see how an update ends, and updating is what takes that
    /// device away for a moment. A device that can't be reached when first asked
    /// says so; after that this keeps trying until the subscriber goes. Asking again
    /// when nothing has come for a while covers a device that died without a word,
    /// which leaves the old subscription quiet rather than ended. A device answers
    /// a new subscription with its current report, so only a change is passed on.
    async fn follow_update_status(
        &self,
        target: String,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        const RETRY: std::time::Duration = std::time::Duration::from_millis(500);
        const ASK_AGAIN: std::time::Duration = std::time::Duration::from_secs(30);
        let first = match self.forward(&target, methods::UPDATE_STATUS, params.clone()).await? {
            RpcReply::Stream(stream) => stream,
            value @ RpcReply::Value(_) => return Ok(value),
        };
        let rpc = self.clone();
        let followed = (Some(first), None::<serde_json::Value>);
        let stream = futures::stream::unfold(followed, move |(mut current, mut last)| {
            let (rpc, target, params) = (rpc.clone(), target.clone(), params.clone());
            async move {
                loop {
                    if let Some(stream) = current.as_mut() {
                        match tokio::time::timeout(ASK_AGAIN, stream.next()).await {
                            Ok(Some(item)) => {
                                if last.as_ref() == Some(&item) {
                                    continue;
                                }
                                last = Some(item.clone());
                                return Some((item, (current, last)));
                            }
                            Ok(None) => {
                                current = None;
                                tokio::time::sleep(RETRY).await;
                            }
                            Err(_) => {}
                        }
                    } else {
                        tokio::time::sleep(RETRY).await;
                    }
                    if let Ok(RpcReply::Stream(stream)) =
                        rpc.forward(&target, methods::UPDATE_STATUS, params.clone()).await
                    {
                        current = Some(stream);
                    }
                }
            }
        });
        Ok(RpcReply::Stream(stream.boxed()))
    }

    /// `ApplyUpdate` for another device. Not reaching it means the update never
    /// started, and that's worth saying plainly.
    async fn forward_apply_update(
        &self,
        target: &str,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        if let Some(links) = &self.links
            && let Err(err) = links.client(target).await
        {
            tracing::info!(%target, error = %err, "update asked of a device that can't be reached");
            return Err(RpcError::Failed(
                "That device can't be reached right now, so the update didn't start.".into(),
            ));
        }
        self.forward(target, methods::APPLY_UPDATE, params).await
    }

    async fn forward(
        &self,
        target: &str,
        method: &str,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        let Some(links) = &self.links else {
            return Err(RpcError::Failed(format!(
                "cannot reach device {target}: remote routing unavailable (offline)"
            )));
        };
        let client = links.client(target).await?;
        if is_stream_method(method) {
            // Streams are unbounded by design (a quiet WATCH_* is healthy);
            // only unary calls below get the reply deadline.
            if matches!(
                method,
                methods::OWN_VOICE_V2
                    | methods::WATCH_CHECKOUT_CHANGE_REQUEST
                    | methods::WATCH_WORKSPACE_GIT_STATUS
                    | methods::WATCH_HARNESS_UPDATES
            ) {
                let rx = match client.subscribe_checked(method, params).await {
                    Ok(rx) => rx,
                    Err(err) => {
                        if should_invalidate_link(&err) {
                            links.invalidate(target);
                        }
                        return Err(err);
                    }
                };
                let stream = futures::stream::unfold((rx, client), |(mut rx, client)| async move {
                    rx.recv().await.map(|item| (item, (rx, client)))
                });
                return Ok(RpcReply::Stream(stream.boxed()));
            }
            let rx = match client.subscribe_scoped(method, params).await {
                Ok(rx) => rx,
                Err(err) => {
                    if should_invalidate_link(&err) {
                        links.invalidate(target);
                    }
                    return Err(err);
                }
            };
            // Pipe remote items; the held client keeps the link's RpcClient alive for
            // the stream's lifetime. A remote error just ends the stream (the relay
            // link-down path fails pending calls; stream receivers close).
            let stream = futures::stream::unfold((rx, client), |(mut rx, client)| async move {
                rx.recv().await.map(|item| (item, (rx, client)))
            });
            return Ok(RpcReply::Stream(stream.boxed()));
        }
        let deadline = forward_deadline(method);
        match tokio::time::timeout(deadline, client.call(method, params)).await {
            Ok(Ok(value)) => Ok(RpcReply::Value(value)),
            Ok(Err(err)) => {
                if should_invalidate_link(&err) {
                    links.invalidate(target);
                }
                Err(err)
            }
            Err(_) if method == methods::APPLY_HARNESS_UPDATE => {
                // Still going there (an update waits for that device's chats
                // to finish before it starts): the link is fine, and the
                // update's row follows how it ends.
                Err(RpcError::Failed(
                    "The update is still running on that device. Its row shows how it ends.".into(),
                ))
            }
            Err(_) => {
                // No reply inside the deadline. The link may be a zombie — the
                // relay's auto-pong keeps a dead host socket looking alive
                // (ws3 auto-pong incident) — so drop it; the next call re-dials.
                // NOTE: the remote may still complete the forwarded work; the
                // caller sees a retryable failure instead of hanging forever
                // (the "Sending…" wedge, 2026-08-18).
                links.invalidate(target);
                Err(RpcError::Transport(format!(
                    "no reply from device {target} for {method} within {}s",
                    deadline.as_secs()
                )))
            }
        }
    }

    /// A background command the calling agent just started (`device`: where,
    /// `None` here): its chat shows it with its runtime's background
    /// processes until it ends ([`Self::follow_commands`]). Only an agent's
    /// own call: a peer forwarding one here runs it for a chat hosted there.
    fn show_command(&self, device: Option<&str>, started: &serde_json::Value) {
        let nia_rpc::Caller::Agent { chat: Some(chat) } = nia_rpc::caller() else {
            return;
        };
        let Some(id) = started["id"].as_str() else {
            return;
        };
        let name = device.and_then(|device| {
            self.workspace
                .read_devices()
                .ok()?
                .into_iter()
                .find(|d| d.id == device)
                .map(|d| d.name)
        });
        let task = crate::commands::CommandTask {
            device: device.map(str::to_owned),
            id: id.to_owned(),
            task: nia_proto::BackgroundTask {
                id: match device {
                    Some(device) => format!("{id}@{device}"),
                    None => id.to_owned(),
                },
                command: started["command"].as_str().unwrap_or_default().to_owned(),
                description: name.map(|name| format!("on {name}")),
                started_at: chrono::Utc::now(),
            },
        };
        let follower = self.clone();
        let (chat_id, device) = (chat.clone(), task.device.clone());
        self.commands.show(&self.sessions, &chat, task, move || {
            tokio::spawn(follower.follow_commands(chat_id, device))
        });
    }

    /// Follow the commands `chat` shows on `device` (`None`: here) through
    /// that device's `WatchBackgroundCommands`: each one that ends leaves the
    /// row as it ends, and the row stays fresh (the live heartbeat's
    /// cadence) while any run. A device out of reach keeps its commands
    /// shown for [`COMMANDS_UNREACHABLE`] while it's dialled again, then they
    /// go. Ends when the chat shows none there.
    async fn follow_commands(self, chat: String, device: Option<String>) {
        const COMMANDS_UNREACHABLE: Duration = Duration::from_secs(120);
        const REDIAL: Duration = Duration::from_secs(3);
        let heartbeat_every =
            Duration::from_millis(nia_proto::view::SESSION_HEARTBEAT_MS as u64 / 2);
        let mut heartbeat = tokio::time::interval(heartbeat_every);
        heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut lost_since: Option<tokio::time::Instant> = None;
        loop {
            let watched = match &device {
                None => Ok(self.commands.watch(chat.clone())),
                Some(target) => match self
                    .forward(
                        target,
                        methods::WATCH_BACKGROUND_COMMANDS,
                        serde_json::json!({ "chatId": chat }),
                    )
                    .await
                {
                    Ok(RpcReply::Stream(stream)) => Ok(stream),
                    Ok(RpcReply::Value(_)) => Err(()),
                    Err(error) => {
                        tracing::debug!(%chat, %target, %error, "commands' device not followed yet");
                        Err(())
                    }
                },
            };
            if let Ok(mut listed) = watched {
                lost_since = None;
                loop {
                    tokio::select! {
                        item = listed.next() => {
                            let Some(item) = item else { break };
                            let running: HashSet<String> = item
                                .as_array()
                                .into_iter()
                                .flatten()
                                .filter(|c| c["status"] == "running")
                                .filter_map(|c| c["id"].as_str().map(str::to_owned))
                                .collect();
                            self.sessions.retain_commands(&chat, &device, |id| running.contains(id));
                            if !self.commands.followed(&self.sessions, &chat, &device) {
                                return;
                            }
                        }
                        _ = heartbeat.tick() => self.sessions.heartbeat(&chat),
                    }
                }
            }
            // Its stream ended or never opened: dial again, a while.
            let since = *lost_since.get_or_insert_with(tokio::time::Instant::now);
            if since.elapsed() >= COMMANDS_UNREACHABLE {
                tracing::info!(%chat, ?device, "commands' device out of reach: no longer shown");
                self.sessions.retain_commands(&chat, &device, |_| false);
            }
            if !self.commands.followed(&self.sessions, &chat, &device) {
                return;
            }
            self.sessions.heartbeat(&chat);
            tokio::time::sleep(REDIAL).await;
        }
    }

    /// Terminal I/O for a terminal on `target`: a direct link when the two
    /// devices can reach each other, the relay otherwise
    /// ([`crate::remote_terminals`]). Writes never wait on the network.
    async fn remote_terminal(
        &self,
        target: &str,
        method: &str,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        use crate::remote_terminals::Write;
        let relay: std::sync::Arc<dyn crate::remote_terminals::Relay> =
            std::sync::Arc::new(self.clone());
        let ok = || RpcReply::value(&serde_json::json!({ "ok": true }));
        match method {
            methods::SUBSCRIBE_TERMINAL => {
                let p: SubscribeTerminalParams = parse_params(params)?;
                let direct = self.previews.clone().map(|previews| {
                    std::sync::Arc::new(previews)
                        as std::sync::Arc<dyn crate::remote_terminals::Direct>
                });
                let stream = self
                    .remote_terminals
                    .subscribe(
                        relay,
                        direct,
                        target,
                        &p.terminal_id,
                        p.after_seq.unwrap_or(0),
                        p.host_replies,
                    )
                    .await?;
                Ok(RpcReply::Stream(stream))
            }
            methods::WRITE_TERMINAL => {
                let p: WriteTerminalParams = parse_params(params)?;
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(&p.data)
                    .unwrap_or_else(|_| p.data.into_bytes());
                self.remote_terminals
                    .send(&relay, target, &p.terminal_id, Write::Input(bytes))?;
                ok()
            }
            methods::RESIZE_TERMINAL => {
                let p: ResizeTerminalParams = parse_params(params)?;
                self.remote_terminals.send(
                    &relay,
                    target,
                    &p.terminal_id,
                    Write::Resize {
                        cols: p.cols,
                        rows: p.rows,
                    },
                )?;
                ok()
            }
            _ => {
                let p: TerminalIdParams = parse_params(params.clone())?;
                let reply = self.forward(target, method, params).await;
                if reply.is_ok() {
                    self.remote_terminals.ended(target, &p.terminal_id);
                }
                reply
            }
        }
    }

    async fn prepare_voice_bridge(
        &self,
        chat: &str,
    ) -> Result<
        (
            nia_harness::codex::realtime::RealtimeHandle,
            tokio::sync::broadcast::Receiver<nia_proto::voice::VoiceEvent>,
            std::sync::Arc<crate::sessions::VoiceActivity>,
        ),
        nia_proto::voice::VoiceRejection,
    > {
        use nia_proto::voice::VoiceRejection;
        // Without Codex here a retry can never connect: ask for an install.
        if !self
            .registry
            .resolve(HarnessId::Codex)
            .is_ok_and(|codex| codex.installed())
        {
            return Err(VoiceRejection::NativeRuntimeUnavailable);
        }
        let mut request = self
            .doc_host
            .request_from_chat_row(chat, "")
            .ok_or(VoiceRejection::Unsupported)?;
        if request.cwd.is_empty() {
            request.cwd = "~".into();
        }
        self.sessions
            .start_idle(chat, request)
            .await
            .map_err(|_| VoiceRejection::Unsupported)?;
        self.sessions
            .take_voice_bridge(chat)
            .ok_or(VoiceRejection::Unsupported)
    }

    fn mutate(&self, params: MutateParams) -> Result<(), RpcError> {
        let failed = |e: crate::EngineError| RpcError::Failed(e.to_string());
        match params {
            MutateParams::CreateChat {
                chat_id,
                space_id,
                device_id,
                config,
                branch,
                cwd,
                parent_chat_id,
                child_kind,
            } => {
                tracing::debug!(target: "first_word", chat = %chat_id, "create chat");
                // A voice orchestrator is hidden, so the chats it creates are
                // the user's top-level sessions rather than its side chats.
                let parent_chat_id = parent_chat_id
                    .filter(|parent| !nia_proto::voice::is_orchestrator_chat(parent));
                self.workspace
                    .create_chat_hosted(
                        &chat_id,
                        space_id.as_deref(),
                        device_id.as_deref(),
                        None,
                        config,
                        cwd,
                        parent_chat_id,
                        child_kind,
                    )
                    .map_err(failed)?;
                if let Some(branch) = branch.as_deref().filter(|b| !b.is_empty()) {
                    self.workspace
                        .set_chat_branch(&chat_id, branch)
                        .map_err(failed)?;
                }
                Ok(())
            }
            MutateParams::CreateSpace {
                space_id,
                device_id,
                path,
                name,
                git_detected,
            } => self
                .workspace
                .create_space(&space_id, &device_id, &path, name, git_detected)
                .map_err(failed),
            MutateParams::RenameSpace { space_id, name } => self
                .workspace
                .rename_space(&space_id, name.as_deref())
                .map_err(failed)
                .map(drop),
            MutateParams::SetSpaceIcon { space_id, icon } => {
                let icon = match icon.map(nia_proto::SpaceIcon::normalized).transpose() {
                    Ok(icon) => icon.flatten(),
                    Err(part) => return Err(RpcError::BadParams(format!("invalid icon: {part}"))),
                };
                match self.workspace.set_space_icon(&space_id, icon.as_ref()) {
                    Ok(true) => Ok(()),
                    Ok(false) => Err(RpcError::Failed(format!("no such project: {space_id}"))),
                    Err(e) => Err(failed(e)),
                }
            }
            MutateParams::DeleteSpace { space_id } => {
                let deleted = self.workspace.delete_space(&space_id).map_err(failed)?;
                // Bots bound to this project lose the binding right away;
                // their synced rows stop carrying the stale spaceId.
                if let Ok(spaces) = self.workspace.read_spaces()
                    && let Ok(host) = self.bot_host()
                {
                    host.forget_missing_projects(&spaces);
                }
                // Best-effort teardown of live runs we host for the deleted chats
                // (the doc rows are already tombstoned; a straggler run would only
                // write into an orphaned session doc).
                let sessions = self.sessions.clone();
                let doc_host = self.doc_host.clone();
                let chat_ids = deleted.chat_ids;
                tokio::spawn(async move {
                    for chat_id in chat_ids {
                        if let Err(err) = sessions.terminate(&chat_id).await {
                            tracing::debug!(chat = %chat_id, error = %err, "deleteSpace teardown skipped");
                        }
                        doc_host.purge_chat(&chat_id);
                    }
                });
                Ok(())
            }
            MutateParams::RenameChat { chat_id, title } => self
                .workspace
                .rename_chat(&chat_id, &title)
                .map_err(failed)
                .map(drop),
            MutateParams::SetChatBranch { chat_id, branch } => self
                .workspace
                .set_chat_branch(&chat_id, &branch)
                .map_err(failed)
                .map(drop),
            MutateParams::SetChatCwd { chat_id, cwd } => {
                self.voice.retire_chat(&chat_id);
                self.workspace.set_chat_cwd(&chat_id, &cwd).map_err(failed)?;
                // The remembered run config still names the old folder: a
                // steer, or a turn-start note, would speak of it while the
                // row says otherwise. Dispatch reads the row either way —
                // this keeps what it hears in between from contradicting it.
                self.sessions.forget_last_request(&chat_id);
                Ok(())
            }
            MutateParams::SetChatActivity {
                chat_id,
                last_message_at,
                created_at,
            } => self
                .workspace
                .set_chat_activity(&chat_id, last_message_at, created_at)
                .map_err(failed)
                .map(drop),
            MutateParams::SetChatHost { chat_id, device_id } => {
                self.voice.retire_chat(&chat_id);
                self.workspace
                    .set_chat_host(&chat_id, &device_id)
                    .map_err(failed)
                    .map(drop)
            }
            MutateParams::SetChatArchived { chat_id, archived } => self
                .workspace
                .set_chat_archived(&chat_id, archived)
                .map_err(failed)
                .map(drop),
            MutateParams::ChangeSidebarPin { change } => {
                self.workspace.change_sidebar_pin(&change).map_err(failed)
            }
            MutateParams::SetChatConfig { chat_id, config } => {
                tracing::debug!(target: "first_word", chat = %chat_id, "set chat config");
                // A chat may change provider between turns, never during one:
                // the live run belongs to the old harness and would keep
                // writing into the transcript the new one is about to read.
                // (Only a hosting engine knows about the turn; on any other
                // device the row simply syncs to the host, which turns the
                // stale session away at dispatch.)
                let switching = self
                    .workspace
                    .chat(&chat_id)
                    .map_err(failed)?
                    .and_then(|chat| chat.config)
                    .is_some_and(|current| current.harness != config.harness);
                if switching && self.sessions.turn_in_flight(&chat_id) {
                    return Err(RpcError::Failed(
                        "Wait for the current turn to finish before switching provider".into(),
                    ));
                }
                if switching && !self.host_switches_providers(&chat_id) {
                    return Err(RpcError::Failed(
                        "This chat's computer needs a newer Nia to switch provider".into(),
                    ));
                }
                self.voice.retire_chat(&chat_id);
                self.workspace
                    .set_chat_config(&chat_id, &config)
                    .map_err(failed)
                    .map(drop)
            }
            MutateParams::DeleteChat { chat_id } => {
                // A chat's children go with it: its delegates and its side
                // chats. The apps place a child under its parent, so one left
                // behind can't be reached, yet keeps its doc and maybe a live
                // run. (Their runs end with their rows: see
                // `SessionsEngine::follow_chat_deletions`.)
                let children = chat_descendants(
                    &self.workspace.read_chats().unwrap_or_default(),
                    &chat_id,
                );
                self.voice.retire_chat(&chat_id);
                self.workspace.delete_chat(&chat_id).map_err(failed)?;
                self.doc_host.purge_chat(&chat_id);
                for child in &children {
                    self.voice.retire_chat(child);
                    if let Err(err) = self.workspace.delete_chat(child) {
                        tracing::warn!(chat = %child, error = %err, "deleting a deleted chat's child failed");
                    }
                    self.doc_host.purge_chat(child);
                }
                Ok(())
            }
            MutateParams::RenameDevice { device_id, name } => self
                .workspace
                .rename_device(&device_id, &name)
                .map_err(failed)
                .map(drop),
            MutateParams::RemoveDevice { device_id } => {
                if device_id == self.workspace.device_id() {
                    return Err(RpcError::BadParams("this_device".into()));
                }
                if self.workspace.peer_liveness(&device_id) == nia_rpc::PeerLiveness::Live {
                    return Err(RpcError::Failed("device_online".into()));
                }
                self.workspace
                    .delete_device(&device_id)
                    .map_err(failed)
                    .map(drop)
            }
            MutateParams::SetChatSleep { chat_id, until } => {
                let until = match until {
                    Some(ms) => Some(
                        chrono::DateTime::<chrono::Utc>::from_timestamp_millis(ms)
                            .ok_or_else(|| RpcError::BadParams("until is no time".into()))?,
                    ),
                    None => None,
                };
                self.workspace
                    .set_chat_sleep(&chat_id, until)
                    .map_err(failed)
                    .map(drop)
            }
            MutateParams::MarkChatSeen { chat_id, at } => {
                let at = at
                    .and_then(chrono::DateTime::<chrono::Utc>::from_timestamp_millis)
                    .unwrap_or_else(chrono::Utc::now);
                self.workspace
                    .mark_chat_seen(&chat_id, at)
                    .map_err(failed)
                    .map(drop)
            }
        }
    }
}

/// The chats that go when `root` is deleted: its children (subagents, side
/// chats) and theirs in turn.
fn chat_descendants(chats: &[nia_proto::Chat], root: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut seen: std::collections::HashSet<&str> = std::collections::HashSet::from([root]);
    let mut frontier: Vec<&str> = vec![root];
    while let Some(parent) = frontier.pop() {
        for chat in chats {
            if chat.parent_chat_id.as_deref() != Some(parent) {
                continue;
            }
            if !seen.insert(chat.id.as_str()) {
                continue;
            }
            out.push(chat.id.clone());
            frontier.push(chat.id.as_str());
        }
    }
    out
}

/// How much of the source's in-flight work a `/btw` side chat carries into
/// its first provider turn. Characters, not tokens: a side question needs to
/// know what the parent is doing, not every log line it printed.
const SIDE_CHAT_PROGRESS_CHARS: usize = 8_000;

/// The source chat's work beyond its last completed reply, written onto a
/// `/btw` fork's seam as model-only context. The fork copies only the frozen
/// prefix, so without this the side chat would believe the parent stopped at
/// its last finished answer. `None` when nothing was in flight.
fn side_chat_progress(
    source: &nia_proto::Chat,
    trailing: &[nia_doc::SessionMessageEntry],
) -> Option<String> {
    let mut lines: Vec<String> = Vec::new();
    for entry in trailing {
        let who = match entry.role {
            nia_doc::MessageRole::User => "user",
            nia_doc::MessageRole::Assistant
                if entry.status == Some(nia_doc::MessageStatus::Streaming) =>
            {
                "assistant (still working)"
            }
            nia_doc::MessageRole::Assistant => "assistant",
            nia_doc::MessageRole::System => "source",
        };
        for part in &entry.parts {
            match part {
                MessagePart::Text { text, .. } => {
                    let text = text.trim();
                    if !text.is_empty() {
                        lines.push(format!(
                            "[{who}] {}",
                            crate::sessions::clip_chars(text, 2_000)
                        ));
                    }
                }
                MessagePart::Tool {
                    call,
                    output,
                    is_error,
                    resolved,
                    subagent_status,
                    ..
                } => {
                    let state = match subagent_status {
                        Some(nia_doc::SubagentStatus::Running) => " (subagent running)",
                        Some(nia_doc::SubagentStatus::Failed) => " (subagent failed)",
                        _ if !*resolved => " (still running)",
                        _ => "",
                    };
                    let mut line = format!("[{who}] {}{state}", describe_tool_call(call));
                    if let Some(output) = output.as_deref().map(str::trim).filter(|o| !o.is_empty())
                    {
                        let mark = if *is_error { "error: " } else { "" };
                        line.push_str(&format!(
                            " → {mark}{}",
                            crate::sessions::clip_chars(output, 400)
                        ));
                    }
                    lines.push(line);
                }
                MessagePart::Input {
                    questions,
                    resolved,
                    ..
                } if !*resolved => {
                    if let Some(q) = questions.first() {
                        lines.push(format!(
                            "[source] waiting on the person's answer: {}",
                            crate::sessions::clip_chars(&q.question, 400)
                        ));
                    }
                }
                MessagePart::Error { message, .. } => lines.push(format!(
                    "[{who}] error: {}",
                    crate::sessions::clip_chars(message, 400)
                )),
                _ => {}
            }
        }
    }
    if lines.is_empty() {
        return None;
    }
    let title = source.title.as_deref().unwrap_or("Untitled");
    let header = format!(
        "The conversation this side chat was forked from (\"{title}\", chat id `{}`) was still \
         working when the fork was cut. Below is what it had done beyond its last completed \
         reply. This is a snapshot: the source may have moved on, and its files, processes and \
         subagents belong to the source's run — do not assume they are yours or still live. To \
         read its latest state, call the Nia `read_chat` tool with chat `{}` if you have it.",
        source.id, source.id
    );
    // Newest steps win: the tail is what the source is doing now.
    let budget = SIDE_CHAT_PROGRESS_CHARS.saturating_sub(header.chars().count());
    let mut kept: Vec<&String> = Vec::new();
    let mut used = 0usize;
    for line in lines.iter().rev() {
        let cost = line.chars().count() + 1;
        if used + cost > budget && !kept.is_empty() {
            break;
        }
        used += cost;
        kept.push(line);
    }
    kept.reverse();
    let omitted = lines.len() - kept.len();
    let mut body = String::new();
    if omitted > 0 {
        body.push_str(&format!("({omitted} earlier steps omitted.)\n"));
    }
    for line in kept {
        body.push_str(line);
        body.push('\n');
    }
    Some(format!("{header}\n\n{}", body.trim_end()))
}

/// A one-line, clipped description of a tool call for a side chat's progress
/// digest.
fn describe_tool_call(call: &ToolCall) -> String {
    let clip = |text: &str| crate::sessions::clip_chars(text, 160);
    match call {
        ToolCall::Exec { command } => format!("exec `{}`", clip(command)),
        ToolCall::ReadFile { path } => format!("read {path}"),
        ToolCall::WriteFile { path, .. } => format!("write {path}"),
        ToolCall::EditFile { path, .. } => format!("edit {path}"),
        ToolCall::ApplyPatch { path } => path
            .as_deref()
            .map_or_else(|| "apply patch".to_owned(), |path| format!("patch {path}")),
        ToolCall::Search { pattern, path } => path.as_deref().map_or_else(
            || format!("search {}", clip(pattern)),
            |path| format!("search {} in {path}", clip(pattern)),
        ),
        ToolCall::Glob { pattern } => format!("glob {}", clip(pattern)),
        ToolCall::WebFetch { url, .. } => format!("fetch {url}"),
        ToolCall::WebSearch { query } => format!("web search {}", clip(query)),
        ToolCall::Todo { items } => format!("todo list ({} items)", items.len()),
        ToolCall::Mcp { server, tool, .. } => format!("{server}.{tool}"),
        ToolCall::Unknown { name, .. } => name.clone(),
    }
}

/// An RPC rejection is scoped to the requested capability. Only a broken
/// transport means the shared device link itself cannot carry other calls.
fn should_invalidate_link(error: &RpcError) -> bool {
    matches!(error, RpcError::Closed | RpcError::Transport(_))
}

fn change_request_rpc_error(error: ChangeRequestError) -> RpcError {
    let code = match error {
        ChangeRequestError::CliUnavailable => capability_errors::PULL_REQUESTS_CLI_UNAVAILABLE,
        ChangeRequestError::Authentication => capability_errors::PULL_REQUESTS_AUTHENTICATION,
        ChangeRequestError::RateLimited => capability_errors::PULL_REQUESTS_RATE_LIMITED,
        ChangeRequestError::Timeout => capability_errors::PULL_REQUESTS_TIMEOUT,
        ChangeRequestError::Decode => capability_errors::PULL_REQUESTS_DECODE,
        ChangeRequestError::RepositoryUnavailable
        | ChangeRequestError::UnsupportedRepository
        | ChangeRequestError::CommandFailed => capability_errors::PULL_REQUESTS_COMMAND_FAILED,
    };
    RpcError::Capability(code.into())
}

/// Reply deadline for a relay-forwarded unary call. The relay is WebSocket
/// frames through a DO: a dropped frame (host socket replaced mid-call, DO
/// restart) loses the reply SILENTLY — the DO's auto-pong keeps the client
/// socket looking healthy — and an unbounded await wedged callers forever
/// (the composer's permanent "Sending…", 2026-08-18). Network-bound git and
/// update methods get a long leash; worktree creation checks out a full tree;
/// everything else is interactive and must fail fast.
#[derive(Default)]
pub(crate) struct Installations(
    std::sync::Mutex<std::collections::HashMap<HarnessId, nia_harness::CancellationToken>>,
);

struct Installing<'a> {
    installs: &'a Installations,
    harness: HarnessId,
    cancel: nia_harness::CancellationToken,
}
impl Drop for Installing<'_> {
    fn drop(&mut self) {
        self.cancel.cancel();
        self.installs
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.harness);
    }
}
impl Installations {
    fn begin(&self, harness: HarnessId) -> Result<Installing<'_>, RpcError> {
        let mut installs = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if installs.contains_key(&harness) {
            return Err(RpcError::Failed("already installing".into()));
        }
        let cancel = nia_harness::CancellationToken::new();
        installs.insert(harness, cancel.clone());
        Ok(Installing {
            installs: self,
            harness,
            cancel,
        })
    }
    fn cancel(&self, harness: HarnessId) {
        if let Some(cancel) = self
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&harness)
        {
            cancel.cancel();
        }
    }
}

async fn run_requested_install(
    harness: HarnessId,
    cancel: nia_harness::CancellationToken,
) -> Result<(), nia_harness::HarnessError> {
    #[cfg(test)]
    if let Ok(script) = std::env::var(format!("NIA_INSTALLER_COMMAND_{harness:?}").to_uppercase())
    {
        return nia_harness::install::install_with_command(harness, &script, cancel).await;
    }
    nia_harness::install::install_harness(harness, cancel).await
}

async fn install_harness_with<F, Fut>(
    registry: &HarnessRegistry,
    harness: HarnessId,
    install: F,
) -> Result<Vec<crate::registry::HarnessDescriptor>, RpcError>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<(), nia_harness::HarnessError>>,
{
    // A Cloud device registers only Codex + Claude Code; installing anything
    // else would put a CLI on it that nothing may run (or probe).
    if !registry.is_registered(harness) {
        return Err(RpcError::Failed(format!(
            "{harness:?} is not available on this device"
        )));
    }
    if !nia_harness::install::can_install(harness) {
        return Err(RpcError::Failed(
            "No supported installer or required tools available on this device".into(),
        ));
    }
    install()
        .await
        .map_err(|error| RpcError::Failed(error.to_string()))?;
    Ok(registry.descriptors())
}

/// Whether a client asked for the agents added from the ACP registry in a
/// harness catalog (`includeRegistry`): older clients read harness ids
/// strictly and would refuse a whole list over one they don't know.
fn include_registry(params: &serde_json::Value) -> bool {
    params
        .get("includeRegistry")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
}

fn forward_deadline(method: &str) -> std::time::Duration {
    if method == methods::PREPARE_VOICE_V2 {
        return Duration::from_secs(65);
    }
    if method == methods::NEGOTIATE_VOICE_V2 {
        return Duration::from_secs(95);
    }
    use std::time::Duration;
    match method {
        methods::CLONE_REPO | methods::FETCH_ALL | methods::APPLY_UPDATE => {
            Duration::from_secs(15 * 60)
        }
        methods::INSTALL_HARNESS | methods::ADD_ACP_AGENT => Duration::from_secs(15 * 60),
        methods::LIST_ACP_REGISTRY => Duration::from_secs(60),
        // An agent started, then asked for a session (its own timeouts).
        methods::GET_ACP_AGENT_SIGN_IN | methods::SIGN_OUT_ACP_AGENT => Duration::from_secs(90),
        // A full fleet of enabled providers is checked two at a time; each
        // provider may need both a CLI probe and a network request.
        methods::CHECK_HARNESS_UPDATES => Duration::from_secs(4 * 60),
        // The updater's own limit, plus headroom for queueing behind another
        // update, verification, and the relayed response itself.
        methods::APPLY_HARNESS_UPDATE => crate::harness_updates::APPLY_REPLY_DEADLINE,
        methods::CREATE_WORKTREE => Duration::from_secs(120),
        // The longest a command may run there, and the reply's way back.
        methods::RUN_COMMAND => crate::commands::MAX_TIMEOUT + Duration::from_secs(30),
        // Allow the adapter discovery budget plus relay and shutdown overhead.
        methods::LIST_MODELS | methods::LIST_COMMANDS | methods::COMPOSER_CATALOG => {
            Duration::from_secs(100)
        }
        _ => Duration::from_secs(30),
    }
}

/// How long this device forwards a remote login's callback at most — the
/// running engine reaps an abandoned login after the same 15 minutes.
const LOGIN_TUNNEL_TTL: Duration = Duration::from_secs(15 * 60);

/// ControlRpc methods that honor `targetDeviceId` (feature-inventory §2.1). Extend this
/// list (plus [`is_stream_method`] for streams) to make more of the surface
/// device-addressable — the handlers themselves need no changes.
/// Whether `harness` is known to be signed out, so a new chat's agent isn't
/// started early (`WarmStart`): the agents' last listing (`snapshot`) has no
/// live login for it and the engine's environment (`set`) holds none of the
/// variables its CLI signs in with. Unknown (never listed, or an agent whose
/// logins aren't tracked) is not signed out.
fn warm_signed_out(
    snapshot: Option<&nia_proto::AgentAccountsSnapshot>,
    harness: nia_proto::HarnessId,
    set: impl Fn(&str) -> bool,
) -> bool {
    use nia_proto::HarnessId;
    let env: &[&str] = match harness {
        HarnessId::ClaudeCode => &[
            "ANTHROPIC_API_KEY",
            "ANTHROPIC_AUTH_TOKEN",
            "CLAUDE_CODE_OAUTH_TOKEN",
            "CLAUDE_CODE_USE_BEDROCK",
            "CLAUDE_CODE_USE_VERTEX",
        ],
        HarnessId::Codex => &["OPENAI_API_KEY", "CODEX_API_KEY"],
        _ => return false,
    };
    let Some(snapshot) = snapshot else {
        return false;
    };
    !env.iter().any(|name| set(name))
        && !snapshot
            .accounts
            .iter()
            .any(|account| account.harness == harness && account.active)
}

/// Ticket methods answered by the device that owns the Bot's ledger: a
/// paired device edits a ticket there by naming that device
/// (`targetDeviceId`). The other device's engine forwards these only for
/// the person's own app (`handle`), never for an agent's token; the
/// receiving engine lets a peer's call through `bot_scope_for_ticket`.
fn forwardable_ticket(method: &str) -> bool {
    matches!(
        method,
        methods::GET_TICKET
            | methods::UPDATE_TICKET
            | methods::CANCEL_TICKET
            | methods::RETRY_TICKET
            | methods::SET_TICKET_STATUS
            | methods::CONTROL_OUTCOME
            | methods::ARCHIVE_TICKET
            | methods::DELETE_TICKET
    )
}

fn forwardable(method: &str) -> bool {
    if voice_remote::handles(method) || forwardable_ticket(method) {
        return true;
    }
    matches!(
        method,
        methods::FORK_SIDE_CHAT
            | methods::LIST_HARNESSES
            | methods::LIST_ACP_REGISTRY
            | methods::ADD_ACP_AGENT
            | methods::REMOVE_ACP_AGENT
            // Not forwardable: these carry an agent's environment verbatim
            // (`KEY=VALUE`, usually credentials). A paired device must not be
            // able to read another device's agent secrets, and the host must
            // not write them on a peer's say-so; both stay local.
            | methods::GET_ACP_AGENT_SIGN_IN
            | methods::SIGN_OUT_ACP_AGENT
            | methods::SET_ACP_AGENT_KEY
            | methods::ADD_OWN_AGENT
            | methods::INSTALL_HARNESS
            | methods::CANCEL_INSTALL
            | methods::GET_TITLE_SETTINGS
            | methods::SET_TITLE_SETTINGS
            | methods::GET_COMMIT_CREDIT
            | methods::SET_COMMIT_CREDIT
            | methods::GET_ASYNC_DELEGATION
            | methods::SET_ASYNC_DELEGATION
            | methods::GET_NATIVE_SUBAGENTS
            | methods::SET_NATIVE_SUBAGENTS
            | methods::GET_CODE_MODE
            | methods::SET_CODE_MODE
            | methods::GET_NIA_MCP_ONLY
            | methods::SET_NIA_MCP_ONLY
            | methods::SET_HARNESS_ENABLED
            | methods::LIST_MODELS
            | methods::LIST_SKILLS
            | methods::LIST_COMMANDS
            | methods::COMPOSER_CATALOG
            | methods::QUEUE_COMMAND
            | methods::TAKE_PROJECT_ACTION_SETUP
            | methods::WATCH_DOC_MESSAGES
            // The queue lives on the chat doc, and only its host may send from
            // it — same addressing as the command ledger next door.
            | methods::WATCH_QUEUE
            | methods::QUEUE_MESSAGE
            | methods::UPDATE_QUEUED_MESSAGE
            | methods::BEGIN_QUEUED_MESSAGE_EDIT
            | methods::RENEW_QUEUED_MESSAGE_EDIT
            | methods::FINISH_QUEUED_MESSAGE_EDIT
            | methods::MOVE_QUEUED_MESSAGE
            | methods::REMOVE_QUEUED_MESSAGE
            | methods::SEND_QUEUED_MESSAGE_NOW
            | methods::STEER_QUEUED_MESSAGE_NOW
            // Repos/worktrees/folders are device-local filesystem state.
            | methods::LIST_REPOS
            | methods::ADD_REPO
            | methods::CLONE_REPO
            | methods::CREATE_REPO
            | methods::LIST_BRANCHES
            | methods::LIST_REFS
            | methods::LIST_GIT_HISTORY
            | methods::SEARCH_GIT_HISTORY
            | methods::RESOLVE_GIT_AVATARS
            | methods::FETCH_ALL
            | methods::SWITCH_REF
            | methods::LIST_FOLDERS
            | methods::GET_WORKTREE_SETTINGS
            | methods::SET_WORKTREE_SETTINGS
            | methods::LIST_DRIVES
            | methods::SEARCH_HOME_FOLDERS
            | methods::RELEASE_HOME_FOLDER_SEARCH
            | methods::SCAN_LOCAL_PROJECTS
            | methods::SEARCH_FILES
            | methods::LIST_WORKSPACE_DIRECTORY
            | methods::SEARCH_WORKSPACE_FILES
            | methods::WARM_WORKSPACE_SEARCH
            | methods::SEARCH_WORKSPACE_CONTENT
            | methods::SEARCH_SESSION_CONTENT
            | methods::READ_WORKSPACE_IMAGE
            | methods::READ_WORKSPACE_FILE
            | methods::DELETE_WORKSPACE_ENTRY
            | methods::MOVE_WORKSPACE_ENTRY
            | methods::CREATE_WORKSPACE_ENTRY
            | methods::WRITE_WORKSPACE_FILE
            | methods::WATCH_WORKSPACE_FILES
            | methods::CREATE_WORKTREE
            | methods::DELETE_WORKTREE
            // Project Actions live in the owning engine's private profile store.
            | methods::LIST_PROJECT_ACTIONS
            | methods::UPSERT_PROJECT_ACTION
            | methods::DELETE_PROJECT_ACTION
            | methods::RUN_PROJECT_ACTION
            // Background processes run in the chat host's runtime.
            | methods::STOP_BACKGROUND_TASK
            | methods::READ_BACKGROUND_TASK_OUTPUT
            | methods::STOP_WAITING
            | methods::LIST_DELEGATED_TASKS
            // Checkout diffs are produced on the device holding the checkout.
            | methods::WATCH_CHECKOUT_DIFFS
            | methods::WATCH_WORKSPACE_GIT_STATUS
            | methods::WATCH_CHECKOUT_CHANGE_REQUEST
            | methods::LIST_CHANGE_REQUEST_PAGE
            | methods::GET_CHANGE_REQUEST_REPOSITORY
            | methods::GET_CHANGE_REQUEST
            | methods::GET_CHANGE_REQUEST_DIFF
            | methods::POST_CHANGE_REQUEST_COMMENT
            | methods::POST_CHANGE_REQUEST_REVIEW_COMMENT
            | methods::REPLY_CHANGE_REQUEST_THREAD
            | methods::RESOLVE_CHANGE_REQUEST_THREAD
            | methods::GET_CHECKOUT_DIFF
            | methods::DISCARD_WORKING_TREE
            | methods::GET_CHECKOUT_FILE_DIFF_TEXT
            // Terminals live on the chat's host device.
            | methods::OPEN_TERMINAL
            | methods::SUBSCRIBE_TERMINAL
            | methods::WRITE_TERMINAL
            | methods::RESIZE_TERMINAL
            | methods::CLOSE_TERMINAL
            | methods::TERMINAL_STATUS
            | methods::LIST_TERMINALS
            | methods::READ_TERMINAL
            // A command runs on the device it names.
            | methods::RUN_COMMAND
            | methods::READ_COMMAND_OUTPUT
            | methods::STOP_COMMAND
            | methods::LIST_BACKGROUND_COMMANDS
            | methods::WATCH_BACKGROUND_COMMANDS
            // Agent accounts are per-device CLI logins (the device switcher
            // retargets which device's logins are shown).
            | methods::LIST_AGENT_ACCOUNTS
            | methods::ACTIVATE_AGENT_ACCOUNT
            | methods::FORGET_AGENT_ACCOUNT
            | methods::RENAME_AGENT_ACCOUNT
            | methods::START_AGENT_LOGIN
            | methods::COMPLETE_AGENT_LOGIN
            | methods::POLL_AGENT_LOGIN
            | methods::CANCEL_AGENT_LOGIN
            | methods::RELAY_AGENT_LOGIN_CALLBACK
            | methods::CONSUME_CODEX_RESET_CREDIT
            // Uploads/attachments target the chat's host device (the agent reads
            // the committed file from that device's disk).
            | methods::UPLOAD_CHUNK
            | methods::UPLOAD_COMMIT
            | methods::READ_ATTACHMENT_CHUNK
            | methods::READ_CHAT_IMAGE_CHUNK
            // A command's whole output lives in its host's run journal.
            | methods::READ_TOOL_OUTPUT
            // Updates report/apply on the device whose binary they concern.
            | methods::UPDATE_STATUS
            | methods::APPLY_UPDATE
            | methods::WATCH_HARNESS_UPDATES
            | methods::CHECK_HARNESS_UPDATES
            | methods::APPLY_HARNESS_UPDATE
            | methods::CANCEL_HARNESS_UPDATE
            | methods::DISMISS_HARNESS_UPDATE
            | methods::SET_HARNESS_UPDATE_POLICY
            // Plugins are per device (what it runs, what it allowed): Settings
            // → Plugins' device switcher lists, reviews, allows, declines,
            // turns off, installs (from a link, or a file it sends there)
            // and removes them on another of your devices from this one.
            // What the consent window sends goes only for this device's app
            // (`nia_rpc::app_forward_only`), and there it's held to a
            // review minted for this device (plugins/reviews.rs).
            | methods::LIST_PLUGINS
            | methods::WATCH_PLUGINS
            | methods::REVIEW_PLUGIN
            | methods::DECIDE_PLUGIN
            | methods::SET_PLUGIN_OFF
            | methods::REMOVE_PLUGIN
            | methods::INSTALL_PLUGIN
            | methods::STAGE_PLUGIN_PACKAGE
            | methods::CHECK_PLUGIN_UPDATES
            | methods::UPDATE_PLUGIN
            | methods::PLUGIN_STATUS
            // Managed MCP servers: read-only views/refresh are forwardable;
            // mutations and OAuth flows stay local-only (`nia_rpc::local_only`).
            | methods::LIST_MCP_SERVERS
            | methods::WATCH_MCP_SERVERS
            | methods::REFRESH_MCP_SERVERS
    )
}

/// Forwardable methods whose reply is a stream (proxied item-by-item).
fn is_stream_method(method: &str) -> bool {
    if method == methods::OWN_VOICE_V2 {
        return true;
    }
    matches!(
        method,
        methods::WATCH_DOC_MESSAGES
            | methods::WATCH_QUEUE
            | methods::SUBSCRIBE_TERMINAL
            | methods::WATCH_BACKGROUND_COMMANDS
            | methods::WATCH_CHECKOUT_DIFFS
            | methods::WATCH_WORKSPACE_GIT_STATUS
            | methods::WATCH_CHECKOUT_CHANGE_REQUEST
            | methods::WATCH_WORKSPACE_FILES
            | methods::UPDATE_STATUS
            | methods::WATCH_HARNESS_UPDATES
            | methods::WATCH_PLUGINS
            | methods::WATCH_MCP_SERVERS
    )
}

/// A watch receiver as a stream: current value first, then every change.
fn watch_stream<T>(rx: watch::Receiver<T>) -> BoxStream<'static, serde_json::Value>
where
    T: serde::Serialize + Clone + Send + Sync + 'static,
{
    futures::stream::unfold((rx, false), |(mut rx, emitted)| async move {
        if emitted {
            rx.changed().await.ok()?;
        }
        let value = {
            let borrowed = rx.borrow_and_update();
            serde_json::to_value(&*borrowed).ok()?
        };
        Some((value, (rx, true)))
    })
    .boxed()
}

/// Whether a watch asked for changes only (`{"changes": true}`): opt-in,
/// so older viewports keep the whole list on every change.
/// The `schedule` object of a scheduled task create/update.
fn scheduled_schedule(
    params: &serde_json::Value,
) -> Result<nia_proto::bot::ScheduleSpec, RpcError> {
    let value = params
        .get("schedule")
        .cloned()
        .ok_or_else(|| RpcError::BadParams("missing schedule".into()))?;
    serde_json::from_value(value)
        .map_err(|error| RpcError::BadParams(format!("schedule: {error}")))
}

/// The destination a scheduled task runs in; absent means a new thread.
fn scheduled_thread_mode(params: &serde_json::Value) -> nia_proto::bot::ScheduledThreadMode {
    use nia_proto::bot::ScheduledThreadMode;
    match params.get("threadMode").and_then(serde_json::Value::as_str) {
        Some("continue") => ScheduledThreadMode::Continue,
        Some("fresh_session") => ScheduledThreadMode::FreshSession,
        _ => ScheduledThreadMode::NewThread,
    }
}

/// A required string parameter of a Bot RPC.
fn bot_str(params: &serde_json::Value, key: &str) -> Result<String, RpcError> {
    params
        .get(key)
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| RpcError::Failed(format!("missing {key}")))
}

/// A structured parameter (`policy`, `projects`, `need`), when given.
fn bot_section<T: serde::de::DeserializeOwned>(
    params: &serde_json::Value,
    key: &str,
) -> Result<Option<T>, RpcError> {
    match params.get(key) {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(value) => serde_json::from_value(value.clone())
            .map(Some)
            .map_err(|error| RpcError::Failed(format!("{key}: {error}"))),
    }
}

/// Which project a ticket belongs to, out of the pool the Bot may work in.
///
/// The pool is every project this device knows (its spaces) plus whatever
/// the Bot was bound to before: a Bot picks its own project by name, so
/// naming one is enough — no binding required. Ambiguity is an error the
/// Bot can answer by naming one of the candidates (it asked for a list).
fn pick_project(
    pool: &[nia_proto::ProjectBinding],
    space_id: Option<&str>,
    named: Option<&str>,
) -> Result<nia_proto::ProjectBinding, RpcError> {
    if let Some(space_id) = space_id {
        return pool
            .iter()
            .find(|project| project.space_id == space_id)
            .cloned()
            .ok_or_else(|| RpcError::Failed(project_error(pool, Some(space_id))));
    }
    if let Some(named) = named {
        // A space id, or the name it goes by: either names one project.
        if let Some(project) = pool
            .iter()
            .find(|project| project.space_id == named)
            .or_else(|| {
                pool.iter()
                    .find(|project| project.alias.eq_ignore_ascii_case(named))
            })
        {
            return Ok(project.clone());
        }
        // A name that fits more than one: the Bot named it loosely, so
        // take it only when it fits exactly one.
        let loose: Vec<&nia_proto::ProjectBinding> = pool
            .iter()
            .filter(|project| {
                project
                    .alias
                    .to_lowercase()
                    .contains(&named.to_lowercase())
            })
            .collect();
        match loose.as_slice() {
            [only] => Ok((*only).clone()),
            [] => Err(RpcError::Failed(project_error(pool, Some(named)))),
            _ => Err(RpcError::Failed(format!(
                "{} fits several projects; name one of: {}",
                named,
                names(pool)
            ))),
        }
    } else {
        match pool {
            [only] => Ok(only.clone()),
            [] => Err(RpcError::Failed(
                "this device has no projects yet; add a repository folder in Settings first"
                    .into(),
            )),
            many => Err(RpcError::Failed(format!(
                "name one of: {}",
                names(many)
            ))),
        }
    }
}

/// The pool's names, for an error that says what there is to choose from.
fn names(pool: &[nia_proto::ProjectBinding]) -> String {
    pool.iter()
        .map(|project| project.alias.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

fn project_error(pool: &[nia_proto::ProjectBinding], wanted: Option<&str>) -> String {
    match wanted {
        Some(wanted) => format!("no project called {wanted}; there are: {}", names(pool)),
        None => format!("there are: {}", names(pool)),
    }
}

fn wants_changes(params: &serde_json::Value) -> bool {
    params.get("changes").and_then(|v| v.as_bool()).unwrap_or(false)
}

/// What a keyed list stream last sent: its keys in order, and each row.
type SentRows = (Vec<String>, std::collections::HashMap<String, serde_json::Value>);

/// A list of rows keyed by `key` (`id`, or a session's `chatId`) as change
/// frames: the whole list first, as [`watch_stream`] sends it; then, per
/// change, only what moved: `{"changed": [row…], "removed": [key…]}`, plus
/// `"order": [key…]` when the keys' order isn't what it was. A change that
/// leaves every row as it was sends nothing. Applying a frame (replace or
/// add each changed row, drop the removed, then order by `order` if sent)
/// gives exactly the list the whole-list stream would have sent.
///
/// The whole chat list is ~0.4 MB with a few hundred chats, and one field
/// of one row (a seen mark, a heartbeat) changing sent and parsed it all,
/// in every window on every device.
fn keyed_changes_stream<T>(rx: watch::Receiver<Vec<T>>, key: &'static str) -> BoxStream<'static, serde_json::Value>
where
    T: serde::Serialize + Send + Sync + 'static,
{
    futures::stream::unfold((rx, None::<SentRows>), move |(mut rx, mut last)| async move {
        loop {
            if last.is_some() {
                rx.changed().await.ok()?;
            }
            let rows: Vec<serde_json::Value> = {
                let borrowed = rx.borrow_and_update();
                borrowed.iter().filter_map(|row| serde_json::to_value(row).ok()).collect()
            };
            let (frame, sent) = keyed_frame(rows, key, last.take());
            last = Some(sent);
            if let Some(frame) = frame {
                return Some((frame, (rx, last)));
            }
        }
    })
    .boxed()
}

/// `rows` as the frame that follows `last` (`None`: nothing changed), and
/// what's been sent once it is. No `last`: the whole list.
fn keyed_frame(rows: Vec<serde_json::Value>, key: &str, last: Option<SentRows>) -> (Option<serde_json::Value>, SentRows) {
    let keys: Vec<String> = rows
        .iter()
        .map(|row| row.get(key).and_then(|v| v.as_str()).unwrap_or_default().to_owned())
        .collect();
    let Some((last_keys, mut last_rows)) = last else {
        let by_key = keys.iter().cloned().zip(rows.iter().cloned()).collect();
        return (Some(serde_json::Value::Array(rows)), (keys, by_key));
    };
    let mut changed = Vec::new();
    let mut now_rows = std::collections::HashMap::with_capacity(rows.len());
    for (k, row) in keys.iter().zip(rows) {
        if last_rows.remove(k).as_ref() != Some(&row) {
            changed.push(row.clone());
        }
        now_rows.insert(k.clone(), row);
    }
    let removed: Vec<&String> = last_keys.iter().filter(|k| !now_rows.contains_key(*k)).collect();
    // (The order applying the rest gives: the rows kept where they were,
    // new ones after. Sent only when the list's isn't that.)
    let kept = last_keys.iter().filter(|k| now_rows.contains_key(*k));
    let was: std::collections::HashSet<&String> = last_keys.iter().collect();
    let added = keys.iter().filter(|k| !was.contains(k));
    let reordered = !kept.chain(added).eq(keys.iter());
    if changed.is_empty() && removed.is_empty() && !reordered {
        return (None, (keys, now_rows));
    }
    let mut frame = serde_json::json!({ "changed": changed, "removed": removed });
    if reordered {
        frame["order"] = serde_json::json!(keys);
    }
    (Some(frame), (keys, now_rows))
}

/// The transcript watch as delta frames (`nia_doc::transcript_delta`): a
/// full `reset` first, then only changed entries per commit — the whole-Vec
/// serialization here was the per-tick cost that scaled with transcript size.
/// (`options`: what the watcher asked for beyond the original frames: a long
/// reply's changed parts alone, `partPatches`.)
fn doc_messages_stream(
    rx: watch::Receiver<crate::doc_host::TranscriptSnapshot>,
    doc: std::sync::Arc<nia_doc::SessionDoc>,
    options: nia_doc::DiffOptions,
) -> BoxStream<'static, serde_json::Value> {
    doc_messages_stream_from(rx, doc, options, None)
}

/// [`doc_messages_stream`], from `start` (a transcript the reader already
/// has, and its opening cutoff) when given: deltas from it, no reset.
fn doc_messages_stream_from(
    rx: watch::Receiver<crate::doc_host::TranscriptSnapshot>,
    doc: std::sync::Arc<nia_doc::SessionDoc>,
    options: nia_doc::DiffOptions,
    start: Option<(crate::doc_host::TranscriptSnapshot, nia_doc::TranscriptBaseline)>,
) -> BoxStream<'static, serde_json::Value> {
    use nia_doc::transcript_delta::{TranscriptFrame, diff_transcript_with};
    let (prev, baseline) = match start {
        Some((snapshot, baseline)) => (Some(snapshot), baseline),
        None => (None, nia_doc::TranscriptBaseline::default()),
    };
    let usage = prev.as_ref().map(|_| doc.context_usage());
    futures::stream::unfold(
        (rx, prev, doc, usage.flatten(), baseline),
        move |(mut rx, mut prev, doc, mut previous_usage, mut opening_baseline)| async move {
            loop {
                if prev.is_some() {
                    rx.changed().await.ok()?;
                }
                // Watchers retain the immutable published snapshot. Each
                // connection used to deep-copy the entire transcript here.
                let current = rx.borrow_and_update().clone();
                let frame = match prev.as_ref() {
                    None => TranscriptFrame::reset(&current.entries),
                    Some(prev) => diff_transcript_with(&prev.entries, &current.entries, options),
                };
                let replay_baseline = match prev.as_ref() {
                    None => {
                        opening_baseline = nia_doc::TranscriptBaseline::capture(&current.entries);
                        Some(opening_baseline.clone())
                    }
                    Some(prev)
                        if !std::sync::Arc::ptr_eq(
                            &prev.replay_baseline,
                            &current.replay_baseline,
                        ) =>
                    {
                        // The tracker only observes changes after attach; its
                        // baseline omits unchanged cached parts. Preserve this
                        // subscription's opening cutoff without capturing live
                        // appends or sharing another viewer's later cutoff.
                        // Ordinary live updates never rebuild this metadata.
                        let mut baseline = (*current.replay_baseline).clone();
                        for (entry, parts) in &opening_baseline.entries {
                            let merged = baseline.entries.entry(entry.clone()).or_default();
                            for (part, &len) in parts {
                                let cutoff = merged.entry(part.clone()).or_default();
                                *cutoff = (*cutoff).max(len);
                            }
                        }
                        Some(baseline)
                    }
                    _ => None,
                };
                prev = Some(current);
                // No-op commits (a second watcher attaching, command-only
                // changes) produce empty deltas — skip the frame entirely.
                let usage = doc.context_usage();
                if frame.is_empty_delta() && usage == previous_usage && replay_baseline.is_none() {
                    continue;
                }
                previous_usage = usage;
                let value = serde_json::to_value(nia_doc::TranscriptUpdate {
                    frame,
                    context_usage: usage,
                    replay_baseline,
                })
                .ok()?;
                return Some((value, (rx, prev, doc, previous_usage, opening_baseline)));
            }
        },
    )
    .boxed()
}

/// A slice of the transcript as frames, for a reader that isn't showing the
/// chat (an agent reading or waiting on it): a `reset` of the slice, then
/// deltas of the slice, each with its `window` facts.
async fn windowed_doc_messages_stream(
    host: crate::doc_host::DocHost,
    chat_id: String,
    window: nia_doc::TranscriptWindow,
) -> Result<BoxStream<'static, serde_json::Value>, RpcError> {
    use nia_doc::transcript_delta::{TranscriptFrame, diff_transcript};
    // Opening a whale and building its mirror mustn't stall the RPC task.
    let (rx, doc) = tokio::task::spawn_blocking(move || {
        let handle = host.open(&chat_id)?;
        Ok::<_, crate::EngineError>((handle.watch_messages(), handle.doc_arc()))
    })
    .await
    .map_err(|e| RpcError::Failed(e.to_string()))?
    .map_err(|e| RpcError::Failed(e.to_string()))?;
    Ok(futures::stream::unfold(
        (rx, doc, window, None, None, None),
        |(mut rx, doc, window, mut prev, mut prev_info, mut prev_usage)| async move {
            loop {
                let prev_slice: Option<&Vec<std::sync::Arc<nia_doc::SessionMessageEntry>>> =
                    prev.as_ref();
                if prev_slice.is_some() {
                    rx.changed().await.ok()?;
                }
                let current = rx.borrow_and_update().clone();
                let (slice, info) = window.apply(&current.entries);
                let frame = match prev.as_ref() {
                    None => TranscriptFrame::reset(slice),
                    Some(prev) => diff_transcript(prev, slice),
                };
                let usage = doc.context_usage();
                let unchanged = frame.is_empty_delta()
                    && prev_info.as_ref() == Some(&info)
                    && prev_usage == Some(usage);
                prev = Some(slice.to_vec());
                if unchanged {
                    continue;
                }
                let mut value = serde_json::to_value(nia_doc::TranscriptUpdate {
                    frame,
                    context_usage: usage,
                    replay_baseline: None,
                })
                .ok()?;
                value["window"] = serde_json::to_value(&info).ok()?;
                prev_info = Some(info);
                prev_usage = Some(usage);
                return Some((value, (rx, doc, window, prev, prev_info, prev_usage)));
            }
        },
    )
    .boxed())
}

/// Entries an opening for a reader holding rows reads before the whole
/// transcript (`since_doc_messages_stream`), and the parts they may hold.
const SINCE_TAIL_ENTRIES: usize = 48;
const SINCE_TAIL_PARTS: usize = 2_048;

/// For a reader that holds the transcript as `known`: one `since` frame of
/// what changed from it (a reset only when that's most of it), then deltas
/// as the doc changes. A long chat opened again costs what's new.
///
/// That frame costs the whole transcript: every entry summed, and on a cold
/// doc (just opened, or out of its read cache) every entry read from the doc
/// first, which in a long chat takes from tens of milliseconds to a second.
/// For a long chat, then, before it: what changed among its newest entries,
/// read alone, as an opening tail (`historyPending`, which a reader holding
/// rows takes into them in place, the new after them); none when nothing
/// there changed. The `since` frame then counts from the rows as the reader
/// holds them after that. Every app that sends `known` takes the two frames
/// so: it applied an opening tail to held rows before it sent `known`.
async fn since_doc_messages_stream(
    host: crate::doc_host::DocHost,
    chat_id: String,
    options: nia_doc::DiffOptions,
    known: Vec<(String, u64)>,
) -> Result<BoxStream<'static, serde_json::Value>, RpcError> {
    let (preview, handle, known) = match tokio::task::spawn_blocking(move || {
        let handle = host.open(&chat_id)?;
        let tail = match handle.transcript_is_long() {
            true => handle.doc().read_newest_entries(SINCE_TAIL_ENTRIES, SINCE_TAIL_PARTS)?,
            false => Vec::new(),
        };
        let (changed, holds) = nia_doc::tail_since_known(&known, &tail);
        // (A short chat, or nothing changed among its newest: the `since`
        // frame at once.)
        if changed.is_empty() {
            return since_stream(&handle, options, &known).map(Err);
        }
        let mut preview = serde_json::to_value(nia_doc::TranscriptUpdate {
            frame: nia_doc::TranscriptFrame::reset(&changed),
            context_usage: handle.doc().context_usage(),
            replay_baseline: Some(nia_doc::TranscriptBaseline::capture(&changed)),
        })
        .map_err(|e| crate::EngineError::Other(e.to_string()))?;
        preview["historyPending"] = serde_json::Value::Bool(true);
        Ok::<_, crate::EngineError>(Ok((preview, handle, holds)))
    })
    .await
    .map_err(|e| RpcError::Failed(e.to_string()))?
    .map_err(|e| RpcError::Failed(e.to_string()))?
    {
        Ok(first) => first,
        Err(stream) => return Ok(stream),
    };
    // The whole read on the next poll, as the opening tail's is.
    let rest = futures::stream::once(async move {
        match tokio::task::spawn_blocking(move || since_stream(&handle, options, &known)).await {
            Ok(Ok(stream)) => stream,
            Ok(Err(error)) => {
                tracing::warn!(%error, "transcript since failed");
                futures::stream::empty().boxed()
            }
            Err(error) => {
                tracing::warn!(%error, "transcript since failed");
                futures::stream::empty().boxed()
            }
        }
    })
    .flatten();
    Ok(futures::stream::once(async move { preview }).chain(rest).boxed())
}

/// [`since_doc_messages_stream`]'s `since` frame, from the whole transcript,
/// then its deltas.
fn since_stream(
    handle: &crate::doc_host::ChatDocHandle,
    options: nia_doc::DiffOptions,
    known: &[(String, u64)],
) -> Result<BoxStream<'static, serde_json::Value>, crate::EngineError> {
    let (rx, doc, first, start) = {
        let rx = handle.watch_messages();
        // As the doc is now, not as last published (a commit's publish may
        // be on its way): what's changed is measured from this. Cheap: the
        // doc reads only the entries changed since its last read.
        handle.publish_messages();
        let current = rx.borrow().clone();
        let baseline = nia_doc::TranscriptBaseline::capture(&current.entries);
        let frame = nia_doc::delta_from_known(known, &current.entries);
        // What the frame carries is history, not a reply arriving: its
        // cutoff, only for what it carries (the reader's rows have theirs).
        let sent = match &frame {
            nia_doc::TranscriptFrame::Delta { upsert, .. } => {
                let entries: Vec<_> = upsert.iter().map(|u| u.entry.clone()).collect();
                nia_doc::TranscriptBaseline::capture(&entries)
            }
            _ => baseline.clone(),
        };
        let mut first = serde_json::to_value(nia_doc::TranscriptUpdate {
            frame,
            context_usage: handle.doc().context_usage(),
            replay_baseline: Some(sent),
        })
        .map_err(|e| crate::EngineError::Other(e.to_string()))?;
        first["since"] = serde_json::Value::Bool(true);
        // The order the reader must now hold its rows in (it checks).
        first["orderSum"] = serde_json::json!(nia_doc::order_sum(
            current.entries.iter().map(|e| e.id.as_str())
        ));
        (rx, handle.doc_arc(), first, (current, baseline))
    };
    Ok(futures::stream::once(async move { first })
        .chain(doc_messages_stream_from(rx, doc, options, Some(start)))
        .boxed())
}

/// First paint reads only the local tail; full history is deferred until the
/// next stream poll. No network dependency or persisted truncation.
async fn opening_doc_messages_stream(
    host: crate::doc_host::DocHost,
    chat_id: String,
    options: nia_doc::DiffOptions,
) -> Result<BoxStream<'static, serde_json::Value>, RpcError> {
    let handle = {
        let host = host.clone();
        tokio::task::spawn_blocking(move || host.open(&chat_id))
            .await
            .map_err(|e| RpcError::Failed(e.to_string()))?
            .map_err(|e| RpcError::Failed(e.to_string()))?
    };
    let mut entries = tokio::task::spawn_blocking({
        let handle = handle.clone();
        move || handle.doc().read_opening_tail(128)
    })
    .await
    .map_err(|e| RpcError::Failed(e.to_string()))?
    .map_err(|e| RpcError::Failed(e.to_string()))?;
    // On a cold device the local tail is empty. Wait, briefly, for the room's
    // tail sidecar (last 64 messages) so first paint shows the conversation's
    // end instead of a blank list. Bounded and skipped as soon as a tail shows
    // up; a device with no tail (old relay, checkpoint not yet published) falls
    // through to the authoritative full mirror on the next poll, as before.
    if entries.is_empty() && host.edge().is_some() {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(3);
        loop {
            if let Some(tail) = host.room_tail(&handle) {
                // An empty tail is still an answer: the room has published and
                // the conversation really is empty (or the reader arrived
                // before the first message). Waiting longer buys nothing.
                entries = tail;
                break;
            }
            if tokio::time::Instant::now() >= deadline {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    }
    let mut preview = serde_json::to_value(nia_doc::TranscriptUpdate {
        frame: nia_doc::TranscriptFrame::reset(&entries),
        context_usage: handle.doc().context_usage(),
        replay_baseline: Some(nia_doc::TranscriptBaseline::capture(&entries)),
    })
    .map_err(|e| RpcError::Failed(e.to_string()))?;
    preview["historyPending"] = serde_json::Value::Bool(true);
    // Do not build the full mirror before yielding the preview.
    // The next poll attaches normally and begins with a complete
    // authoritative reset; subsequent frames use normal deltas.
    let full = futures::stream::once(async move {
        match tokio::task::spawn_blocking(move || (handle.watch_messages(), handle.doc_arc())).await
        {
            Ok((rx, doc)) => doc_messages_stream(rx, doc, options),
            Err(error) => {
                tracing::warn!(%error, "transcript opening failed");
                futures::stream::empty().boxed()
            }
        }
    })
    .flatten();
    Ok(futures::stream::once(async move { preview })
        .chain(full)
        .boxed())
}

/// Authentication-only RPC surface used while the headed app is waiting for
/// this device's identity. Keeping this independent from [`EngineRpc`] lets the
/// UI show pairing before identity-scoped Loro stores are opened.
#[derive(Clone)]
pub struct AuthRpc {
    auth: Auth,
}

impl AuthRpc {
    pub fn new(auth: Auth) -> Self {
        Self { auth }
    }

    pub fn handles(method: &str) -> bool {
        matches!(
            method,
            methods::AUTH_STATUS
                | methods::SIGN_OUT
                | methods::ACCESS_TOKEN
                | methods::PAIRING_STATUS
                | methods::PAIRING_CODE
                | methods::PAIRING_JOIN
                | methods::PAIRING_PEERS
                | methods::PAIRING_REVOKE
                | methods::PAIRING_UNPAIR
        )
    }
}

#[async_trait]
impl RpcService for AuthRpc {
    async fn handle(&self, method: &str, params: serde_json::Value) -> Result<RpcReply, RpcError> {
        match method {
            methods::AUTH_STATUS => Ok(RpcReply::Stream(watch_stream(self.auth.watch_state()))),
            methods::SIGN_OUT => {
                self.auth.sign_out();
                RpcReply::value(&serde_json::json!({ "ok": true }))
            }
            // The local bearer (a self-signed relay JWT in pairing mode). No
            // refresh token, so `expiresAt` is null.
            methods::ACCESS_TOKEN => match self.auth.access_token().await {
                Ok(token) => RpcReply::value(&serde_json::json!({
                    "token": token,
                    "expiresAt": serde_json::Value::Null,
                })),
                Err(error) => Err(RpcError::Failed(error.to_string())),
            },
            // -- device pairing -------------------------------------------
            methods::PAIRING_STATUS => {
                let status = self
                    .auth
                    .pairing_status()
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&serde_json::to_value(status).unwrap_or_default())
            }
            methods::PAIRING_CODE => {
                let code = self
                    .auth
                    .pairing_new_code()
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&serde_json::to_value(code).unwrap_or_default())
            }
            methods::PAIRING_SET_NAME => {
                #[derive(Deserialize)]
                struct P {
                    name: String,
                }
                let p: P = parse_params(params)?;
                let name = self
                    .auth
                    .pairing_set_name(&p.name)
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&serde_json::json!({ "name": name }))
            }
            methods::PAIRING_JOIN => {
                #[derive(Deserialize)]
                struct P {
                    code: String,
                }
                let p: P = parse_params(params)?;
                let join = self
                    .auth
                    .pairing_join(&p.code)
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&serde_json::to_value(join).unwrap_or_default())
            }
            methods::PAIRING_PEERS => {
                let peers = self
                    .auth
                    .pairing_peers()
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&serde_json::json!({ "peers": peers }))
            }
            methods::PAIRING_REVOKE => {
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct P {
                    device_id: String,
                }
                let p: P = parse_params(params)?;
                let revocation = self
                    .auth
                    .pairing_revoke(&p.device_id)
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&serde_json::to_value(revocation).unwrap_or_default())
            }
            methods::PAIRING_UNPAIR => {
                self.auth
                    .pairing_unpair()
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&serde_json::json!({ "ok": true }))
            }
            _ => Err(RpcError::UnknownMethod(method.to_string())),
        }
    }
}

#[async_trait]
impl crate::remote_terminals::Relay for EngineRpc {
    async fn call(
        &self,
        target: &str,
        method: &str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value, RpcError> {
        match self.forward(target, method, params).await? {
            RpcReply::Value(value) => Ok(value),
            RpcReply::Stream(_) => Err(RpcError::Failed(format!("{method} replied with a stream"))),
        }
    }
    async fn subscribe(
        &self,
        target: &str,
        method: &str,
        params: serde_json::Value,
    ) -> Result<BoxStream<'static, serde_json::Value>, RpcError> {
        match self.forward(target, method, params).await? {
            RpcReply::Stream(stream) => Ok(stream),
            RpcReply::Value(_) => Err(RpcError::Failed(format!("{method} replied with a value"))),
        }
    }
}

impl EngineRpc {
    /// Delegated work and whether it's on ([`crate::delegation`]). Not async,
    /// and out of `handle`'s match: every arm's locals are that future's, and
    /// a debug build's threads run near their end in it.
    fn delegation(&self, method: &str, params: serde_json::Value) -> Result<RpcReply, RpcError> {
        match method {
            methods::REGISTER_DELEGATED_TASK => {
                let p: RegisterDelegatedParams = parse_params(params)?;
                let child = self
                    .workspace
                    .chat(&p.child_chat_id)
                    .map_err(|e| RpcError::Failed(e.to_string()))?
                    .filter(|child| child.parent_chat_id.as_deref() == Some(p.chat_id.as_str()))
                    .ok_or_else(|| RpcError::Failed("That chat isn't a child of this one".into()))?;
                let sessions = self.workspace.merged_sessions(&self.sessions.watch_sessions());
                let title = [p.title.as_deref(), child.title.as_deref()]
                    .into_iter()
                    .flatten()
                    .map(nia_proto::view::single_line)
                    .find(|t| !t.trim().is_empty())
                    .unwrap_or_else(|| "Subagent".into());
                let task = self
                    .sessions
                    .delegations()
                    .register(crate::delegation::NewTask {
                        parent_turn_id: crate::delegation::current_turn(&self.doc_host, &p.chat_id),
                        parent_chat_id: p.chat_id,
                        target_device_id: child.device_id.clone(),
                        message_id: p.message_id,
                        harness: child
                            .config
                            .as_ref()
                            .map_or_else(|| self.doc_host.harness_for(&child.id), |c| c.harness),
                        model: child.config.as_ref().and_then(|c| c.model.clone()),
                        title: title.chars().take(120).collect(),
                        mode: p.mode.unwrap_or_default(),
                        completion_wake: p.completion_wake.unwrap_or_default(),
                        baseline: crate::delegation::baseline_of(&sessions, &child),
                        child_chat_id: child.id,
                    })
                    .map_err(RpcError::Failed)?;
                RpcReply::value(&task)
            }
            methods::UPDATE_DELEGATED_TASK => {
                let p: UpdateDelegatedParams = parse_params(params)?;
                let tasks = self.sessions.delegations();
                let ok = match p.action.as_str() {
                    "cancel" => match tasks.cancel(&p.chat_id, &p.task_id) {
                        Some(task) => {
                            if task.is_open() {
                                crate::delegation::interrupt(&self.doc_host, &task.child_chat_id);
                            }
                            true
                        }
                        None => false,
                    },
                    "acknowledge" => tasks.acknowledge(&p.chat_id, &p.task_id, p.status),
                    "async" => tasks.make_async(&p.chat_id, &p.task_id),
                    "discard" => tasks.discard(&p.chat_id, &p.task_id),
                    other => return Err(RpcError::BadParams(format!("unknown action {other:?}"))),
                };
                RpcReply::value(&serde_json::json!({ "ok": ok }))
            }
            methods::NOTE_HANDED => {
                let p: NoteHandedParams = parse_params(params)?;
                let ok = self.sessions.note_handed(
                    &p.chat_id,
                    nia_proto::AgentEvent::Handed {
                        index: p.index,
                        chat_id: p.handed_chat_id,
                        title: p.title,
                        message: p.message,
                    },
                );
                RpcReply::value(&serde_json::json!({ "ok": ok }))
            }
            methods::LIST_DELEGATED_TASKS => {
                let p: StopWaitingParams = parse_params(params)?;
                let sessions = self.workspace.merged_sessions(&self.sessions.watch_sessions());
                RpcReply::value(&self.sessions.delegations().views(&p.chat_id, &sessions))
            }
            methods::GET_ASYNC_DELEGATION => RpcReply::value(&self.sessions.async_delegation().status()),
            methods::SET_ASYNC_DELEGATION => {
                let p: AsyncDelegationParams = parse_params(params)?;
                let setting = self.sessions.async_delegation();
                setting.set(p.enabled);
                RpcReply::value(&setting.status())
            }
            _ => Err(RpcError::UnknownMethod(method.to_owned())),
        }
    }
}

#[async_trait]
impl RpcService for EngineRpc {
    async fn handle(&self, method: &str, params: serde_json::Value) -> Result<RpcReply, RpcError> {
        // An agent's chats: capped at its own access, runs as the chat is
        // set, attributed by Nia (rpc/agent_gate.rs). Before forwarding.
        let params = self.agent_gate(method, params)?;
        // Activity log, its local viewer page and the error-feedback switch:
        // this device's own diagnostics, answered here and never forwarded.
        if matches!(
            method,
            methods::GET_LOG_VIEWER_URL
                | methods::GET_FEEDBACK_SETTINGS
                | methods::SET_FEEDBACK_SETTINGS
                | methods::REPORT_FEEDBACK
        ) && !matches!(nia_rpc::caller(), nia_rpc::Caller::Local)
        {
            return Err(RpcError::Failed("Diagnostics settings require a local client".into()));
        }
        match method {
            methods::QUERY_ACTIVITY_LOGS => {
                let mut query: crate::activity::LogQuery = serde_json::from_value(params)
                    .map_err(|err| RpcError::BadParams(format!("activity log query: {err}")))?;
                match nia_rpc::caller() {
                    nia_rpc::Caller::Local => {}
                    nia_rpc::Caller::Agent { chat: Some(chat) } if !chat.trim().is_empty() => {
                        query.chat = Some(chat);
                        query.limit = Some(query.limit.unwrap_or(100).clamp(1, 500));
                    }
                    _ => return Err(RpcError::Failed("Activity logs require a local client or a Nia chat".into())),
                }
                let dir = self.repos.data_dir().to_path_buf();
                let logs = tokio::task::spawn_blocking(move || crate::activity::query(&dir, &query))
                    .await
                    .map_err(|error| RpcError::Failed(error.to_string()))?;
                return RpcReply::value(&logs);
            }
            methods::GET_LOG_VIEWER_URL => {
                let url = crate::log_viewer::ensure_started(self.repos.data_dir());
                return RpcReply::value(&serde_json::json!({ "url": url }));
            }
            methods::GET_FEEDBACK_SETTINGS => {
                return RpcReply::value(&crate::feedback::status(self.repos.data_dir()));
            }
            methods::SET_FEEDBACK_SETTINGS => {
                let enabled = params
                    .get("enabled")
                    .and_then(serde_json::Value::as_bool)
                    .ok_or_else(|| RpcError::BadParams("enabled must be a boolean".into()))?;
                let scan_interval_secs = params
                    .get("scanIntervalSecs")
                    .and_then(serde_json::Value::as_u64);
                let settings = crate::feedback::update_settings(
                    self.repos.data_dir(),
                    Some(enabled),
                    scan_interval_secs,
                )
                .map_err(|err| RpcError::Failed(format!("couldn't save feedback settings: {err}")))?;
                crate::activity::info(
                    "user",
                    "feedback.toggled",
                    if enabled { "开启反馈错误日志" } else { "关闭反馈错误日志" },
                )
                .actor("settings")
                .data(serde_json::json!({
                    "enabled": enabled,
                    "scanIntervalSecs": settings.scan_interval_secs,
                }))
                .emit();
                if enabled {
                    crate::feedback::on_enabled(self.repos.data_dir());
                } else {
                    crate::feedback::notify_runtime(self.repos.data_dir());
                }
                return RpcReply::value(&crate::feedback::status(self.repos.data_dir()));
            }
            methods::REPORT_FEEDBACK => {
                let message = params
                    .get("message")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                let chat_id = params
                    .get("chatId")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned);
                let dir = self.repos.data_dir().to_path_buf();
                let outcome = tokio::task::spawn_blocking(move || {
                    crate::feedback::submit_manual(&dir, &message, chat_id.as_deref())
                })
                .await
                .map_err(|error| RpcError::Failed(error.to_string()))?;
                return RpcReply::value(&outcome);
            }
            _ => {}
        }
        // Machine stats: answered here, or asked of another of the
        // account's devices with its own deadline and error words.
        if method == methods::DEVICE_STATS {
            return self.device_stats(params).await;
        }
        // Device-addressed routing: forward calls that target another device over its
        // relay. The target compares the id to its own, so forwards cannot loop.
        if forwardable(method)
            && let Some(target) = params.get("targetDeviceId").and_then(|v| v.as_str())
            && target != self.doc_host.device_id()
        {
            let target = target.to_string();
            // Another device's tickets are the person's to edit: an agent's
            // token may not reach another device's ledger through here (its
            // Bot's tools act on this device's ledger only). Sent on, the
            // call arrives there as a peer's (`Caller::Peer`).
            if forwardable_ticket(method) && !nia_rpc::caller().is_local() {
                return Err(RpcError::Failed(
                    "another device's tickets are the person's to edit from here".into(),
                ));
            }
            // A file on this device can't be read there: another device
            // installs from a link.
            if method == methods::INSTALL_PLUGIN && params.get("path").is_some_and(|p| !p.is_null()) {
                return Err(RpcError::BadParams(
                    "Another device installs a plugin from a link (url), not a file on this one".into(),
                ));
            }
            // What only that device may answer for itself (credentials,
            // signing, templates' consent), refused there too.
            if nia_rpc::peer_refused(method, &params) {
                return Err(RpcError::Failed(format!(
                    "{method}: only that device's own window can do that. It's waiting for you there."
                )));
            }
            // A review, an allow and a file sent there are Nia's consent
            // window's and Settings → Plugins': this device's app, never an
            // agent's token (which can't call them here either).
            if nia_rpc::app_forward_only(method, &params) {
                if !nia_rpc::caller().is_local() {
                    return Err(crate::plugins::reviews::needed("Allowing a plugin on another device"));
                }
                let reply = self.forward(&target, method, params).await;
                return reply.map_err(|error| remote_plugins::older_engine(&target, method, error));
            }
            if matches!(
                method,
                methods::START_AGENT_LOGIN
                    | methods::POLL_AGENT_LOGIN
                    | methods::COMPLETE_AGENT_LOGIN
                    | methods::CANCEL_AGENT_LOGIN
            ) {
                return self.forward_agent_login(&target, method, params).await;
            }
            // Pair while the open crosses the relay, so the terminal's
            // stream usually starts on the direct link.
            if method == methods::OPEN_TERMINAL
                && let Some(previews) = &self.previews
            {
                previews.warm_peer(&target);
            }
            if matches!(
                method,
                methods::SUBSCRIBE_TERMINAL
                    | methods::WRITE_TERMINAL
                    | methods::RESIZE_TERMINAL
                    | methods::CLOSE_TERMINAL
            ) {
                return self.remote_terminal(&target, method, params).await;
            }
            if method == methods::UPDATE_STATUS {
                return self.follow_update_status(target, params).await;
            }
            if method == methods::APPLY_UPDATE {
                return self.forward_apply_update(&target, params).await;
            }
            if method == methods::RUN_COMMAND && params["background"] == true {
                let started = self.forward(&target, method, params).await?;
                if let RpcReply::Value(started) = &started {
                    self.show_command(Some(&target), started);
                }
                return Ok(started);
            }
            return self.forward(&target, method, params).await;
        }
        if matches!(
            method,
            methods::SIGN_OUT
                | methods::COMPLETE_AGENT_LOGIN
                | methods::ACTIVATE_AGENT_ACCOUNT
                | methods::FORGET_AGENT_ACCOUNT
        ) {
            self.voice.retire();
        }
        if voice_remote::handles(method) {
            return self.voice_remote(method, params).await;
        }
        if AuthRpc::handles(method) {
            return AuthRpc::new(self.auth()?.clone())
                .handle(method, params)
                .await;
        }
        // Plugin management: IPC-only (never in `forwardable`), acting for
        // this runtime's signed-in user against the edge. Boxed so its state
        // stays out of this dispatcher's already-large frame.
        if crate::plugins::handles(method) {
            let Some(plugins) = self.plugins.clone() else {
                return Err(RpcError::Failed("Plugins aren't available here".into()));
            };
            return Box::pin(async move { plugins.dispatch(method, params).await }).await;
        }
        if crate::mcp_servers::handles(method) {
            let Some(mcp_servers) = self.mcp_servers.clone() else {
                return Err(RpcError::Failed("MCP servers aren't available here".into()));
            };
            return Box::pin(async move { mcp_servers.handle_rpc(method, params).await }).await;
        }
        if crate::acp_registry::handles(method) {
            return Box::pin(crate::acp_registry::dispatch(
                &self.registry,
                self.harness_updates.as_ref(),
                method,
                params,
            ))
            .await;
        }
        match method {
            methods::ENGINE_INFO => RpcReply::value(&self.engine_info),
            methods::ENGINE_READY => RpcReply::value(&serde_json::json!({ "ready": true })),
            methods::LIST_HARNESSES => {
                RpcReply::value(&self.registry.descriptors_for(include_registry(&params)))
            }
            methods::INSTALL_HARNESS => {
                let p: ListModelsParams = parse_params(params)?;
                let installing = self.registry.installs.begin(p.harness)?;
                let descriptors = install_harness_with(&self.registry, p.harness, || {
                    run_requested_install(p.harness, installing.cancel.clone())
                })
                .await?;
                RpcReply::value(&descriptors)
            }
            methods::CANCEL_INSTALL => {
                let p: ListModelsParams = parse_params(params)?;
                self.registry.installs.cancel(p.harness);
                RpcReply::value(&serde_json::json!({}))
            }
            methods::GET_TITLE_SETTINGS => RpcReply::value(&self.registry.title_settings()),
            methods::GET_COMMIT_CREDIT => match self.registry.commit_credit() {
                Some(credit) => RpcReply::value(&credit.status()),
                None => Err(RpcError::Failed(
                    "Commit credit isn't available on this engine.".into(),
                )),
            },
            methods::SET_COMMIT_CREDIT => {
                #[derive(serde::Deserialize)]
                struct Params {
                    enabled: bool,
                }
                let p: Params = parse_params(params)?;
                let credit = self.registry.commit_credit().ok_or_else(|| {
                    RpcError::Failed("Commit credit isn't available on this engine.".into())
                })?;
                let status = credit
                    .set(p.enabled)
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&status)
            }
            methods::SET_TITLE_SETTINGS => {
                let p: crate::registry::TitleSettings = parse_params(params)?;
                self.registry
                    .set_title_settings(p)
                    .map_err(RpcError::Failed)?;
                RpcReply::value(&self.registry.title_settings())
            }
            methods::GET_NATIVE_SUBAGENTS => {
                RpcReply::value(&self.registry.native_subagent_settings())
            }
            methods::SET_NATIVE_SUBAGENTS => {
                let p: SetHarnessEnabledParams = parse_params(params)?;
                self.registry
                    .set_native_subagents(p.harness, p.enabled)
                    .map_err(RpcError::Failed)?;
                RpcReply::value(&self.registry.native_subagent_settings())
            }
            methods::GET_CODE_MODE => RpcReply::value(&self.registry.code_mode_settings()),
            methods::GET_NIA_MCP_ONLY => RpcReply::value(&self.registry.nia_mcp_only_settings()),
            methods::SET_NIA_MCP_ONLY => {
                let p: SetHarnessEnabledParams = parse_params(params)?;
                self.registry
                    .set_nia_mcp_only(p.harness, p.enabled)
                    .map_err(RpcError::Failed)?;
                RpcReply::value(&self.registry.nia_mcp_only_settings())
            }
            methods::SET_CODE_MODE => {
                let p: SetHarnessEnabledParams = parse_params(params)?;
                self.registry
                    .set_code_mode(p.harness, p.enabled)
                    .map_err(RpcError::Failed)?;
                RpcReply::value(&self.registry.code_mode_settings())
            }
            methods::SET_HARNESS_ENABLED => {
                let include = include_registry(&params);
                let p: SetHarnessEnabledParams = parse_params(params)?;
                update_harness_enabled(&self.registry, p.harness, p.enabled).await?;
                if let Some(coordinator) = &self.harness_updates {
                    coordinator.refresh_enabled();
                }
                // Fresh catalog in the reply: the page repaints from it in one
                // round trip, and a refused/raced toggle self-corrects.
                RpcReply::value(&self.registry.descriptors_for(include))
            }
            methods::LIST_MODELS => {
                let p: ListModelsParams = parse_params(params)?;
                let lease = std::sync::Arc::new(self.registry.execution_lease(p.harness).await);
                let harness = self
                    .registry
                    .resolve(p.harness)
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                let models = crate::model_catalogs::list_with_lease(
                    self.repos.data_dir(),
                    harness,
                    p.force,
                    Some(lease),
                )
                .await
                .map_err(|e| RpcError::Failed(e.to_string()))?;
                // A catalog that changed is told to plugins (models.updated).
                if let Some(plugins) = &self.plugins {
                    plugins.agents().observe_models(p.harness, &models);
                }
                // 模型目录刷新后，后台把原生前台的失效模型对齐到在线目录。
                if let Ok(deps) = self.bot_deps() {
                    tokio::spawn(async move {
                        let changes = crate::bot::model_sync::reconcile_bots(&deps.bot).await;
                        for change in &changes {
                            if let Some(chat_id) = change.home_chat_id.as_deref() {
                                let _ = deps.doc_host.queue_bot_notice(chat_id, &change.notice());
                            }
                        }
                    });
                }
                RpcReply::value(&models)
            }
            methods::LIST_SKILLS => {
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct Params {
                    harness: HarnessId,
                    #[serde(default)]
                    chat_id: Option<String>,
                    #[serde(default)]
                    space_id: Option<String>,
                    #[serde(default)]
                    path: Option<String>,
                }
                let p: Params = parse_params(params)?;
                let root = self
                    .catalog_root(&FileSearchParams {
                        query: String::new(),
                        chat_id: p.chat_id,
                        space_id: p.space_id,
                        path: p.path,
                    })
                    .await?;
                let skills = self
                    .registry
                    .discover_skills(p.harness, &root)
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&skills)
            }
            methods::LIST_COMMANDS => {
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct Params {
                    harness: HarnessId,
                    #[serde(default)]
                    chat_id: Option<String>,
                    #[serde(default)]
                    space_id: Option<String>,
                    #[serde(default)]
                    path: Option<String>,
                }
                let p: Params = parse_params(params)?;
                let root = self
                    .catalog_root(&FileSearchParams {
                        query: String::new(),
                        chat_id: p.chat_id,
                        space_id: p.space_id,
                        path: p.path,
                    })
                    .await?;
                let commands = self
                    .registry
                    .discover_commands(p.harness, &root)
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&commands)
            }
            methods::COMPOSER_CATALOG => {
                let p: ComposerCatalogParams = parse_params(params)?;
                let (root, catalog) = self.composer_catalog(&p).await?;
                let mut value = serde_json::Map::new();
                value.insert(
                    "root".into(),
                    serde_json::Value::String(root.to_string_lossy().into_owned()),
                );
                match catalog.commands {
                    Ok(commands) => {
                        value.insert("commands".into(), serde_json::json!(commands));
                    }
                    Err(error) => {
                        value.insert("commands".into(), serde_json::Value::Null);
                        value.insert("commandError".into(), serde_json::Value::String(error));
                    }
                }
                match catalog.skills {
                    Ok(skills) => {
                        value.insert("skills".into(), serde_json::json!(skills));
                    }
                    Err(error) => {
                        value.insert("skills".into(), serde_json::Value::Null);
                        value.insert("skillError".into(), serde_json::Value::String(error));
                    }
                }
                RpcReply::value(&serde_json::Value::Object(value))
            }
            methods::QUEUE_COMMAND => {
                let p: QueueCommandParams = parse_params(params)?;
                let command_id = self
                    .doc_host
                    .queue_command_with_transfers(&p.chat_id, p.command, p.transfers)
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&serde_json::json!({ "commandId": command_id }))
            }
            methods::WARM_START => {
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct WarmStartParams {
                    chat_id: String,
                    request: nia_proto::RunRequest,
                    #[serde(default)]
                    typed: bool,
                }
                let p: WarmStartParams = parse_params(params.clone())?;
                let Some(harness) = p.request.harness else {
                    return Err(RpcError::BadParams("a warm start names its harness".into()));
                };
                // An agent known to be signed out: its CLI would only wait for a
                // sign-in, so nothing starts early (its send says what's wrong).
                if warm_signed_out(
                    self.agent_accounts.watch_snapshots().borrow().as_ref(),
                    harness,
                    |name| std::env::var_os(name).is_some_and(|v| !v.is_empty()),
                ) {
                    self.sessions.warm_stop(&p.chat_id).await;
                    return RpcReply::value(
                        &serde_json::json!({ "outcome": crate::sessions::WarmOutcome::Unsupported }),
                    );
                }
                // Only for a chat on this device: one elsewhere would outlive
                // this app's quit (only this engine hears it), so nothing
                // starts early there.
                if params
                    .get("targetDeviceId")
                    .and_then(|v| v.as_str())
                    .is_some_and(|target| target != self.doc_host.device_id())
                {
                    return RpcReply::value(&serde_json::json!({ "outcome": crate::sessions::WarmOutcome::Unsupported }));
                }
                let outcome = self
                    .sessions
                    .warm_start(&p.chat_id, harness, p.request, p.typed)
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&serde_json::json!({ "outcome": outcome }))
            }
            methods::WARM_STOP => {
                let p: ChatParams = parse_params(params)?;
                self.sessions.warm_stop(&p.chat_id).await;
                RpcReply::value(&serde_json::json!({}))
            }
            methods::TAKE_PROJECT_ACTION_SETUP => {
                let p: TakeProjectActionSetupParams = parse_params(params)?;
                let outcome = self
                    .project_actions
                    .take_setup_handoff(&p.command_id, &p.chat_id);
                match outcome {
                    Some(outcome) => RpcReply::value(&serde_json::json!({
                        "ready": true,
                        "setupAction": outcome.setup_action,
                        "setupError": outcome.setup_error,
                    })),
                    None => RpcReply::value(&serde_json::json!({ "ready": false })),
                }
            }
            methods::RETRY_DELIVERY => {
                let p: ChatParams = parse_params(params)?;
                self.doc_host
                    .retry_delivery(&p.chat_id)
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&serde_json::json!({}))
            }
            methods::RELAY_COMMAND => {
                let p: RelayCommandParams = parse_params(params)?;
                let outcome = self
                    .doc_host
                    .ingest_relayed_command(&p.chat_id, p.entry)
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&serde_json::json!({ "outcome": outcome }))
            }
            methods::FORK_SIDE_CHAT => {
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct ForkParams {
                    chat_id: String,
                    source_chat_id: String,
                    /// Where the fork hangs in the tree. Defaults to the
                    /// source; a side chat's own fork button passes the
                    /// side chat's parent so the copy lists as a sibling.
                    #[serde(default)]
                    parent_chat_id: Option<String>,
                    /// A `/btw` fork: keep the copied history for the model,
                    /// but start its UI below the seam.
                    #[serde(default)]
                    clean: bool,
                }
                let p: ForkParams = parse_params(params)?;
                let parent_chat_id = p
                    .parent_chat_id
                    .clone()
                    .filter(|id| !id.trim().is_empty())
                    .unwrap_or_else(|| p.source_chat_id.clone());
                let failed = |e: crate::EngineError| RpcError::Failed(e.to_string());
                let source = self
                    .workspace
                    .chat(&p.source_chat_id)
                    .map_err(failed)?
                    .ok_or_else(|| RpcError::Failed("Source chat no longer exists".into()))?;
                if source.device_id != self.doc_host.device_id() {
                    return Err(RpcError::Failed(
                        "Fork must be created on the source device".into(),
                    ));
                }
                if let Some(existing) = self
                    .workspace
                    .chat(&p.chat_id)
                    .map_err(|e| RpcError::Failed(e.to_string()))?
                {
                    if existing.parent_chat_id.as_deref() == Some(parent_chat_id.as_str()) {
                        return RpcReply::value(&existing);
                    }
                    return Err(RpcError::Failed("Chat id already exists".into()));
                }
                let source_doc = self.doc_host.open(&p.source_chat_id).map_err(failed)?;
                let entries = source_doc
                    .doc()
                    .read_entries()
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                // A `/btw` fork may be cut while the source is still in its
                // first turn, when there is no completed reply to anchor at:
                // it copies nothing and carries the whole in-flight turn as
                // the seam's digest. A plain fork needs something to copy.
                let boundary = entries.iter().rposition(|entry| {
                    entry.role == nia_doc::MessageRole::Assistant
                        && entry.status == Some(nia_doc::MessageStatus::Complete)
                });
                if boundary.is_none() && !p.clean {
                    return Err(RpcError::Failed(
                        "Wait for a completed response before starting a side chat".into(),
                    ));
                }
                // The prefix the fork copies (`entries[..copied]`), and what
                // it leaves in flight for the seam's digest.
                let copied = boundary.map_or(0, |boundary| boundary + 1);
                let mut chat = source.clone();
                chat.id = p.chat_id;
                chat.parent_chat_id = Some(parent_chat_id);
                chat.title = None; // First side-chat turn receives its own generated title.
                chat.archived = false;
                chat.created_at = chrono::Utc::now();
                chat.last_message_at = None;
                chat.last_message_preview = None;
                chat.last_seen_at = None;
                chat.harness_session_id = None;
                chat.harness_session_cwd = None;
                chat.room_gen = Some(2);
                // Missing rows open on chat2. Persist history before publishing
                // the registry row so a crash cannot leave a discoverable empty fork.
                let target = self.doc_host.open(&chat.id).map_err(failed)?;
                let existing = target
                    .doc()
                    .read_entries()
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                for entry in entries[..copied]
                    .iter()
                    .filter(|entry| !existing.iter().any(|e| e.id == entry.id))
                {
                    let mut entry = entry.clone();
                    // Historical approvals belong to the source runtime; they
                    // must never block or send answers from the new composer.
                    // So does a subagent still running there: nothing in the
                    // fork would ever settle its copied chip, so the copy
                    // settles the chip `failed`, like run end and the restart
                    // sweep; the subagent's doc stays the source's.
                    for part in &mut entry.parts {
                        match part {
                            nia_doc::MessagePart::Input {
                                resolved, answers, ..
                            } => {
                                if !*resolved {
                                    // Never answered in the source; closed here.
                                    *answers = Some(Vec::new());
                                }
                                *resolved = true;
                            }
                            nia_doc::MessagePart::Tool {
                                subagent_status, ..
                            } if *subagent_status == Some(nia_doc::SubagentStatus::Running) => {
                                *subagent_status = Some(nia_doc::SubagentStatus::Failed);
                            }
                            _ => {}
                        }
                    }
                    target
                        .doc()
                        .push_message(&entry)
                        .map_err(|e| RpcError::Failed(e.to_string()))?;
                }
                // The seam: everything above came from the source. Its own
                // entry (system role, complete) so the copied history and the
                // fork's first turn never share a row.
                let marker_id = format!("fork:{}", chat.id);
                // A `/btw` side chat is cut at the source's last completed
                // reply (or at its start, when the first turn is still
                // running); what the source is doing now would otherwise be
                // invisible to it. Carry that as a bounded digest on the
                // seam: the first provider turn reads it as history, and no
                // client renders it (the seam is a divider).
                let progress = if p.clean {
                    side_chat_progress(&source, &entries[copied..])
                } else {
                    None
                };
                if !existing.iter().any(|e| e.id == marker_id) {
                    let source_title = source
                        .title
                        .clone()
                        .or_else(|| source.last_message_preview.clone())
                        .unwrap_or_else(|| "New session".into());
                    target
                        .doc()
                        .push_message(&nia_doc::SessionMessageEntry {
                            duration_ms: None,
                            id: marker_id.clone(),
                            role: nia_doc::MessageRole::System,
                            parts: vec![nia_doc::MessagePart::Fork {
                                id: marker_id,
                                source_chat_id: source.id.clone(),
                                source_title,
                                clean: p.clean,
                                progress,
                            }],
                            created_at: chrono::Utc::now().timestamp_millis(),
                            device_id: self.doc_host.device_id().to_owned(),
                            status: Some(nia_doc::MessageStatus::Complete),
                            continuation_of: None,
                        })
                        .map_err(|e| RpcError::Failed(e.to_string()))?;
                }
                self.doc_host.persist_fork(&target).map_err(failed)?;
                self.workspace.import_chat_row(&chat).map_err(failed)?;
                RpcReply::value(&chat)
            }
            methods::POST_NOTIFICATION => {
                #[derive(serde::Deserialize)]
                struct Params {
                    source: String,
                    title: String,
                    #[serde(default)]
                    body: String,
                    #[serde(default)]
                    session: Option<String>,
                }
                let p: Params = parse_params(params)?;
                let title: String = p.title.lines().next().unwrap_or_default().trim().chars().take(120).collect();
                if title.is_empty() || p.source.is_empty() {
                    return Err(RpcError::BadParams("A notification needs a title and who asked".into()));
                }
                let outcome = crate::desktop_notify::post_for(
                    self.repos.data_dir(),
                    &self.viewport_focus,
                    &p.source,
                    &title,
                    &p.body,
                    p.session.as_deref(),
                );
                RpcReply::value(&serde_json::json!({ "outcome": outcome }))
            }
            methods::SET_VIEWPORT_FOCUS => {
                #[derive(serde::Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct Params {
                    viewport_id: String,
                    focused: bool,
                }
                let p: Params = parse_params(params)?;
                self.viewport_focus.set(&p.viewport_id, p.focused);
                RpcReply::value(&serde_json::json!({}))
            }
            methods::FOCUS_CHAT => {
                let p: ChatParams = parse_params(params)?;
                self.doc_host
                    .focus_chat(&p.chat_id)
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&serde_json::json!({}))
            }
            methods::WATCH_DOC_MESSAGES => {
                // Opt-in: older viewports retain the full-reset contract.
                let opening_tail = params
                    .get("openingTail")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                // Opt-in too: a reply's changed parts alone (`parts` frames),
                // for a viewport that applies them.
                let options = nia_doc::DiffOptions {
                    part_patches: params
                        .get("partPatches")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false),
                };
                let window = params
                    .get("window")
                    .filter(|v| !v.is_null())
                    .map(|v| serde_json::from_value::<nia_doc::TranscriptWindow>(v.clone()))
                    .transpose()
                    .map_err(|e| RpcError::BadParams(e.to_string()))?;
                // What the reader holds (each entry's id and `entry_sum`):
                // it's sent what changed since, not the transcript.
                let known = params
                    .get("known")
                    .filter(|v| !v.is_null())
                    .map(|v| serde_json::from_value::<Vec<(String, u64)>>(v.clone()))
                    .transpose()
                    .map_err(|e| RpcError::BadParams(e.to_string()))?;
                let p: ChatParams = parse_params(params)?;
                // Someone reading the chat (this device's app, or another
                // device) keeps its parked agent for the longer idle window:
                // its person is likely to write next. Not an agent reading
                // it through its tools.
                let viewer = (!matches!(nia_rpc::caller(), nia_rpc::Caller::Agent { .. }))
                    .then(|| self.sessions.retain_viewer(&p.chat_id));
                if let Some(window) = window {
                    return windowed_doc_messages_stream(self.doc_host.clone(), p.chat_id, window)
                        .await
                        .map(|stream| {
                            RpcReply::Stream(
                                stream
                                    .map(move |frame| {
                                        let _held = &viewer;
                                        frame
                                    })
                                    .boxed(),
                            )
                        });
                }
                // An open transcript keeps its chat's checkout diff live (and
                // discardable) even when the chat is archived; the guard lives
                // exactly as long as the stream.
                let interest = self.diff_sync.retain_chat(&p.chat_id);
                let stream = if let Some(known) = known {
                    since_doc_messages_stream(self.doc_host.clone(), p.chat_id, options, known).await?
                } else if opening_tail {
                    opening_doc_messages_stream(self.doc_host.clone(), p.chat_id, options).await?
                } else {
                    let handle = self
                        .doc_host
                        .open(&p.chat_id)
                        .map_err(|e| RpcError::Failed(e.to_string()))?;
                    doc_messages_stream(handle.watch_messages(), handle.doc_arc(), options)
                };
                Ok(RpcReply::Stream(
                    stream
                        .map(move |frame| {
                            let _held = (&interest, &viewer);
                            frame
                        })
                        .boxed(),
                ))
            }
            methods::WATCH_QUEUE => {
                let p: ChatParams = parse_params(params)?;
                let handle = self
                    .doc_host
                    .open(&p.chat_id)
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                let rx = handle.watch_queue();
                Ok(RpcReply::Stream(
                    futures::stream::unfold((rx, true), |(mut rx, first)| async move {
                        if !first {
                            rx.changed().await.ok()?;
                        }
                        let items = rx.borrow_and_update().clone();
                        let value = serde_json::json!({ "items": items });
                        Some((value, (rx, false)))
                    })
                    .boxed(),
                ))
            }
            methods::QUEUE_MESSAGE => {
                let p: QueueMessageParams = parse_params(params)?;
                if let Some(cfg) = &p.config {
                    let switching = self
                        .workspace
                        .chat(&p.chat_id)
                        .map_err(|e| RpcError::Failed(e.to_string()))?
                        .and_then(|chat| chat.config)
                        .is_some_and(|current| current.harness != cfg.harness);
                    if switching && !self.host_switches_providers(&p.chat_id) {
                        return Err(RpcError::Failed(
                            "This chat's computer needs a newer Nia to switch provider".into(),
                        ));
                    }
                }
                let id = self
                    .doc_host
                    .queue_message_with_config(
                        &p.chat_id,
                        &p.text,
                        p.attachments,
                        p.hold_for_turn_end,
                        p.transfers,
                        p.config,
                    )
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&serde_json::json!({ "id": id }))
            }
            methods::UPDATE_QUEUED_MESSAGE => {
                let p: QueuedMessageParams = parse_params(params)?;
                let changed = self
                    .doc_host
                    .update_queued_message(&p.chat_id, &p.id, &p.text)
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&serde_json::json!({ "changed": changed }))
            }
            methods::BEGIN_QUEUED_MESSAGE_EDIT => {
                let p: BeginQueuedMessageEditParams = parse_params(params)?;
                let outcome = self
                    .doc_host
                    .begin_queued_message_edit(
                        &p.chat_id,
                        &p.id,
                        &p.editor_device_id,
                        &p.editor_instance_id,
                    )
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(
                    &serde_json::to_value(outcome).map_err(|e| RpcError::Failed(e.to_string()))?,
                )
            }
            methods::RENEW_QUEUED_MESSAGE_EDIT => {
                let p: RenewQueuedMessageEditParams = parse_params(params)?;
                let outcome = self
                    .doc_host
                    .renew_queued_message_edit(&p.chat_id, &p.id, &p.lease_id)
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(
                    &serde_json::to_value(outcome).map_err(|e| RpcError::Failed(e.to_string()))?,
                )
            }
            methods::FINISH_QUEUED_MESSAGE_EDIT => {
                let p: FinishQueuedMessageEditParams = parse_params(params)?;
                let action = match p.action {
                    FinishQueuedMessageEditAction::Commit => {
                        crate::doc_host::FinishQueueEditAction::Commit
                    }
                    FinishQueuedMessageEditAction::Cancel => {
                        crate::doc_host::FinishQueueEditAction::Cancel
                    }
                    FinishQueuedMessageEditAction::Discard => {
                        crate::doc_host::FinishQueueEditAction::Discard
                    }
                    FinishQueuedMessageEditAction::ReleaseUnchanged => {
                        crate::doc_host::FinishQueueEditAction::ReleaseUnchanged
                    }
                };
                let outcome = self
                    .doc_host
                    .finish_queued_message_edit_with_attachments(
                        &p.chat_id,
                        &p.id,
                        &p.lease_id,
                        action,
                        p.text.as_deref(),
                        p.expected_text_hash.as_deref(),
                        p.attachments.as_deref(),
                    )
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(
                    &serde_json::to_value(outcome).map_err(|e| RpcError::Failed(e.to_string()))?,
                )
            }
            methods::MOVE_QUEUED_MESSAGE => {
                let p: QueuedMessageParams = parse_params(params)?;
                let changed = self
                    .doc_host
                    .move_queued_message(&p.chat_id, &p.id, p.to_index)
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&serde_json::json!({ "changed": changed }))
            }
            methods::REMOVE_QUEUED_MESSAGE => {
                let p: QueuedMessageParams = parse_params(params)?;
                let removed = self
                    .doc_host
                    .remove_queued_message(&p.chat_id, &p.id)
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&serde_json::json!({ "removed": removed }))
            }
            methods::STOP_BACKGROUND_TASK => {
                let p: BackgroundTaskParams = parse_params(params)?;
                // A command its agent left running with run_command, wherever.
                if let Some((id, device)) = crate::commands::CommandTask::parse(&p.task_id) {
                    match device.filter(|d| d != self.doc_host.device_id()) {
                        Some(device) => {
                            self.forward(
                                &device,
                                methods::STOP_COMMAND,
                                serde_json::json!({ "id": id }),
                            )
                            .await?;
                        }
                        None => {
                            self.commands.stop(&id).await.map_err(RpcError::Failed)?;
                        }
                    }
                    self.sessions.hide_command(&p.chat_id, &p.task_id);
                    return RpcReply::value(&serde_json::json!({ "stopping": true }));
                }
                let stopping = self.sessions.stop_background_task(&p.chat_id, &p.task_id);
                RpcReply::value(&serde_json::json!({ "stopping": stopping }))
            }
            methods::AWAIT_BACKGROUND => {
                let p: AwaitBackgroundParams = parse_params(params)?;
                if p.task_ids.is_empty() || p.task_ids.len() > 20 {
                    return Err(RpcError::BadParams("name 1 to 20 task ids".into()));
                }
                match self
                    .sessions
                    .await_background(&p.chat_id, &p.task_ids, p.waiting.unwrap_or(true))
                {
                    Ok(outcome) => RpcReply::value(&serde_json::json!({
                        "matched": outcome.matched,
                        "unmatched": outcome.unmatched,
                    })),
                    Err(crate::sessions::AwaitRefused::NoRun) => Err(RpcError::Failed(
                        "This chat has no running agent here".into(),
                    )),
                    Err(crate::sessions::AwaitRefused::NoWake) => Err(RpcError::Failed(
                        "This agent's runtime doesn't wake it when background work ends, so it \
                         can't wait on it after its turn. Wait for the work inside your turn \
                         (poll or read its output) before you finish."
                            .into(),
                    )),
                }
            }
            methods::REGISTER_DELEGATED_TASK
            | methods::UPDATE_DELEGATED_TASK
            | methods::NOTE_HANDED
            | methods::LIST_DELEGATED_TASKS
            | methods::GET_ASYNC_DELEGATION
            | methods::SET_ASYNC_DELEGATION => self.delegation(method, params),
            methods::STOP_WAITING => {
                let p: StopWaitingParams = parse_params(params)?;
                let stopped = self.sessions.stop_waiting(&p.chat_id);
                RpcReply::value(&serde_json::json!({ "stopped": stopped }))
            }
            methods::READ_BACKGROUND_TASK_OUTPUT => {
                let p: BackgroundTaskParams = parse_params(params)?;
                if let Some((id, device)) = crate::commands::CommandTask::parse(&p.task_id) {
                    let output = match device.filter(|d| d != self.doc_host.device_id()) {
                        Some(device) => match self
                            .forward(
                                &device,
                                methods::READ_COMMAND_OUTPUT,
                                serde_json::json!({ "id": id, "tail": true }),
                            )
                            .await
                        {
                            Ok(RpcReply::Value(value)) => serde_json::from_value(value).ok(),
                            _ => None,
                        },
                        None => self.commands.tail(&id).ok(),
                    };
                    let output: Option<nia_proto::BackgroundTaskOutput> = output;
                    return RpcReply::value(&output);
                }
                let output = self
                    .sessions
                    .background_task_output(&p.chat_id, &p.task_id)
                    .await;
                RpcReply::value(&output)
            }
            methods::SEND_QUEUED_MESSAGE_NOW => {
                let p: QueuedMessageParams = parse_params(params)?;
                let sent = self
                    .doc_host
                    .send_queued_now(&p.chat_id, &p.id)
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&serde_json::json!({ "sent": sent }))
            }
            methods::STEER_QUEUED_MESSAGE_NOW => {
                let p: QueuedMessageParams = parse_params(params)?;
                let sent = self
                    .doc_host
                    .steer_queued_now(&p.chat_id, &p.id)
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&serde_json::json!({ "sent": sent }))
            }
            methods::PROBE_SYNC => {
                // Focus probes remain cheap.
                self.workspace.probe();
                self.doc_host.probe_open_chats();
                self.doc_host.probe_edge_reachability();
                RpcReply::value(&serde_json::json!({}))
            }
            methods::SYNC_STATUS => {
                fn room_json(s: &nia_sync::RoomStatsSnapshot) -> serde_json::Value {
                    serde_json::json!({
                        "connected": s.connected,
                        "synced": s.synced,
                        "lastPushedMs": s.last_pushed_ms,
                        "lastAckMs": s.last_ack_ms,
                        "rejoins": s.rejoins,
                        "probes": s.probes,
                        "fullResyncs": s.full_resyncs,
                        "disconnects": s.disconnects,
                        "rejected": s.rejected,
                        "digestMismatches": s.digest_mismatches,
                    })
                }
                fn chat2_json(s: &nia_sync::ChatStatsSnapshot) -> serde_json::Value {
                    serde_json::json!({
                        "connected": s.connected,
                        "serverKnown": s.server_known,
                        "cursor": s.cursor,
                        "headSeq": s.head_seq,
                        "seqFloor": s.seq_floor,
                        "checkpointSeq": s.checkpoint_seq,
                        "checkpointSize": s.checkpoint_size,
                        "rowCount": s.row_count,
                        "rowBytes": s.row_bytes,
                        "pendingPushes": s.pending_pushes,
                        "rejoins": s.rejoins,
                        "disconnects": s.disconnects,
                        "rejected": s.rejected,
                        "serverResets": s.server_resets,
                        "unreadableRows": s.unreadable_rows,
                    })
                }
                let workspace = self.workspace.sync_status();
                let chats: Vec<serde_json::Value> = self
                    .doc_host
                    .sync_statuses()
                    .iter()
                    .map(|(chat_id, room)| {
                        serde_json::json!({
                            "chatId": chat_id,
                            "room": room.as_ref().map(chat2_json),
                            "state": self.doc_host.chat_sync_state(chat_id),
                        })
                    })
                    .collect();
                RpcReply::value(&serde_json::json!({
                    "deviceId": self.doc_host.device_id(),
                    "nowMs": crate::now_ms(),
                    "workspace": workspace.as_ref().map(room_json),
                    "chats": chats,
                    "resources": self.doc_host.sync_resources(),
                }))
            }
            methods::CHAT_TAIL => {
                let p: ChatParams = parse_params(params)?;
                let tail = self
                    .doc_host
                    .chat_tail(&p.chat_id)
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&tail)
            }
            methods::WATCH_CONNECTIVITY => Ok(RpcReply::Stream(watch_stream(
                self.doc_host.watch_connectivity(),
            ))),
            methods::WATCH_TRANSFERS => Ok(RpcReply::Stream(watch_stream(
                self.doc_host.watch_transfers(),
            ))),
            methods::WATCH_WAITING_MESSAGES => {
                let p: ChatParams = parse_params(params)?;
                let changes = self
                    .doc_host
                    .watch_waiting_messages(&p.chat_id)
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                let host = self.doc_host.clone();
                let chat = p.chat_id;
                Ok(RpcReply::Stream(
                    futures::stream::unfold((changes, true), move |(mut changes, first)| {
                        let host = host.clone();
                        let chat = chat.clone();
                        async move {
                            if !first {
                                changes.changed().await.ok()?;
                            }
                            changes.borrow_and_update();
                            // (Off the runtime's workers: a chat opened
                            // cold reads its whole doc here.)
                            let items = tokio::task::spawn_blocking(move || {
                                host.waiting_messages(&chat).unwrap_or_default()
                            })
                            .await
                            .unwrap_or_default();
                            let value = serde_json::json!({ "items": items });
                            Some((value, (changes, false)))
                        }
                    })
                    .boxed(),
                ))
            }
            methods::WATCH_PREVIEWS => {
                let p: nia_proto::WatchPreviewsParams = parse_params(params)?;
                if self
                    .workspace
                    .chat(&p.chat_id)
                    .map_err(|e| RpcError::Failed(e.to_string()))?
                    .is_none()
                {
                    return Err(RpcError::Failed("Project session not found".into()));
                }
                let previews = self
                    .previews
                    .as_ref()
                    .ok_or_else(|| RpcError::Failed("Preview discovery unavailable".into()))?;
                let catalog = previews.catalog().clone();
                let changes = catalog.subscribe();
                let chats = self.workspace.watch_chats();
                let workspace = self.workspace.clone();
                // This subscription stays on the viewing device. A remote chat
                // selects advertised services, but its URL uses our local proxy.
                let stream = futures::stream::unfold(
                    (changes, chats, true, workspace, catalog, p.chat_id),
                    |(mut changes, mut chats, first, workspace, catalog, chat_id)| async move {
                        if !first {
                            tokio::select! {
                                result = changes.changed() => { if result.is_err() { return None; } }
                                result = chats.changed() => { if result.is_err() { return None; } }
                            }
                        }
                        let mut snapshot = changes.borrow_and_update().clone();
                        chats.borrow_and_update();
                        let chat = workspace.chat(&chat_id).ok().flatten();
                        let device = chat
                            .as_ref()
                            .map(|c| c.device_id.clone())
                            .unwrap_or_default();
                        snapshot.remote = device != catalog.device_id();
                        let cwd = chat.and_then(|c| c.cwd);
                        let cwd = cwd.map(|cwd| {
                            if snapshot.remote {
                                std::path::PathBuf::from(cwd)
                            } else {
                                std::path::PathBuf::from(&cwd)
                                    .canonicalize()
                                    .unwrap_or_else(|_| cwd.into())
                            }
                        });
                        snapshot.project_name = cwd
                            .as_ref()
                            .and_then(|p| p.file_name())
                            .map(|s| s.to_string_lossy().into_owned());
                        // Servers in this checkout, and any this chat's agent
                        // or terminals started elsewhere. Only Nia-started
                        // ones: an older peer advertises every listener.
                        snapshot.services.retain(|service| {
                            service.device_id == device
                                && service.nia_owned
                                && (service.chat_id.as_deref() == Some(chat_id.as_str())
                                    || cwd.as_ref().is_some_and(|cwd| {
                                        cwd == std::path::Path::new(&service.project_cwd)
                                    }))
                        });
                        let value = serde_json::to_value(snapshot).ok()?;
                        Some((value, (changes, chats, false, workspace, catalog, chat_id)))
                    },
                );
                Ok(RpcReply::Stream(Box::pin(stream)))
            }
            methods::WATCH_CHATS if wants_changes(&params) => Ok(RpcReply::Stream(
                keyed_changes_stream(self.workspace.watch_chats(), "id"),
            )),
            methods::WATCH_CHATS => {
                Ok(RpcReply::Stream(watch_stream(self.workspace.watch_chats())))
            }

            methods::WATCH_BOTS if wants_changes(&params) => Ok(RpcReply::Stream(
                keyed_changes_stream(self.bot_host()?.watch_bots(), "id"),
            )),
            methods::WATCH_BOTS => Ok(RpcReply::Stream(watch_stream(self.bot_host()?.watch_bots()))),
            methods::LIST_BOTS => {
                let host = self.bot_host()?;
                let mut bots = host
                    .store()
                    .bots()
                    .map_err(|error| RpcError::Failed(error.to_string()))?;
                // Bots shared from other devices: read-only rows beside the
                // local ones.
                let local_ids: std::collections::HashSet<String> =
                    bots.iter().map(|bot| bot.id.clone()).collect();
                let local_device = self.workspace.device_id().to_string();
                for row in host.synced_bots() {
                    if local_ids.contains(&row.bot.id) {
                        continue;
                    }
                    if row.bot.device_id.as_deref() == Some(local_device.as_str()) {
                        continue;
                    }
                    bots.push(row.bot);
                }
                RpcReply::value(&serde_json::json!(bots))
            }
            methods::GET_BOT => {
                let bot_id = bot_str(&params, "botId")?;
                self.bot_scope(&bot_id)?;
                let host = self.bot_host()?;
                let local = host
                    .store()
                    .bot(&bot_id)
                    .map_err(|error| RpcError::Failed(error.to_string()))?;
                if let Some(bot) = local {
                    // Its persona as its file holds it now (the Bot's
                    // settings edits it; every turn reads the file, not
                    // this).
                    let files = nia_bot::BotFiles::new(host.folder(&bot.folder));
                    let soul_text = files.read_soul().unwrap_or_default();
                    let memory_lines =
                        files.read_memory().map(|lines| lines.len()).unwrap_or(0);
                    let memory_files = files.topic_files().len();
                    let mut body = serde_json::json!(bot);
                    body["soulText"] = serde_json::Value::String(soul_text);
                    body["memoryLines"] = serde_json::Value::from(memory_lines);
                    body["memoryFiles"] = serde_json::Value::from(memory_files);
                    body["heartbeatChatId"] = serde_json::json!(host
                        .store()
                        .heartbeat_session_for_bot(&bot_id)
                        .map_err(|error| RpcError::Failed(error.to_string()))?);
                    if let Some(file) = host.avatar_file(&bot_id, bot.avatar.as_deref()) {
                        body["avatarFile"] = serde_json::Value::String(file);
                    }
                    RpcReply::value(&body)
                } else {
                    // A Bot shared from another device: its row is here, its
                    // folder and ledger live there.
                    let row = host
                        .synced_bot(&bot_id)
                        .filter(|row| {
                            row.bot.device_id.as_deref()
                                != Some(self.workspace.device_id())
                        })
                        .ok_or_else(|| RpcError::Failed(format!("no such bot: {bot_id}")))?;
                    let mut body = serde_json::json!(row.bot);
                    body["soulText"] = serde_json::Value::String(row.soul_summary);
                    body["memoryLines"] = serde_json::Value::from(0);
                    body["memoryFiles"] = serde_json::Value::from(0);
                    body["remote"] = serde_json::Value::from(true);
                    body["heartbeatChatId"] = serde_json::json!(self.workspace.read_chats()
                        .map_err(|error| RpcError::Failed(error.to_string()))?
                        .into_iter()
                        .find(|chat| chat.bot_heartbeat && chat.bot_id.as_deref() == Some(&bot_id))
                        .map(|chat| chat.id));
                    if let Some(file) = host.avatar_file(&bot_id, row.bot.avatar.as_deref()) {
                        body["avatarFile"] = serde_json::Value::String(file);
                    }
                    RpcReply::value(&body)
                }
            }
            methods::LIST_BOT_PROJECTS => {
                let bot_id = bot_str(&params, "botId")?;
                self.bot_scope(&bot_id)?;
                let host = self.bot_host()?;
                let bot = host
                    .store()
                    .bot(&bot_id)
                    .map_err(|error| RpcError::Failed(error.to_string()))?
                    .ok_or_else(|| RpcError::Failed(format!("no such bot: {bot_id}")))?;
                let rows = self.bot_project_rows(&bot).await?;
                RpcReply::value(&serde_json::json!(rows))
            }
            methods::REMOVE_BOT_PROJECT => {
                let bot_id = bot_str(&params, "botId")?;
                self.bot_scope(&bot_id)?;
                let space_id = bot_str(&params, "spaceId")?;
                let host = self.bot_host()?;
                let store = host.store();
                let bot = store
                    .bot(&bot_id)
                    .map_err(|error| RpcError::Failed(error.to_string()))?
                    .ok_or_else(|| {
                        if host.synced_bot(&bot_id).is_some() {
                            RpcError::Failed(format!(
                                "Bot {bot_id} lives on another device and can't be edited here"
                            ))
                        } else {
                            RpcError::Failed(format!("no such bot: {bot_id}"))
                        }
                    })?;
                store
                    .remove_project(&bot_id, &space_id)
                    .map_err(|error| RpcError::Failed(error.to_string()))?;
                host.notify();
                let bot = store
                    .bot(&bot_id)
                    .map_err(|error| RpcError::Failed(error.to_string()))?
                    .unwrap_or(bot);
                let rows = self.bot_project_rows(&bot).await?;
                RpcReply::value(&serde_json::json!(rows))
            }
            methods::CREATE_BOT => {
                let deps = self.bot_deps()?;
                let mut projects: Vec<nia_proto::ProjectBinding> =
                    bot_section(&params, "projects")?.unwrap_or_default();
                self.fill_empty_base_branches(&mut projects).await;
                let new = crate::bot::host::NewBot {
                    name: bot_str(&params, "name")?,
                    soul: params
                        .get("soul")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                    harness: serde_json::from_value(
                        params
                            .get("harness")
                            .cloned()
                            .unwrap_or_else(|| serde_json::json!("claude-code")),
                    )
                    .map_err(|error| RpcError::Failed(format!("harness: {error}")))?,
                    model: params
                        .get("model")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_owned),
                    policy: {
                        let mut policy: nia_proto::BotPolicy =
                            bot_section(&params, "policy")?.unwrap_or_default();
                        if policy.context_rotate_percent == 0 || policy.context_rotate_percent > 100 {
                            return Err(RpcError::Failed(
                                "policy.contextRotatePercent must be between 1 and 100".into(),
                            ));
                        }
                        // 新 Bot 默认就是原生前台：本机检测到 API 配置时直接套用。
                        crate::bot::native::auto_configure_from_local(&deps.bot, &mut policy.runtime);
                        policy
                    },
                    projects,
                };
                let bot = crate::bot::host::create_bot(&deps, new)
                    .map_err(|error| RpcError::Failed(error.to_string()))?;
                deps.bot.notify();
                RpcReply::value(&serde_json::json!(bot))
            }
            methods::UPDATE_BOT => {
                let deps = self.bot_deps()?;
                let bot_id = bot_str(&params, "botId")?;
                self.bot_scope(&bot_id)?;
                let store = deps.bot.store();
                let mut bot = store
                    .bot(&bot_id)
                    .map_err(|error| RpcError::Failed(error.to_string()))?
                    .ok_or_else(|| {
                        if deps.bot.synced_bot(&bot_id).is_some() {
                            RpcError::Failed(format!(
                                "Bot {bot_id} lives on another device and can't be edited here"
                            ))
                        } else {
                            RpcError::Failed(format!("no such bot: {bot_id}"))
                        }
                    })?;
                if let Some(path) = params.get("avatarPath").and_then(serde_json::Value::as_str) {
                    // A picture picked from a local file: shrink it to a
                    // small JPEG data URL that fits one registry op.
                    bot.avatar = Some(
                        crate::bot::host::avatar_data_url(path)
                            .map_err(|error| RpcError::Failed(error.to_string()))?,
                    );
                } else if let Some(avatar) = params.get("avatar") {
                    bot.avatar = match avatar.as_str() {
                        None | Some("") => None,
                        Some(value)
                            if value.starts_with("preset:")
                                || value.starts_with("data:image/") =>
                        {
                            Some(value.to_owned())
                        }
                        Some(_) => {
                            return Err(RpcError::Failed(
                                "avatar must be a preset or an image".into(),
                            ));
                        }
                    };
                }
                if let Some(name) = params.get("name").and_then(serde_json::Value::as_str) {
                    if !name.trim().is_empty() {
                        bot.name = name.trim().to_owned();
                    }
                }
                let old_home = bot.home_config();
                if let Some(mut policy) = bot_section::<nia_proto::BotPolicy>(&params, "policy")? {
                    if policy.context_rotate_percent == 0 || policy.context_rotate_percent > 100 {
                        return Err(RpcError::Failed(
                            "policy.contextRotatePercent must be between 1 and 100".into(),
                        ));
                    }
                    // Older clients send the entire policy without runtime overrides.
                    if params["policy"].get("runtime").is_none() {
                        policy.runtime = bot.policy.runtime.clone();
                    }
                    bot.policy = policy;
                }
                if let Some(mut projects) = bot_section::<Vec<nia_proto::ProjectBinding>>(&params, "projects")? {
                    self.fill_empty_base_branches(&mut projects).await;
                    bot.projects = projects;
                }
                if let Some(paused) = params.get("paused").and_then(serde_json::Value::as_bool) {
                    bot.paused = paused;
                }
                if let Some(harness) = params.get("harness").and_then(serde_json::Value::as_str) {
                    // Which agent it thinks with: the same set the app offers
                    // elsewhere, so a bad name is refused rather than stored.
                    let parsed = nia_proto::HarnessId::from_slug(harness).ok_or_else(|| {
                        RpcError::Failed(format!("no such agent: {harness}"))
                    })?;
                    if parsed != bot.harness {
                        bot.model = None;
                        if params["policy"].get("runtime").is_none() {
                            bot.policy.runtime.reasoning = None;
                        }
                    }
                    bot.harness = parsed;
                }
                if let Some(model) = params.get("model").and_then(serde_json::Value::as_str) {
                    bot.model = if model.trim().is_empty() {
                        None
                    } else {
                        Some(model.trim().to_owned())
                    };
                }
                if let Some(soul) = params.get("soul").and_then(serde_json::Value::as_str) {
                    let files = nia_bot::BotFiles::new(deps.bot.folder(&bot.folder));
                    files
                        .write_soul(soul)
                        .map_err(|error| RpcError::Failed(error.to_string()))?;
                }
                bot.updated_at = chrono::Utc::now();
                store
                    .upsert_bot(&bot)
                    .map_err(|error| RpcError::Failed(error.to_string()))?;
                let home = bot.home_config();
                if home != old_home
                    && let Some(id) = bot.home_chat_id.as_deref()
                {
                    // The composer may have changed the live chat independently.
                    // Only apply the fields that changed in the Bot settings.
                    let mut config = deps
                        .workspace
                        .chat_config(id)
                        .unwrap_or_else(|| old_home.clone());
                    if home.harness != old_home.harness || home.model != old_home.model {
                        config.harness = home.harness;
                        config.model = home.model;
                        config.model_options.clear();
                        config.reasoning = home.reasoning;
                    } else if home.reasoning != old_home.reasoning {
                        config.reasoning = home.reasoning;
                    }
                    if home.sandbox != old_home.sandbox {
                        config.sandbox = home.sandbox;
                    }
                    if home.access != old_home.access {
                        config.access = home.access;
                    }
                    deps.workspace
                        .set_chat_config(id, &config)
                        .map_err(|error| RpcError::Failed(error.to_string()))?;
                }
                deps.bot.notify();
                RpcReply::value(&serde_json::json!(bot))
            }
            methods::DELETE_BOT => {
                let deps = self.bot_deps()?;
                let bot_id = bot_str(&params, "botId")?;
                if deps.bot.synced_bot(&bot_id).is_some() && !deps.bot.owns(&bot_id) {
                    return Err(RpcError::Failed(format!(
                        "Bot {bot_id} lives on another device and can't be deleted here"
                    )));
                }
                crate::bot::host::delete_bot(&deps, &bot_id)
                    .map_err(|error| RpcError::Failed(error.to_string()))?;
                deps.bot.notify();
                RpcReply::value(&serde_json::json!({ "deleted": true }))
            }
            methods::WATCH_TICKETS if wants_changes(&params) => Ok(RpcReply::Stream(
                keyed_changes_stream(self.bot_host()?.watch_tickets(), "id"),
            )),
            methods::WATCH_TICKETS => Ok(RpcReply::Stream(watch_stream(
                self.bot_host()?.watch_tickets(),
            ))),
            methods::WATCH_BOT_INBOX => Ok(RpcReply::Stream(watch_stream(
                self.bot_host()?.watch_inbox(),
            ))),
            methods::LIST_TICKETS => {
                // An agent sees its own Bot's tickets, whichever Bot it
                // asks for; the person sees the one they asked for.
                let own = self.bot_caller_id()?;
                let asked = params
                    .get("botId")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned);
                let bot_id = own.or(asked);
                let tickets = self
                    .bot_host()?
                    .ticket_summaries(bot_id.as_deref())
                    .map_err(|error| RpcError::Failed(error.to_string()))?;
                RpcReply::value(&serde_json::json!(tickets))
            }
            methods::LIST_BOT_INBOX => {
                let items = self
                    .bot_host()?
                    .store()
                    .inbox_items()
                    .map_err(|error| RpcError::Failed(error.to_string()))?;
                RpcReply::value(&serde_json::json!(items))
            }
            methods::WATCH_BOT_TASKS if wants_changes(&params) => Ok(RpcReply::Stream(
                keyed_changes_stream(self.bot_host()?.watch_tasks(), "id"),
            )),
            methods::WATCH_BOT_TASKS => Ok(RpcReply::Stream(watch_stream(
                self.bot_host()?.watch_tasks(),
            ))),
            methods::LIST_BOT_TASKS => {
                let own = self.bot_caller_id()?;
                let asked = params
                    .get("botId")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned);
                let bot_id = own.or(asked);
                let tasks = self
                    .bot_host()?
                    .store()
                    .task_summaries(bot_id.as_deref())
                    .map_err(|error| RpcError::Failed(error.to_string()))?;
                RpcReply::value(&serde_json::json!(tasks))
            }
            methods::GET_BOT_TASK => {
                let task_id = bot_str(&params, "taskId")?;
                let host = self.bot_host()?;
                let store = host.store();
                let task = store
                    .task(&task_id)
                    .map_err(|error| RpcError::Failed(error.to_string()))?
                    .ok_or_else(|| {
                        RpcError::Failed(format!("no such background task: {task_id}"))
                    })?;
                self.bot_scope(&task.bot_id)?;
                RpcReply::value(&serde_json::json!(task))
            }
            methods::CREATE_BOT_TASK => {
                let deps = self.bot_deps()?;
                let bot_id = bot_str(&params, "botId")?;
                self.bot_scope(&bot_id)?;
                let text = |key: &str| {
                    params
                        .get(key)
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or_default()
                        .to_owned()
                };
                let title = text("title");
                let instructions = {
                    let raw = text("instructions");
                    if raw.trim().is_empty() {
                        text("prompt")
                    } else {
                        raw
                    }
                };
                // Like a ticket, only the actual user turn may authorize a
                // background task; the model cannot quote history or a notice.
                let request = if let nia_rpc::Caller::Agent { chat: Some(chat) } =
                    nia_rpc::caller()
                {
                    self.verified_turn(&chat, &text("request"))?.words.clone()
                } else {
                    text("request")
                };
                let project = params
                    .get("project")
                    .and_then(serde_json::Value::as_str)
                    .filter(|value| !value.trim().is_empty());
                let task = crate::bot::tasks::start_task(
                    &deps,
                    &bot_id,
                    &title,
                    &instructions,
                    &request,
                    project,
                )
                .await
                .map_err(|error| RpcError::Failed(error.to_string()))?;
                RpcReply::value(&serde_json::json!(task))
            }
            methods::CANCEL_BOT_TASK => {
                let deps = self.bot_deps()?;
                let task_id = bot_str(&params, "taskId")?;
                let task = deps
                    .bot
                    .store()
                    .task(&task_id)
                    .map_err(|error| RpcError::Failed(error.to_string()))?
                    .ok_or_else(|| {
                        RpcError::Failed(format!("no such background task: {task_id}"))
                    })?;
                self.bot_scope(&task.bot_id)?;
                let task = crate::bot::tasks::cancel_task(&deps, &task_id)
                    .await
                    .map_err(|error| RpcError::Failed(error.to_string()))?;
                RpcReply::value(&serde_json::json!(task))
            }
            methods::BOT_SCHEDULE_CREATE => {
                let deps = self.bot_deps()?;
                let bot_id = bot_str(&params, "botId")?;
                self.bot_scope(&bot_id)?;
                // Only the actual user turn may authorize creating a schedule;
                // a notice, heartbeat or the model's own words never can.
                if let nia_rpc::Caller::Agent { chat: Some(chat) } = nia_rpc::caller() {
                    let quote = params
                        .get("request")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or_default();
                    self.verified_turn(&chat, quote)?;
                }
                let task = crate::bot::scheduled_tools::create(&deps, &bot_id, &params)
                    .map_err(|error| RpcError::Failed(error.to_string()))?;
                RpcReply::value(&crate::bot::scheduled_tools::task_view(&task))
            }
            methods::BOT_SCHEDULE_LIST => {
                let deps = self.bot_deps()?;
                let bot_id = bot_str(&params, "botId")?;
                self.bot_scope(&bot_id)?;
                let tasks = crate::bot::scheduled_tools::list(&deps, &bot_id)
                    .map_err(|error| RpcError::Failed(error.to_string()))?;
                let rows: Vec<serde_json::Value> = tasks
                    .iter()
                    .map(crate::bot::scheduled_tools::task_view)
                    .collect();
                RpcReply::value(&serde_json::json!(rows))
            }
            methods::BOT_SCHEDULE_UPDATE => {
                let deps = self.bot_deps()?;
                let bot_id = bot_str(&params, "botId")?;
                self.bot_scope(&bot_id)?;
                if let nia_rpc::Caller::Agent { chat: Some(chat) } = nia_rpc::caller() {
                    let quote = params
                        .get("request")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or_default();
                    self.verified_turn(&chat, quote)?;
                }
                let task_id = bot_str(&params, "taskId")?;
                let task = crate::bot::scheduled_tools::update(&deps, &bot_id, &task_id, &params)
                    .map_err(|error| RpcError::Failed(error.to_string()))?;
                RpcReply::value(&crate::bot::scheduled_tools::task_view(&task))
            }
            methods::BOT_SCHEDULE_DELETE => {
                let deps = self.bot_deps()?;
                let bot_id = bot_str(&params, "botId")?;
                self.bot_scope(&bot_id)?;
                if let nia_rpc::Caller::Agent { chat: Some(chat) } = nia_rpc::caller() {
                    let quote = params
                        .get("request")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or_default();
                    self.verified_turn(&chat, quote)?;
                }
                let task_id = bot_str(&params, "taskId")?;
                let deleted = crate::bot::scheduled_tools::delete(&deps, &bot_id, &task_id)
                    .map_err(|error| RpcError::Failed(error.to_string()))?;
                RpcReply::value(&serde_json::json!({ "deleted": deleted }))
            }
            methods::BOT_SCHEDULE_RUN => {
                let deps = self.bot_deps()?;
                let bot_id = bot_str(&params, "botId")?;
                self.bot_scope(&bot_id)?;
                if let nia_rpc::Caller::Agent { chat: Some(chat) } = nia_rpc::caller() {
                    let quote = params
                        .get("request")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or_default();
                    self.verified_turn(&chat, quote)?;
                }
                let task_id = bot_str(&params, "taskId")?;
                let run = crate::bot::scheduled_tools::run_now(&deps, &bot_id, &task_id)
                    .await
                    .map_err(|error| RpcError::Failed(error.to_string()))?;
                RpcReply::value(&crate::bot::scheduled_tools::run_view(&run))
            }
            methods::BOT_SCHEDULE_RUNS => {
                let deps = self.bot_deps()?;
                let bot_id = bot_str(&params, "botId")?;
                self.bot_scope(&bot_id)?;
                let task_id = bot_str(&params, "taskId")?;
                let limit = params
                    .get("limit")
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or(20)
                    .min(100) as u32;
                let runs = crate::bot::scheduled_tools::runs(&deps, &bot_id, &task_id, limit)
                    .map_err(|error| RpcError::Failed(error.to_string()))?;
                let rows: Vec<serde_json::Value> = runs
                    .iter()
                    .map(crate::bot::scheduled_tools::run_view)
                    .collect();
                RpcReply::value(&serde_json::json!(rows))
            }
            methods::WATCH_SCHEDULED_TASKS if wants_changes(&params) => Ok(RpcReply::Stream(
                keyed_changes_stream(self.bot_host()?.watch_scheduled_tasks(), "id"),
            )),
            methods::WATCH_SCHEDULED_TASKS => Ok(RpcReply::Stream(watch_stream(
                self.bot_host()?.watch_scheduled_tasks(),
            ))),
            methods::LIST_SCHEDULED_TASKS => {
                let mut tasks = self
                    .bot_host()?
                    .store()
                    .scheduled_tasks()
                    .map_err(|error| RpcError::Failed(error.to_string()))?;
                for task in &mut tasks {
                    crate::bot::scheduled_webhook::decorate_task(task);
                }
                RpcReply::value(&serde_json::json!(tasks))
            }
            methods::GET_SCHEDULED_TASK => {
                let task_id = bot_str(&params, "taskId")?;
                let mut task = self
                    .bot_host()?
                    .store()
                    .scheduled_task(&task_id)
                    .map_err(|error| RpcError::Failed(error.to_string()))?
                    .ok_or_else(|| {
                        RpcError::Failed(format!("no such scheduled task: {task_id}"))
                    })?;
                crate::bot::scheduled_webhook::decorate_task(&mut task);
                RpcReply::value(&serde_json::json!(task))
            }
            methods::CREATE_SCHEDULED_TASK => {
                let deps = self.bot_deps()?;
                let text = |key: &str| {
                    params
                        .get(key)
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or_default()
                        .trim()
                        .to_owned()
                };
                let opt = |key: &str| {
                    params
                        .get(key)
                        .and_then(serde_json::Value::as_str)
                        .map(str::trim)
                        .filter(|value| !value.is_empty())
                        .map(str::to_owned)
                };
                let schedule = scheduled_schedule(&params)?;
                let enabled = params
                    .get("enabled")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(true);
                let thread_mode = scheduled_thread_mode(&params);
                let workspace: nia_proto::bot::ScheduledWorkspace =
                    bot_section(&params, "workspace")?.unwrap_or_default();
                let model: Option<nia_proto::bot::ScheduledModelSelection> =
                    bot_section(&params, "model")?;
                let task = crate::bot::scheduled::create_task(
                    &deps,
                    &nia_bot::NewScheduledTask {
                        name: text("name"),
                        prompt: text("prompt"),
                        project_space_id: opt("projectSpaceId"),
                        project_name: opt("projectName"),
                        project_path: opt("projectPath"),
                        device_id: opt("deviceId"),
                        device_name: opt("deviceName"),
                        thread_mode,
                        workspace,
                        model,
                        schedule,
                        webhook_secret: opt("webhookSecret"),
                        enabled,
                        bot_id: None,
                    },
                )
                .map_err(|error| RpcError::Failed(error.to_string()))?;
                RpcReply::value(&serde_json::json!(task))
            }
            methods::UPDATE_SCHEDULED_TASK => {
                let deps = self.bot_deps()?;
                let task_id = bot_str(&params, "taskId")?;
                let text = |key: &str| {
                    params
                        .get(key)
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or_default()
                        .trim()
                        .to_owned()
                };
                let opt = |key: &str| {
                    params
                        .get(key)
                        .and_then(serde_json::Value::as_str)
                        .map(str::trim)
                        .filter(|value| !value.is_empty())
                        .map(str::to_owned)
                };
                let schedule = scheduled_schedule(&params)?;
                let thread_mode = scheduled_thread_mode(&params);
                let workspace: nia_proto::bot::ScheduledWorkspace =
                    bot_section(&params, "workspace")?.unwrap_or_default();
                let model: Option<nia_proto::bot::ScheduledModelSelection> =
                    bot_section(&params, "model")?;
                let task = crate::bot::scheduled::update_task(
                    &deps,
                    &task_id,
                    &nia_bot::ScheduledTaskPatch {
                        name: text("name"),
                        prompt: text("prompt"),
                        project_space_id: opt("projectSpaceId"),
                        project_name: opt("projectName"),
                        project_path: opt("projectPath"),
                        device_id: opt("deviceId"),
                        device_name: opt("deviceName"),
                        thread_mode,
                        workspace,
                        model,
                        schedule,
                        webhook_secret: opt("webhookSecret"),
                    },
                )
                .map_err(|error| RpcError::Failed(error.to_string()))?;
                RpcReply::value(&serde_json::json!(task))
            }
            methods::DELETE_SCHEDULED_TASK => {
                let deps = self.bot_deps()?;
                let task_id = bot_str(&params, "taskId")?;
                let deleted = crate::bot::scheduled::delete_task(&deps, &task_id)
                    .map_err(|error| RpcError::Failed(error.to_string()))?;
                RpcReply::value(&serde_json::json!({ "deleted": deleted }))
            }
            methods::SET_SCHEDULED_TASK_ENABLED => {
                let deps = self.bot_deps()?;
                let task_id = bot_str(&params, "taskId")?;
                let enabled = params
                    .get("enabled")
                    .and_then(serde_json::Value::as_bool)
                    .ok_or_else(|| RpcError::BadParams("missing enabled".into()))?;
                let task = crate::bot::scheduled::set_enabled(&deps, &task_id, enabled)
                    .map_err(|error| RpcError::Failed(error.to_string()))?;
                RpcReply::value(&serde_json::json!(task))
            }
            methods::RUN_SCHEDULED_TASK => {
                let deps = self.bot_deps()?;
                let task_id = bot_str(&params, "taskId")?;
                let run = crate::bot::scheduled::run_now(&deps, &task_id)
                    .await
                    .map_err(|error| RpcError::Failed(error.to_string()))?;
                RpcReply::value(&serde_json::json!(run))
            }
            methods::LIST_SCHEDULED_TASK_RUNS => {
                let deps = self.bot_deps()?;
                let task_id = params
                    .get("taskId")
                    .and_then(serde_json::Value::as_str)
                    .filter(|value| !value.is_empty());
                let limit = params
                    .get("limit")
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or(50) as u32;
                let runs = crate::bot::scheduled::runs(&deps, task_id, limit)
                    .map_err(|error| RpcError::Failed(error.to_string()))?;
                RpcReply::value(&serde_json::json!(runs))
            }
            methods::CANCEL_SCHEDULED_TASK_RUN => {
                let deps = self.bot_deps()?;
                let run_id = bot_str(&params, "runId")?;
                let run = crate::bot::scheduled::cancel_run(&deps, &run_id)
                    .await
                    .map_err(|error| RpcError::Failed(error.to_string()))?;
                RpcReply::value(&serde_json::json!(run))
            }
            methods::GET_TICKET => {
                let ticket_id = bot_str(&params, "ticketId")?;
                self.bot_scope_for_ticket(&ticket_id)?;
                let deps = self.bot_deps()?;
                let store = deps.bot.store();
                let stored = store
                    .ticket(&ticket_id)
                    .map_err(|error| RpcError::Failed(error.to_string()))?
                    .ok_or_else(|| RpcError::Failed(format!("no such ticket: {ticket_id}")))?;
                let view = crate::bot::binder::ticket_view(&deps, &stored);
                // Compatibility: `Ticket.status` mirrors the derived view so
                // one reply never mixes two states from a concurrent binder
                // write.
                let ticket = view.ticket.clone();
                // A steer/answer already resolves the live worker here.
                // Check the quote in that same round trip and omit the full
                // event history from this short-lived delivery receipt.
                if let Some(quote) = params.get("userQuote").and_then(serde_json::Value::as_str)
                    && let nia_rpc::Caller::Agent { chat: Some(chat) } = nia_rpc::caller()
                {
                    // With a live user turn the quote is verified and the
                    // whole original goes back. A turn without user words
                    // (patrol, worker report, opening notice) has nothing to
                    // verify against: hand back the ticket alone. Steering
                    // then goes ahead with the Bot's own words; answering
                    // still requires a verified quote at the tool layer.
                    if let Some(turn) = self.sessions.bot_turn(&chat) {
                        turn.verify(quote)
                            .map_err(|error| RpcError::Failed(error.into()))?;
                        return RpcReply::value(&serde_json::json!({
                            "ticket": ticket, "view": view, "verifiedRequest": turn.words,
                        }));
                    }
                    return RpcReply::value(&serde_json::json!({ "ticket": ticket, "view": view }));
                }
                let events = store
                    .events(&ticket_id)
                    .map_err(|error| RpcError::Failed(error.to_string()))?;
                let delivery = store
                    .delivery_record(&ticket_id)
                    .map_err(|error| RpcError::Failed(error.to_string()))?;
                let unresolved_action = if view.outcome.is_some() {
                    store.unresolved_outcome_action(&ticket_id)
                        .map_err(|error| RpcError::Failed(error.to_string()))?
                        .map(|(attempt_key, delivered)| serde_json::json!({
                            "attemptKey": attempt_key,
                            "delivered": delivered,
                            "canResolve": !crate::bot::binder::worker_is_active(&deps, &stored)
                                && matches!(store.live_dispatch(&ticket_id), Ok(None)),
                        }))
                } else {
                    None
                };
                let has_unresolved_action = store
                    .unresolved_outcome_action(&ticket_id)
                    .map_err(|error| RpcError::Failed(error.to_string()))?
                    .is_some();
                let manual_confirmation = ticket.completion_policy
                    == nia_proto::bot::TicketCompletionPolicy::VerifiedPullRequest
                    && !ticket.archived
                    && !ticket.status.is_closed()
                    && !has_unresolved_action
                    && !crate::bot::binder::worker_is_active(&deps, &stored)
                    && matches!(store.live_dispatch(&ticket_id), Ok(None));
                RpcReply::value(&serde_json::json!({
                    "ticket": ticket,
                    "view": view,
                    "events": events,
                    "delivery": delivery,
                    "unresolvedAction": unresolved_action,
                    "manualConfirmation": manual_confirmation,
                }))
            }
            methods::CREATE_TICKET => {
                let deps = self.bot_deps()?;
                let store = deps.bot.store();
                let bot_id = bot_str(&params, "botId")?;
                self.bot_scope(&bot_id)?;
                let bot = store
                    .bot(&bot_id)
                    .map_err(|error| RpcError::Failed(error.to_string()))?
                    .ok_or_else(|| RpcError::Failed(format!("no such bot: {bot_id}")))?;
                // Only the actual user input delivered to the current home turn
                // is a dispatch source. The model cannot mint an event id or
                // quote an older message, injected history or a worker report.
                let text = |key: &str| {
                    params
                        .get(key)
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or_default()
                        .to_owned()
                };
                let home_turn =
                    if let nia_rpc::Caller::Agent { chat: Some(chat) } = nia_rpc::caller() {
                        // Only the actual user turn may authorize opening a
                        // ticket. Its `request` is an optional locator or the
                        // Bot's restatement: it is not checked against the
                        // turn's words, so short follow-ups and paraphrases
                        // both work; the ticket records provenance itself.
                        let turn = self.sessions.bot_turn(&chat).ok_or_else(|| {
                            RpcError::Failed(
                                "本轮没有用户原话。自动通知和历史消息不能授权操作，请等待用户明确指派。".into(),
                            )
                        })?;
                        let requested = params
                            .get("request")
                            .and_then(serde_json::Value::as_str)
                            .map(str::trim)
                            .filter(|request| !request.is_empty());
                        let quote = requested
                            .unwrap_or_else(|| turn.words.trim())
                            .to_string();
                        let request_text = requested
                            .map(|request| crate::doc_host::carry_turn_attachments(request, &turn.words))
                            .unwrap_or_else(|| turn.words.clone());
                        let request_id = store
                            .request_for_message(&chat, &turn.message_id)
                            .ok()
                            .flatten()
                            .map(|request| request.id);
                        // A retry of the same quote and ask owes the original
                        // receipt even when the repo went away or the model
                        // supplied a different project. Another quote or
                        // another ask from the same message opens its own.
                        let intent = nia_bot::ticket_intent(
                            &text("title"),
                            &text("brief"),
                            &text("doneMeans"),
                        );
                        if let Some(ticket) = store
                            .ticket_for_turn(
                                &bot.id,
                                &turn.source,
                                &turn.message_id,
                                &quote,
                                &intent,
                            )
                            .map_err(|error| RpcError::Failed(error.to_string()))?
                        {
                            let mut reply = serde_json::json!(ticket);
                            turn.log_receipt(&chat, &ticket.id, true);
                            reply["reused"] = true.into();
                            return RpcReply::value(&reply);
                        }
                        Some((chat, turn, quote, request_text, request_id))
                    } else {
                        None
                    };
                // Resolve the target before any git calls. A device may have
                // hundreds of unrelated repositories or offline mounts.
                let pool = self.bot_project_pool(&bot)?;
                let named = params
                    .get("project")
                    .and_then(serde_json::Value::as_str)
                    .or_else(|| params.get("alias").and_then(serde_json::Value::as_str));
                let mut project = pick_project(
                    &pool,
                    params.get("spaceId").and_then(serde_json::Value::as_str),
                    named,
                )?;
                self.fill_empty_base_branches(std::slice::from_mut(&mut project))
                    .await;
                if project.checkout == nia_proto::bot::CheckoutMode::Worktree {
                    let spaces = self
                        .workspace
                        .read_spaces()
                        .map_err(|error| RpcError::Failed(error.to_string()))?;
                    let path = spaces
                        .iter()
                        .find(|space| space.id == project.space_id)
                        .map(|space| space.path.clone())
                        .unwrap_or_default();
                    if let Some(problem) = self
                        .repos
                        .base_branch_problem(
                            std::path::Path::new(&path),
                            &project.alias,
                            &project.base_branch,
                        )
                        .await
                    {
                        return Err(RpcError::Failed(problem));
                    }
                }
                let completion_policy = match params
                    .get("completionPolicy")
                    .and_then(serde_json::Value::as_str)
                {
                    Some(raw) => nia_proto::bot::TicketCompletionPolicy::from_str_lossy(raw)
                        .ok_or_else(|| {
                            RpcError::Failed(format!("unknown completion policy: {raw}"))
                        })?,
                    None => nia_proto::bot::TicketCompletionPolicy::default(),
                };
                let new = nia_bot::NewTicket {
                    bot_id: bot.id.clone(),
                    title: text("title"),
                    branch_slug: text("branchSlug"),
                    brief: text("brief"),
                    done_means: text("doneMeans"),
                    request: text("request"),
                    project,
                    requester: params
                        .get("requester")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_owned),
                    completion_policy,
                };
                let receipt = if let Some((chat, turn, quote, request_text, request_id)) = home_turn {
                    // The branch check yielded. A new message, cancellation
                    // or Done while it ran invalidates this authorization.
                    if !deps
                        .sessions
                        .bot_turn(&chat)
                        .is_some_and(|live| std::sync::Arc::ptr_eq(&live, &turn))
                    {
                        return Err(RpcError::Failed(
                            "消息已经切换，请按最新用户要求重新判断。".into(),
                        ));
                    }
                    let actor = crate::bot::service::ServiceActor::bot(
                        turn.source.clone(),
                        turn.message_id.clone(),
                        turn.words.clone(),
                    );
                    let params = crate::bot::service::CreateTicketParams {
                        title: new.title,
                        request: request_text,
                        quote: Some(quote),
                        branch_slug: new.branch_slug,
                        brief: new.brief,
                        done_means: new.done_means,
                        project: Some(new.project),
                        project_wanted: None,
                        completion_policy: new.completion_policy,
                        requester: "home".into(),
                        event_id: None,
                        request_id,
                    };
                    let receipt = crate::bot::service::create_ticket(&deps, &bot, &actor, params)
                        .map_err(RpcError::Failed)?;
                    turn.log_receipt(&chat, &receipt.ticket.id, receipt.reused);
                    receipt
                } else {
                    // Preserve manual and external event idempotency.
                    let event_id = params
                        .get("eventId")
                        .and_then(serde_json::Value::as_str)
                        .filter(|id| !id.trim().is_empty())
                        .map(str::to_owned)
                        .unwrap_or_else(|| crate::bot::lease::new_event_id("ev"));
                    let actor = crate::bot::service::ServiceActor::owner();
                    let params = crate::bot::service::CreateTicketParams {
                        title: new.title,
                        request: new.request,
                        quote: None,
                        branch_slug: new.branch_slug,
                        brief: new.brief,
                        done_means: new.done_means,
                        project: Some(new.project),
                        project_wanted: None,
                        completion_policy: new.completion_policy,
                        requester: new.requester.unwrap_or_else(|| "owner".into()),
                        event_id: Some(event_id),
                        request_id: None,
                    };
                    crate::bot::service::create_ticket(&deps, &bot, &actor, params)
                        .map_err(RpcError::Failed)?
                };
                let ticket = receipt.ticket;
                let reused = receipt.reused;
                let mut reply = serde_json::json!(ticket);
                if matches!(nia_rpc::caller(), nia_rpc::Caller::Agent { .. }) {
                    reply["reused"] = reused.into();
                }
                RpcReply::value(&reply)
            }
            methods::BOT_REQUEST_GET | methods::BOT_REQUEST_PLAN | methods::BOT_REQUEST_MATERIALIZE => {
                let nia_rpc::Caller::Agent { chat: Some(chat) } = nia_rpc::caller() else {
                    return Err(RpcError::Failed(
                        "Bot request tools are only available to a Bot's own agent".into(),
                    ));
                };
                let deps = self.bot_deps()?;
                let bot = deps
                    .bot
                    .store()
                    .bot_for_chat(&chat)
                    .map_err(|error| RpcError::Failed(error.to_string()))?
                    .ok_or_else(|| RpcError::Failed("this chat is not a Bot chat".into()))?;
                let turn = self.sessions.bot_turn(&chat).ok_or_else(|| {
                    RpcError::Failed("本轮没有用户原话，不能读取或规划请求。".into())
                })?;
                if method == methods::BOT_REQUEST_GET {
                    let view = crate::bot::intake::get(
                        &deps, &bot, &chat, &turn.message_id,
                    ).map_err(RpcError::Failed)?;
                    return RpcReply::value(&serde_json::to_value(view)
                        .map_err(|error| RpcError::Failed(error.to_string()))?);
                }
                if method == methods::BOT_REQUEST_PLAN {
                    let request_id = bot_str(&params, "requestId")?;
                    let proposals: Vec<nia_bot::intake::Proposal> = serde_json::from_value(
                        params.get("items").cloned().unwrap_or(serde_json::Value::Null),
                    )
                    .map_err(|error| RpcError::Failed(format!("items: {error}")))?;
                    let view = crate::bot::intake::plan(
                        &deps, &bot, &chat, &turn.message_id, &request_id, &proposals,
                    )
                    .map_err(RpcError::Failed)?;
                    return RpcReply::value(&serde_json::to_value(view)
                        .map_err(|error| RpcError::Failed(error.to_string()))?);
                }
                let request_id = bot_str(&params, "requestId")?;
                let item_id = bot_str(&params, "itemId")?;
                let (ticket, reused) = crate::bot::intake::materialize(
                    &deps, &bot, &chat, &turn.message_id, &request_id, &item_id,
                )
                .map_err(RpcError::Failed)?;
                let mut reply = serde_json::json!(ticket);
                reply["reused"] = reused.into();
                RpcReply::value(&reply)
            }
            methods::UPDATE_TICKET => {
                let deps = self.bot_deps()?;
                let store = deps.bot.store();
                let ticket_id = bot_str(&params, "ticketId")?;
                self.bot_scope_for_ticket(&ticket_id)?;
                let requested_status = params.get("status").and_then(serde_json::Value::as_str);
                let quote = params
                    .get("request")
                    .and_then(serde_json::Value::as_str)
                    .map(str::trim)
                    .filter(|quote| !quote.is_empty());
                // Moving a ticket and recording its result are the Bot's
                // own call, so a turn without user words (patrol, worker
                // report, opening notice) no longer blocks them. When the
                // Bot does pass the user's words in `request`, they still
                // have to be verbatim from this turn. Cancelling carries
                // the person's intent, so it keeps requiring the complete
                // original user message of this turn; closing a verified
                // ticket by hand requires the same complete message.
                let caller = nia_rpc::caller();
                let agent_chat: Option<String> = match &caller {
                    nia_rpc::Caller::Agent { chat } => chat.clone(),
                    _ => None,
                };
                let turn = match agent_chat.as_deref() {
                    Some(chat) => {
                        let turn = self.sessions.bot_turn(chat);
                        if requested_status == Some("cancelled") {
                            let turn = turn.as_ref().ok_or_else(|| {
                                RpcError::Failed("本轮没有用户原话，不能取消 Issue。".into())
                            })?;
                            if quote != Some(turn.words.as_str()) {
                                return Err(RpcError::Failed(
                                    "取消 Issue 需要本轮用户完整原话，请勿截取片段。".into(),
                                ));
                            }
                        } else if let (Some(quote), Some(turn)) = (quote, turn.as_ref()) {
                            turn.verify(quote)
                                .map_err(|error| RpcError::Failed(error.into()))?;
                        }
                        turn
                    }
                    None => None,
                };
                let mut ticket = store
                    .ticket(&ticket_id)
                    .map_err(|error| RpcError::Failed(error.to_string()))?
                    .ok_or_else(|| RpcError::Failed(format!("no such ticket: {ticket_id}")))?;
                if let Some(version) = params.get("version").and_then(serde_json::Value::as_i64)
                    && ticket.updated_at.timestamp() != version
                {
                    return Err(RpcError::Failed("ticket action is stale; refresh the current ticket first".into()));
                }
                if ticket.completion_policy == nia_proto::bot::TicketCompletionPolicy::VerifiedPullRequest {
                    if requested_status == Some("cancelled") {
                        let cancelled = crate::bot::service::cancel_current_ticket(
                            &deps, &ticket, "bot",
                        ).map_err(|error| RpcError::Failed(error.to_string()))?;
                        if let Some(chat) = cancelled.worker_chat_id.as_deref() {
                            let _ = deps.sessions.interrupt(chat).await;
                        }
                        deps.bot.notify();
                        return RpcReply::value(&cancelled);
                    }
                    if requested_status == Some("done") {
                        // 人工收口：仅在带回本轮完整用户原话（或本机主人直接操作）
                        // 且 worker 已停止时允许，结果由引擎合并现有 PR 证据并标记为
                        // manualConfirmation，不会当作 CI 通过或已合并。
                        let instruction = match &caller {
                            nia_rpc::Caller::Agent { .. } => {
                                let turn = turn.as_ref().ok_or_else(|| {
                                    RpcError::Failed(
                                        "核验型工单人工完成需要本轮用户明确指示；请引用本轮完整原话，没有用户原话时只能取消或联系原 worker。"
                                            .into(),
                                    )
                                })?;
                                if quote != Some(turn.words.as_str()) {
                                    return Err(RpcError::Failed(
                                        "核验型工单人工完成需要本轮用户完整原话，请勿截取片段。".into(),
                                    ));
                                }
                                turn.words.clone()
                            }
                            nia_rpc::Caller::Local => quote
                                .map(str::to_string)
                                .unwrap_or_else(|| "用户手动确认完成".to_string()),
                            _ => {
                                return Err(RpcError::Failed(
                                    "核验型工单人工完成需要本机用户或 Bot 在本轮用户原话下操作。".into(),
                                ));
                            }
                        };
                        let provided: Option<nia_proto::bot::TicketResult> =
                            bot_section(&params, "result")?;
                        let completed = crate::bot::service::complete_verified_manually(
                            &deps,
                            &ticket,
                            provided.as_ref(),
                            &instruction,
                        )
                        .map_err(RpcError::Failed)?;
                        return RpcReply::value(&serde_json::json!(completed));
                    }
                    if requested_status.is_some() || params.get("result").is_some_and(|value| !value.is_null())
                        || ticket.status != nia_proto::bot::TicketStatus::Todo
                    {
                        return Err(RpcError::Failed("Verified delivery owns the result and status; use Retry or Cancel".into()));
                    }
                }
                if let Some(raw_status) = params.get("status").and_then(serde_json::Value::as_str) {
                    use nia_bot::projection::TicketProjection;
                    use nia_proto::bot::{ControlStage, TicketStatus};
                    let status = TicketStatus::from_str_lossy(raw_status)
                        .ok_or_else(|| RpcError::Failed(format!("unknown status: {raw_status}")))?;
                    let result: Option<nia_proto::bot::TicketResult> =
                        bot_section(&params, "result")?;
                    // `UpdateTicket` is the Bot/agent mutation path even when
                    // an in-process client invokes it; the completion policy
                    // still decides whether the bot may close the ticket.
                    let actor = "bot";
                    match status {
                        TicketStatus::Running | TicketStatus::Waiting => {
                            return Err(RpcError::Failed(
                                "running/waiting 由工单投影（会话与交付证据）决定，不能手动设置；等待请通过 worker 会话的输入/审批事件表达。"
                                    .into(),
                            ));
                        }
                        TicketStatus::Done => {
                            if crate::bot::binder::worker_is_active(&deps, &ticket) {
                                return Err(RpcError::Failed(
                                    "worker 仍在执行，不能直接把工单标为 done；等本轮结算或先停止 worker。"
                                        .into(),
                                ));
                            }
                            ticket = match result {
                                // Closing as done can carry the result in the
                                // same call; the store writes both atomically.
                                Some(result) => store
                                    .complete_ticket(&ticket_id, &result, actor)
                                    .map_err(|error| RpcError::Failed(error.to_string()))?,
                                None => {
                                    let projection = TicketProjection {
                                        status: TicketStatus::Done,
                                        control_stage: ControlStage::Closed,
                                        need: None,
                                        paused: false,
                                        review_pending: false,
                                    };
                                    store
                                        .apply_current_projection(
                                            &ticket,
                                            &projection,
                                            None,
                                            actor,
                                            "update-ticket",
                                        )
                                        .map_err(|error| RpcError::Failed(error.to_string()))?
                                }
                            };
                        }
                        TicketStatus::Cancelled => {
                            if let Some(chat) = ticket
                                .worker_chat_id
                                .as_deref()
                                .map(str::trim)
                                .filter(|chat| !chat.is_empty())
                            {
                                let _ = deps.sessions.interrupt(chat).await;
                            }
                            let projection = TicketProjection {
                                status: TicketStatus::Cancelled,
                                control_stage: ControlStage::Closed,
                                need: None,
                                paused: false,
                                review_pending: false,
                            };
                            ticket = store
                                .apply_current_projection(
                                    &ticket,
                                    &projection,
                                    None,
                                    actor,
                                    "update-ticket",
                                )
                                .map_err(|error| RpcError::Failed(error.to_string()))?;
                        }
                        TicketStatus::Todo => {
                            if ticket.status.is_closed() {
                                return Err(RpcError::Failed(
                                    "closed tickets stay closed; open a new ticket".into(),
                                ));
                            }
                            if crate::bot::binder::worker_is_active(&deps, &ticket) {
                                return Err(RpcError::Failed(
                                    "worker 仍在执行；先停止 worker 再重置为 todo".into(),
                                ));
                            }
                            let projection = TicketProjection {
                                status: TicketStatus::Todo,
                                control_stage: ControlStage::Queued,
                                need: None,
                                paused: false,
                                review_pending: false,
                            };
                            ticket = store
                                .apply_current_projection(
                                    &ticket,
                                    &projection,
                                    None,
                                    actor,
                                    "update-ticket",
                                )
                                .map_err(|error| RpcError::Failed(error.to_string()))?;
                        }
                    }
                } else if let Some(result) = bot_section::<nia_proto::bot::TicketResult>(&params, "result")? {
                    ticket = store
                        .record_result(&ticket_id, &result, "bot")
                        .map_err(|error| RpcError::Failed(error.to_string()))?;
                }
                let title = params.get("title").and_then(serde_json::Value::as_str);
                let brief = params.get("brief").and_then(serde_json::Value::as_str);
                let done_means = params.get("doneMeans").and_then(serde_json::Value::as_str);
                if title.is_some() || brief.is_some() || done_means.is_some() {
                    ticket = store
                        .update_ticket_text(&ticket_id, title, brief, done_means)
                        .map_err(|error| RpcError::Failed(error.to_string()))?;
                }
                if requested_status == Some("running") {
                    // Reopening a finished ticket or resuming a waiting one:
                    // its worker chat is idle, so take a lease and watch it
                    // again; the Bot's next steer lands on this watcher.
                    if let Some(chat_id) = ticket
                        .worker_chat_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|chat_id| !chat_id.is_empty())
                    {
                        let baseline = deps.sessions.journal_seq(chat_id);
                        let _ = crate::bot::dispatch::resume_watching(&deps, &ticket_id, baseline);
                        if let Ok(Some(fresh)) = store.ticket(&ticket_id) {
                            ticket = fresh;
                        }
                    }
                }
                if requested_status == Some("todo") {
                    // Reopened back into the queue: let the supervisor's
                    // scheduler claim and dispatch it again.
                    let deps_for_tick = deps.clone();
                    tokio::spawn(async move {
                        crate::bot::scheduler::dispatch_queued(&deps_for_tick).await;
                    });
                }
                deps.bot.notify();
                RpcReply::value(&serde_json::json!(ticket))
            }
            methods::BOT_ASK_QUESTION => {
                let deps = self.bot_deps()?;
                let bot_id = bot_str(&params, "botId")?;
                self.bot_scope(&bot_id)?;
                if let nia_rpc::Caller::Agent { chat } = nia_rpc::caller()
                    && chat.as_deref()
                        == deps
                            .bot
                            .store()
                            .heartbeat_session_for_bot(&bot_id)
                            .map_err(|error| RpcError::Failed(error.to_string()))?
                            .as_deref()
                {
                    return Err(RpcError::Failed(
                        "心跳巡检不能向用户提问：只汇总进展与建议，需要决定的事项写进建议里。".into(),
                    ));
                }
                let bot = deps
                    .bot
                    .store()
                    .bot(&bot_id)
                    .map_err(|error| RpcError::Failed(error.to_string()))?
                    .ok_or_else(|| RpcError::Failed(format!("no such bot: {bot_id}")))?;
                let chat_id = bot
                    .home_chat_id
                    .clone()
                    .filter(|id| !id.trim().is_empty())
                    .ok_or_else(|| RpcError::Failed("这个 Bot 还没有主会话。".to_string()))?;
                let question =
                    crate::bot::question::from_tool_args(&params).map_err(RpcError::Failed)?;
                let request_id = crate::new_id();
                deps.doc_host
                    .append_bot_question(&chat_id, &request_id, question.clone())
                    .await
                    .map_err(|error| RpcError::Failed(format!("无法把提问写入会话：{error}")))?;
                RpcReply::value(&serde_json::json!({
                    "shown": true,
                    "requestId": request_id,
                    "status": "waiting_for_user",
                    "options": question.options,
                    "note": "提问已显示在会话的问题浮层里。用户点选或键入后，回答会作为用户的新消息继续这个对话；不要自己替用户回答，也不要在用户回答前把问题当成已同意或重复提问。"
                }))
            }
            methods::HEARTBEAT_SUBMIT => {
                let deps = self.bot_deps()?;
                let bot_id = bot_str(&params, "botId")?;
                self.bot_scope(&bot_id)?;
                if let nia_rpc::Caller::Agent { chat } = nia_rpc::caller()
                    && chat.as_deref() != deps.bot.store()
                        .heartbeat_session_for_bot(&bot_id)
                        .map_err(|error| RpcError::Failed(error.to_string()))?
                        .as_deref()
                {
                    return Err(RpcError::Failed("只有独立心跳会话可提交心跳结果。".into()));
                }
                let mut raw = serde_json::Map::new();
                if let Some(result) = params.get("result") {
                    if !result.is_object() {
                        return Err(RpcError::Failed("result must be an object".into()));
                    }
                    raw = result.as_object().cloned().unwrap_or_default();
                } else {
                    for key in ["silent", "summary", "suggestions"] {
                        if let Some(value) = params.get(key) {
                            raw.insert(key.to_string(), value.clone());
                        }
                    }
                }
                let result: nia_proto::bot::HeartbeatResult =
                    serde_json::from_value(serde_json::Value::Object(raw))
                        .map_err(|error| RpcError::Failed(format!("invalid heartbeat result: {error}")))?;
                let tokens = params
                    .get("tokens")
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or(0)
                    .min(u64::from(u32::MAX)) as u32;
                let reply = crate::bot::heartbeat::submit(&deps, &bot_id, result, tokens)
                    .map_err(|error| RpcError::Failed(error.to_string()))?;
                RpcReply::value(&reply)
            }
            methods::TRIGGER_BOT_HEARTBEAT => {
                let deps = self.bot_deps()?;
                let bot_id = bot_str(&params, "botId")?;
                self.bot_scope(&bot_id)?;
                let queued = crate::bot::heartbeat::trigger_manual(&deps, &bot_id)
                    .await
                    .map_err(|error| RpcError::Failed(error.to_string()))?;
                RpcReply::value(&serde_json::json!({ "queued": queued }))
            }
            methods::BOT_MEMORY_REMEMBER => {
                let deps = self.bot_deps()?;
                let bot_id = bot_str(&params, "botId")?;
                self.bot_scope(&bot_id)?;
                let bot = deps
                    .bot
                    .store()
                    .bot(&bot_id)
                    .map_err(|error| RpcError::Failed(error.to_string()))?
                    .ok_or_else(|| RpcError::Failed(format!("no such bot: {bot_id}")))?;
                let text = bot_str(&params, "text")?;
                let kind = crate::bot::service::parse_kind(
                    params.get("kind").and_then(serde_json::Value::as_str),
                )
                .map_err(RpcError::Failed)?;
                let scope = params
                    .get("scope")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string);
                let pinned = params
                    .get("pinned")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false);
                let actor = crate::bot::service::ServiceActor::owner();
                let result = crate::bot::service::remember(
                    &deps,
                    &bot,
                    &actor,
                    crate::bot::memory::RememberParams {
                        text,
                        topic: params
                            .get("topic")
                            .and_then(serde_json::Value::as_str)
                            .map(str::to_string),
                        kind,
                        scope,
                        pinned,
                        evidence: Vec::new(),
                        by: params
                            .get("by")
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or("owner")
                            .to_string(),
                        source: params
                            .get("source")
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or("owner")
                            .to_string(),
                        confidence: None,
                        source_ticket: None,
                    },
                )
                .map_err(RpcError::Failed)?;
                RpcReply::value(&serde_json::json!({
                    "stored": result.stored,
                    "id": result.id,
                    "kind": result.kind,
                    "scope": result.scope
                }))
            }
            methods::BOT_RULE_REMEMBER => {
                let deps = self.bot_deps()?;
                let bot_id = bot_str(&params, "botId")?;
                self.bot_scope(&bot_id)?;
                let bot = deps
                    .bot
                    .store()
                    .bot(&bot_id)
                    .map_err(|error| RpcError::Failed(error.to_string()))?
                    .ok_or_else(|| RpcError::Failed(format!("no such bot: {bot_id}")))?;
                let text = bot_str(&params, "text")?;
                let section = params
                    .get("section")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("do");
                let files = nia_bot::BotFiles::new(deps.bot.folder(&bot.folder));
                let stored = files
                    .remember_rule(section, &text)
                    .map_err(|error| RpcError::Failed(error.to_string()))?;
                if stored {
                    files.append_history(&nia_bot::HistoryEntry {
                        at: chrono::Utc::now(),
                        by: "tool".into(),
                        op: "rule".into(),
                        line: text.trim().to_string(),
                        topic: None,
                    });
                }
                RpcReply::value(&serde_json::json!({ "stored": stored, "section": section }))
            }
            methods::UPSERT_BOT_CHANNEL => {
                let deps = self.bot_deps()?;
                crate::bot::feishu::spawn_lark_cli_install();
                let bot_id = bot_str(&params, "botId")?;
                self.bot_scope(&bot_id)?;
                let mut binding: nia_bot::ChannelBinding = serde_json::from_value(params.clone())
                    .map_err(|error| RpcError::Failed(format!("invalid channel binding: {error}")))?;
                if binding.bot_id != bot_id {
                    return Err(RpcError::Failed("channel binding botId mismatch".into()));
                }
                let bot = deps.bot.store().bot(&bot_id)
                    .map_err(|error| RpcError::Failed(error.to_string()))?
                    .ok_or_else(|| RpcError::Failed(format!("no such bot: {bot_id}")))?;
                if let Some(previous) = deps.bot.store().channel_binding(&binding.id)
                    .map_err(|error| RpcError::Failed(error.to_string()))?
                {
                    if binding.app_id.is_none() { binding.app_id = previous.app_id; }
                    if binding.app_secret.is_none() { binding.app_secret = previous.app_secret; }
                }
                binding.app_id = binding.app_id.take().and_then(|value| {
                    let value = value.trim().to_owned();
                    (!value.is_empty()).then_some(value)
                });
                binding.app_secret = binding.app_secret.take().and_then(|value| {
                    let value = value.trim().to_owned();
                    (!value.is_empty()).then_some(value)
                });
                binding.credentials_configured = binding.app_secret.as_deref().is_some_and(|secret| !secret.is_empty());
                if let (Some(app_id), Some(app_secret)) = (binding.app_id.as_deref(), binding.app_secret.as_deref()) {
                    crate::bot::feishu::configure_lark_cli(app_id, app_secret).await
                        .map_err(|error| RpcError::Failed(error.to_string()))?;
                }
                // 默认项目是给主会话的提示，可以指向 Bot 能选定的任意项目：
                // 已绑定的旧项目，或本机工作区里可见的 space（与 ListBotProjects
                // 和建 Issue 时 pick_project 用的是同一个池子）。
                binding.default_project = binding.default_project.take().and_then(|value| {
                    let value = value.trim().to_owned();
                    (!value.is_empty()).then_some(value)
                });
                if let Some(project) = binding.default_project.as_deref() {
                    let pool = self.bot_project_pool(&bot)?;
                    if !pool.iter().any(|candidate| candidate.alias == project || candidate.space_id == project) {
                        return Err(RpcError::Failed(format!("binding defaultProject {project} is outside the Bot project allow-list")));
                    }
                }
                binding.default_branch = binding.default_branch.take().and_then(|value| {
                    let value = value.trim().to_owned();
                    (!value.is_empty()).then_some(value)
                });
                deps.bot.store().upsert_channel_binding(&binding)
                    .map_err(|error| RpcError::Failed(error.to_string()))?;
                if let Err(error) = crate::bot::channel::ensure_channel_session(&deps, &bot) {
                    tracing::warn!(target: "nia::bot", bot = %bot.id, %error, "Channel session unavailable");
                }
                if let Err(error) = deps.channels.start_binding(binding.clone()).await {
                    tracing::warn!(target: "nia::bot", binding = %binding.id, %error, "channel startup failed");
                }
                RpcReply::value(&serde_json::json!({ "ok": true, "binding": binding }))
            }
            methods::LIST_BOT_CHANNELS => {
                let deps = self.bot_deps()?;
                crate::bot::feishu::spawn_lark_cli_install();
                let bot_id = bot_str(&params, "botId")?;
                self.bot_scope(&bot_id)?;
                let store = deps.bot.store();
                let bindings = store.channel_bindings(&bot_id)
                    .map_err(|error| RpcError::Failed(error.to_string()))?;
                let mut rows = serde_json::to_value(&bindings)
                    .map_err(|error| RpcError::Failed(error.to_string()))?;
                if let Some(rows) = rows.as_array_mut() {
                    for (row, binding) in rows.iter_mut().zip(&bindings) {
                        if let Some(health) = store.channel_delivery_health(&binding.id)
                            .map_err(|error| RpcError::Failed(error.to_string()))?
                        {
                            row["deliveryHealth"] = serde_json::json!({
                                "state": health.state, "updatedAt": health.updated_at,
                            });
                        }
                    }
                }
                RpcReply::value(&rows)
            }
            methods::TEST_BOT_CHANNEL => {
                let deps = self.bot_deps()?;
                crate::bot::feishu::spawn_lark_cli_install();
                let bot_id = bot_str(&params, "botId")?;
                self.bot_scope(&bot_id)?;
                let channel = match params.get("channel").and_then(serde_json::Value::as_str) {
                    Some("feishu") => nia_bot::ChannelKind::Feishu,
                    _ => return Err(RpcError::Failed("unsupported channel".into())),
                };
                let stored_credentials = params.get("bindingId").and_then(serde_json::Value::as_str)
                    .and_then(|binding_id| deps.bot.store().channel_binding(binding_id).ok().flatten())
                    .and_then(|binding| Some((binding.app_id?, binding.app_secret?)));
                if channel == nia_bot::ChannelKind::Feishu
                    && (params.get("appId").is_some() || params.get("appSecret").is_some() || stored_credentials.is_some())
                {
                    let app_id = params.get("appId").and_then(serde_json::Value::as_str)
                        .or_else(|| stored_credentials.as_ref().map(|credentials| credentials.0.as_str())).unwrap_or_default().trim();
                    let app_secret = params.get("appSecret").and_then(serde_json::Value::as_str)
                        .or_else(|| stored_credentials.as_ref().map(|credentials| credentials.1.as_str())).unwrap_or_default().trim();
                    if app_id.is_empty() || app_secret.is_empty() {
                        return Err(RpcError::Failed("app id and app secret are required".into()));
                    }
                    crate::bot::feishu::configure_lark_cli(app_id, app_secret).await
                        .map_err(|error| RpcError::Failed(error.to_string()))?;
                    crate::bot::feishu::probe_lark_cli().await
                        .map_err(|error| RpcError::Failed(error.to_string()))?;
                } else {
                    crate::bot::feishu::probe_lark_cli().await
                        .map_err(|error| RpcError::Failed(error.to_string()))?;
                }
                RpcReply::value(&serde_json::json!({ "ok": true, "channel": channel }))
            }
            methods::GET_LARK_CLI_STATUS => {
                RpcReply::value(&crate::bot::feishu::lark_cli_status())
            }
            methods::DELETE_BOT_CHANNEL => {
                let deps = self.bot_deps()?;
                let bot_id = bot_str(&params, "botId")?;
                self.bot_scope(&bot_id)?;
                let binding_id = bot_str(&params, "bindingId")?;
                if !deps.bot.store().binding_belongs_to_bot(&binding_id, &bot_id)
                    .map_err(|error| RpcError::Failed(error.to_string()))? {
                    return Err(RpcError::Failed("channel binding does not belong to Bot".into()));
                }
                let previous = deps.bot.store().channel_binding(&binding_id)
                    .map_err(|error| RpcError::Failed(error.to_string()))?;
                let deleted = deps.bot.store().delete_channel_binding(&binding_id, &bot_id)
                    .map_err(|error| RpcError::Failed(error.to_string()))?;
                if let Some(binding) = previous {
                    if let Err(error) = deps.channels.stop_binding(&binding).await {
                        tracing::debug!(target: "nia::bot", binding = %binding.id, %error, "channel stop failed");
                    }
                }
                RpcReply::value(&serde_json::json!({ "deleted": deleted }))
            }
            methods::SET_BOT_CHANNEL_ENABLED => {
                let deps = self.bot_deps()?;
                let bot_id = bot_str(&params, "botId")?;
                self.bot_scope(&bot_id)?;
                let binding_id = bot_str(&params, "bindingId")?;
                if !deps.bot.store().binding_belongs_to_bot(&binding_id, &bot_id)
                    .map_err(|error| RpcError::Failed(error.to_string()))? {
                    return Err(RpcError::Failed("channel binding does not belong to Bot".into()));
                }
                let enabled = params.get("enabled").and_then(serde_json::Value::as_bool)
                    .ok_or_else(|| RpcError::Failed("enabled boolean is required".into()))?;
                let updated = deps.bot.store().set_channel_binding_enabled(&binding_id, enabled)
                    .map_err(|error| RpcError::Failed(error.to_string()))?;
                if let Some(binding) = deps.bot.store().channel_binding(&binding_id)
                    .map_err(|error| RpcError::Failed(error.to_string()))? {
                    if enabled {
                        crate::bot::feishu::spawn_lark_cli_install();
                        if let Err(error) = deps.channels.start_binding(binding.clone()).await {
                            tracing::warn!(target: "nia::bot", binding = %binding.id, %error, "channel start failed");
                        }
                    } else if let Err(error) = deps.channels.stop_binding(&binding).await {
                        tracing::debug!(target: "nia::bot", binding = %binding.id, %error, "channel stop failed");
                    }
                }
                RpcReply::value(&serde_json::json!({ "enabled": enabled, "updated": updated }))
            }
            methods::DISMISS_BOT_CHANNEL_HEALTH => {
                let deps = self.bot_deps()?;
                let bot_id = bot_str(&params, "botId")?;
                self.bot_scope(&bot_id)?;
                let binding_id = bot_str(&params, "bindingId")?;
                if !deps.bot.store().binding_belongs_to_bot(&binding_id, &bot_id)
                    .map_err(|error| RpcError::Failed(error.to_string()))?
                {
                    return Err(RpcError::Failed("channel binding does not belong to Bot".into()));
                }
                deps.bot.store().dismiss_channel_delivery_health(&binding_id)
                    .map_err(|error| RpcError::Failed(error.to_string()))?;
                RpcReply::value(&serde_json::json!({ "dismissed": true }))
            }
            methods::DETECT_FRONTDESK_PROVIDERS => {
                if matches!(nia_rpc::caller(), nia_rpc::Caller::Agent { .. }) {
                    return Err(RpcError::Failed("only a person can scan local provider settings".into()));
                }
                let candidates: Vec<crate::bot::provider_sources::ProviderCandidateView> =
                    crate::bot::provider_sources::detect_provider_candidates()
                        .iter()
                        .map(|candidate| candidate.view())
                        .collect();
                RpcReply::value(&serde_json::json!({ "candidates": candidates }))
            }
            methods::LIST_FRONTDESK_MODELS => {
                let host = self.bot_host()?;
                let mut provider: Option<nia_proto::bot::NativeProvider> = params
                    .get("provider")
                    .filter(|value| !value.is_null())
                    .cloned()
                    .map(serde_json::from_value)
                    .transpose()
                    .map_err(|error| RpcError::Failed(format!("provider: {error}")))?;
                let mut base_url = params
                    .get("baseUrl")
                    .and_then(serde_json::Value::as_str)
                    .map(str::trim)
                    .filter(|url| !url.is_empty())
                    .map(str::to_string);
                let mut credential = params
                    .get("credential")
                    .and_then(serde_json::Value::as_str)
                    .map(str::trim)
                    .filter(|slot| !slot.is_empty())
                    .map(str::to_string);
                let mut configured = None;
                if let Some(bot_id) = params.get("botId").and_then(serde_json::Value::as_str)
                    && let Some(bot) = host
                        .store()
                        .bot(bot_id)
                        .map_err(|error| RpcError::Failed(error.to_string()))?
                    && let Some(nia_proto::bot::FrontDeskRuntime::Native {
                        provider: fd_provider,
                        model,
                        base_url: fd_base_url,
                        credential: fd_credential,
                        ..
                    }) = bot.policy.runtime.frontdesk.as_ref()
                {
                    provider.get_or_insert(*fd_provider);
                    if base_url.is_none() {
                        base_url = fd_base_url.clone();
                    }
                    if credential.is_none() {
                        credential = fd_credential.clone();
                    }
                    configured = Some(model.clone());
                }
                let Some(provider) = provider else {
                    return Err(RpcError::Failed("provider is required".into()));
                };
                let secret = crate::bot::native::resolve_credential(
                    &host,
                    credential.as_deref(),
                    provider,
                );
                let models = crate::bot::model_sync::fetch_online_models(
                    provider,
                    base_url.as_deref(),
                    secret.as_deref(),
                )
                .await
                .map_err(RpcError::Failed)?;
                let stale = configured
                    .as_deref()
                    .is_some_and(|model| !crate::bot::model_sync::is_model_online(model, &models));
                let suggestion = configured
                    .as_deref()
                    .and_then(|model| crate::bot::model_sync::reconciled_model(model, &models));
                RpcReply::value(&serde_json::json!({
                    "models": models,
                    "configured": configured,
                    "stale": stale,
                    "suggestion": suggestion,
                }))
            }
            methods::APPLY_FRONTDESK_PROVIDER => {
                if matches!(nia_rpc::caller(), nia_rpc::Caller::Agent { .. }) {
                    return Err(RpcError::Failed("only a person can change frontdesk provider".into()));
                }
                let deps = self.bot_deps()?;
                let host = self.bot_host()?;
                let bot_id = bot_str(&params, "botId")?;
                self.bot_scope(&bot_id)?;
                let candidate_id = bot_str(&params, "candidateId")?;
                let candidate = crate::bot::provider_sources::detect_provider_candidates()
                    .into_iter()
                    .find(|candidate| candidate.id == candidate_id)
                    .ok_or_else(|| RpcError::Failed("候选已失效，请重新检测本机配置".into()))?;
                let mut bot = host
                    .store()
                    .bot(&bot_id)
                    .map_err(|error| RpcError::Failed(error.to_string()))?
                    .ok_or_else(|| RpcError::Failed(format!("no such bot: {bot_id}")))?;
                let requested_model = params
                    .get("model")
                    .and_then(serde_json::Value::as_str)
                    .map(str::trim)
                    .filter(|model| !model.is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| candidate.model.clone());
                let online = crate::bot::model_sync::fetch_online_models(
                    candidate.provider,
                    candidate.base_url.as_deref(),
                    candidate.credential.as_deref(),
                )
                .await
                .map_err(|error| {
                    RpcError::Failed(format!("未探测到在线模型目录，未应用该供应商：{error}"))
                })?;
                if online.is_empty() {
                    return Err(RpcError::Failed(
                        "在线模型目录为空，未应用该供应商".into(),
                    ));
                }
                let model = match crate::bot::model_sync::resolve_online_model(&requested_model, &online)
                    .map_err(RpcError::Failed)?
                {
                    Some(replacement) => {
                        tracing::warn!(
                            target: "nia::bot::native",
                            old = %requested_model,
                            new = %replacement,
                            "applied frontdesk candidate model missing from online catalog; using online model"
                        );
                        replacement
                    }
                    None => requested_model,
                };
                let (previous_rounds, previous_reasoning) = match bot.policy.runtime.frontdesk.as_ref() {
                    Some(nia_proto::bot::FrontDeskRuntime::Native { max_rounds, reasoning, .. }) => {
                        (*max_rounds, reasoning.clone())
                    }
                    _ => (4, None),
                };
                let max_rounds = params
                    .get("maxRounds")
                    .and_then(serde_json::Value::as_u64)
                    .map(|rounds| rounds.clamp(1, 8) as u8)
                    .unwrap_or(previous_rounds.clamp(1, 8));
                let credential = match candidate.credential.as_deref() {
                    Some(secret) => {
                        let slot = candidate.credential_slot();
                        crate::bot::native::save_credential(&host, &slot, secret)
                            .map_err(RpcError::Failed)?;
                        Some(slot)
                    }
                    None => None,
                };
                bot.policy.runtime.frontdesk = Some(nia_proto::bot::FrontDeskRuntime::Native {
                    provider: candidate.provider,
                    model,
                    base_url: candidate.base_url.clone(),
                    reasoning: previous_reasoning,
                    credential,
                    max_rounds,
                });
                bot.updated_at = chrono::Utc::now();
                host.store()
                    .upsert_bot(&bot)
                    .map_err(|error| RpcError::Failed(error.to_string()))?;
                deps.bot.notify();
                RpcReply::value(&serde_json::json!({
                    "bot": bot,
                    "candidate": candidate.view()
                }))
            }
            methods::SAVE_FRONTDESK_CREDENTIAL => {
                if matches!(nia_rpc::caller(), nia_rpc::Caller::Agent { .. }) {
                    return Err(RpcError::Failed("only a person can save a frontdesk credential".into()));
                }
                let host = self.bot_host()?;
                let name = bot_str(&params, "name")?;
                let secret = bot_str(&params, "secret")?;
                crate::bot::native::save_credential(&host, &name, &secret)
                    .map_err(RpcError::Failed)?;
                RpcReply::value(&serde_json::json!({ "ok": true, "name": name }))
            }
            methods::GET_FRONTDESK_USAGE => {
                let deps = self.bot_deps()?;
                let bot_id = bot_str(&params, "botId")?;
                self.bot_scope(&bot_id)?;
                let bot = deps
                    .bot
                    .store()
                    .bot(&bot_id)
                    .map_err(|error| RpcError::Failed(error.to_string()))?
                    .ok_or_else(|| RpcError::Failed(format!("no such bot: {bot_id}")))?;
                let files = nia_bot::BotFiles::new(deps.bot.folder(&bot.folder));
                let records = crate::bot::native::read_usage(&files);
                let metrics: Vec<nia_frontdesk::TurnMetrics> =
                    records.iter().map(|record| record.metrics.clone()).collect();
                let latency = nia_frontdesk::summarize_turns(&metrics);
                let mut input_tokens = 0u64;
                let mut output_tokens = 0u64;
                let mut cache_read_tokens = 0u64;
                let mut cache_write_tokens = 0u64;
                let mut tool_calls = 0u64;
                let mut recalled_memories = 0u64;
                let mut priced_turns = 0usize;
                let mut cost = 0.0_f64;
                for record in &records {
                    input_tokens += record.metrics.input_tokens;
                    output_tokens += record.metrics.output_tokens;
                    cache_read_tokens += record.metrics.cache_read_tokens;
                    cache_write_tokens += record.metrics.cache_write_tokens;
                    tool_calls += record.metrics.tool_calls as u64;
                    recalled_memories += record.metrics.recalled_memories as u64;
                    if let Some(value) = record.estimated_cost_usd {
                        priced_turns += 1;
                        cost += value;
                    }
                }
                let turns = records.len();
                let estimated_cost_usd = if priced_turns > 0 { Some(cost) } else { None };
                RpcReply::value(&serde_json::json!({
                    "botId": bot_id,
                    "turns": records,
                    "percentiles": latency,
                    "totals": {
                        "turns": turns,
                        "inputTokens": input_tokens,
                        "outputTokens": output_tokens,
                        "cacheReadTokens": cache_read_tokens,
                        "cacheWriteTokens": cache_write_tokens,
                        "toolCalls": tool_calls,
                        "recalledMemories": recalled_memories,
                        "pricedTurns": priced_turns,
                        "unpricedTurns": turns.saturating_sub(priced_turns),
                        "estimatedCostUsd": estimated_cost_usd,
                    }
                }))
            }
            methods::LIST_BOT_MEMORY => {
                let deps = self.bot_deps()?;
                let bot_id = bot_str(&params, "botId")?;
                self.bot_scope(&bot_id)?;
                let bot = deps
                    .bot
                    .store()
                    .bot(&bot_id)
                    .map_err(|error| RpcError::Failed(error.to_string()))?
                    .ok_or_else(|| RpcError::Failed(format!("no such bot: {bot_id}")))?;
                let entries = crate::bot::memory::entries(&deps, &bot)
                    .map_err(|error| RpcError::Failed(error.to_string()))?;
                let candidates = deps
                    .bot
                    .store()
                    .memory_candidates(&bot.id)
                    .map_err(|error| RpcError::Failed(error.to_string()))?;
                let task_summaries = deps
                    .bot
                    .store()
                    .memory_task_summaries(&bot.id)
                    .map_err(|error| RpcError::Failed(error.to_string()))?;
                let mut by_kind = serde_json::Map::new();
                let mut pinned = 0usize;
                let mut used = 0usize;
                for entry in &entries {
                    if entry.pinned {
                        pinned += 1;
                    }
                    if entry.use_count > 0 {
                        used += 1;
                    }
                    let count = by_kind
                        .get(&entry.kind)
                        .and_then(serde_json::Value::as_u64)
                        .unwrap_or(0);
                    by_kind.insert(entry.kind.clone(), serde_json::Value::from(count + 1));
                }
                let files = nia_bot::BotFiles::new(deps.bot.folder(&bot.folder));
                RpcReply::value(&serde_json::json!({
                    "entries": entries,
                    "candidates": candidates,
                    "taskSummaries": task_summaries,
                    "stats": {
                        "total": entries.len(),
                        "pinned": pinned,
                        "used": used,
                        "byKind": by_kind,
                        "memoryLines": files.read_memory().map(|lines| lines.len()).unwrap_or(0),
                        "memoryFiles": files.topic_files().len(),
                    }
                }))
            }
            methods::EDIT_BOT_MEMORY => {
                let deps = self.bot_deps()?;
                let bot_id = bot_str(&params, "botId")?;
                self.bot_scope(&bot_id)?;
                let bot = deps
                    .bot
                    .store()
                    .bot(&bot_id)
                    .map_err(|error| RpcError::Failed(error.to_string()))?
                    .ok_or_else(|| RpcError::Failed(format!("no such bot: {bot_id}")))?;
                let id = bot_str(&params, "id")?;
                let patch = crate::bot::memory::MemoryPatch {
                    text: params.get("text").and_then(serde_json::Value::as_str).map(str::to_string),
                    kind: params.get("kind").and_then(serde_json::Value::as_str).map(str::to_string),
                    scope: params.get("scope").and_then(serde_json::Value::as_str).map(str::to_string),
                    pinned: params.get("pinned").and_then(serde_json::Value::as_bool),
                };
                let entry = crate::bot::memory::edit(&deps, &bot, &id, patch)
                    .map_err(|error| RpcError::Failed(error.to_string()))?
                    .ok_or_else(|| RpcError::Failed("找不到这条记忆".into()))?;
                deps.bot.notify();
                RpcReply::value(&serde_json::json!({ "entry": entry }))
            }
            methods::DELETE_BOT_MEMORY => {
                let deps = self.bot_deps()?;
                let bot_id = bot_str(&params, "botId")?;
                self.bot_scope(&bot_id)?;
                let bot = deps
                    .bot
                    .store()
                    .bot(&bot_id)
                    .map_err(|error| RpcError::Failed(error.to_string()))?
                    .ok_or_else(|| RpcError::Failed(format!("no such bot: {bot_id}")))?;
                let id = bot_str(&params, "id")?;
                let removed = crate::bot::memory::forget(&deps, &bot, &id, "owner")
                    .map_err(|error| RpcError::Failed(error.to_string()))?
                    .ok_or_else(|| RpcError::Failed("找不到这条记忆".into()))?;
                deps.bot.notify();
                RpcReply::value(&serde_json::json!({ "deleted": true, "entry": removed }))
            }
            methods::CONSOLIDATE_BOT_MEMORY => {
                let deps = self.bot_deps()?;
                let bot_id = bot_str(&params, "botId")?;
                self.bot_scope(&bot_id)?;
                let bot = deps
                    .bot
                    .store()
                    .bot(&bot_id)
                    .map_err(|error| RpcError::Failed(error.to_string()))?
                    .ok_or_else(|| RpcError::Failed(format!("no such bot: {bot_id}")))?;
                let report = crate::bot::memory::consolidate(&deps, &bot)
                    .map_err(|error| RpcError::Failed(error.to_string()))?;
                deps.bot.notify();
                RpcReply::value(&serde_json::json!({ "report": report }))
            }
            methods::REVIEW_BOT_MEMORY => {
                let deps = self.bot_deps()?;
                let bot_id = bot_str(&params, "botId")?;
                self.bot_scope(&bot_id)?;
                let candidate_id = bot_str(&params, "candidateId")?;
                let stored_candidate = deps.bot.store().memory_candidate(&candidate_id)
                    .map_err(|error| RpcError::Failed(error.to_string()))?;
                let Some(candidate) = stored_candidate else {
                    return Err(RpcError::Failed("memory candidate not found".into()));
                };
                if candidate.bot_id != bot_id {
                    return Err(RpcError::Failed("memory candidate does not belong to Bot".into()));
                }
                let review = match bot_str(&params, "review")?.as_str() {
                    "accepted" => nia_bot::MemoryReview::Accepted,
                    "rejected" => nia_bot::MemoryReview::Rejected,
                    "archived" => nia_bot::MemoryReview::Archived,
                    _ => return Err(RpcError::Failed("unknown memory review".into())),
                };
                if review == nia_bot::MemoryReview::Accepted {
                    let stored = crate::bot::memory::accept_candidate(
                        &deps,
                        &candidate,
                        params.get("topic").and_then(serde_json::Value::as_str),
                    )
                    .map_err(|error| RpcError::Failed(error.to_string()))?;
                    return RpcReply::value(&serde_json::json!({ "changed": stored }));
                }
                let changed = deps.bot.store().set_memory_review(&candidate_id, review)
                    .map_err(|error| RpcError::Failed(error.to_string()))?;
                if changed && review == nia_bot::MemoryReview::Archived
                    && let Some(bot) = deps.bot.store().bot(&candidate.bot_id)
                        .map_err(|error| RpcError::Failed(error.to_string()))?
                {
                    let files = nia_bot::BotFiles::new(deps.bot.folder(&bot.folder));
                    let archived = files.archive_memory_fact(
                        &candidate.fact,
                        &nia_proto::local_time::local_date(chrono::Utc::now()),
                        "memory-review",
                    );
                    if archived.unwrap_or(false) {
                        files.append_history(&nia_bot::HistoryEntry {
                            at: chrono::Utc::now(),
                            by: "owner".into(),
                            op: "archive-candidate".into(),
                            line: candidate.fact,
                            topic: None,
                        });
                    }
                }
                RpcReply::value(&serde_json::json!({ "changed": changed }))
            }
            methods::LIST_BOT_SKILLS => {
                let deps = self.bot_deps()?;
                let bot_id = bot_str(&params, "botId")?;
                self.bot_scope(&bot_id)?;
                let store = deps.bot.store();
                let candidates = store.skill_candidates(&bot_id)
                    .map_err(|error| RpcError::Failed(error.to_string()))?;
                let revisions = store.active_skill_revisions(&bot_id)
                    .map_err(|error| RpcError::Failed(error.to_string()))?;
                RpcReply::value(&serde_json::json!({ "candidates": candidates, "revisions": revisions }))
            }
            methods::PROPOSE_BOT_SKILL => {
                let deps = self.bot_deps()?;
                let bot_id = bot_str(&params, "botId")?;
                self.bot_scope(&bot_id)?;
                deps.bot.store().bot(&bot_id)
                    .map_err(|error| RpcError::Failed(error.to_string()))?
                    .ok_or_else(|| RpcError::Failed(format!("no such bot: {bot_id}")))?;
                let evidence: Vec<String> = params.get("evidence")
                    .and_then(serde_json::Value::as_array)
                    .map(|items| items.iter().filter_map(serde_json::Value::as_str).map(str::to_string).collect())
                    .unwrap_or_default();
                let candidate = nia_bot::skill::SkillCandidate {
                    id: params.get("id").and_then(serde_json::Value::as_str)
                        .map(str::to_string).unwrap_or_else(|| nia_bot::new_ulid()),
                    bot_id: bot_id.clone(),
                    name: bot_str(&params, "name")?,
                    text: bot_str(&params, "text")?,
                    evidence,
                    source_ticket: params.get("sourceTicket").and_then(serde_json::Value::as_str)
                        .map(str::to_string),
                    review: nia_bot::skill::SkillReview::Pending,
                    created_at: chrono::Utc::now(),
                };
                let added = deps.bot.store().add_skill_candidate(&candidate)
                    .map_err(|error| RpcError::Failed(error.to_string()))?;
                RpcReply::value(&serde_json::json!({ "candidate": candidate, "added": added }))
            }
            methods::REVIEW_BOT_SKILL => {
                if !matches!(nia_rpc::caller(), nia_rpc::Caller::Local) {
                    return Err(RpcError::Failed("只有本人可以审核技能候选。".into()));
                }
                let deps = self.bot_deps()?;
                let bot_id = bot_str(&params, "botId")?;
                self.bot_scope(&bot_id)?;
                let candidate_id = bot_str(&params, "candidateId")?;
                let candidate = deps.bot.store().skill_candidate(&candidate_id)
                    .map_err(|error| RpcError::Failed(error.to_string()))?
                    .ok_or_else(|| RpcError::Failed("skill candidate not found".into()))?;
                if candidate.bot_id != bot_id {
                    return Err(RpcError::Failed("skill candidate does not belong to Bot".into()));
                }
                match bot_str(&params, "review")?.as_str() {
                    "accepted" => {
                        let revision = deps.bot.store().accept_skill_candidate(&candidate_id)
                            .map_err(|error| RpcError::Failed(error.to_string()))?;
                        RpcReply::value(&serde_json::json!({ "changed": revision.is_some(), "revision": revision }))
                    }
                    "rejected" => {
                        let changed = deps.bot.store().reject_skill_candidate(&candidate_id)
                            .map_err(|error| RpcError::Failed(error.to_string()))?;
                        RpcReply::value(&serde_json::json!({ "changed": changed }))
                    }
                    _ => Err(RpcError::Failed("review 只能是 accepted 或 rejected".into())),
                }
            }
            methods::ROLLBACK_BOT_SKILL => {
                if !matches!(nia_rpc::caller(), nia_rpc::Caller::Local) {
                    return Err(RpcError::Failed("只有本人可以回退技能。".into()));
                }
                let deps = self.bot_deps()?;
                let bot_id = bot_str(&params, "botId")?;
                self.bot_scope(&bot_id)?;
                let name = bot_str(&params, "name")?;
                let to_revision = u32::try_from(params
                    .get("toRevision")
                    .and_then(serde_json::Value::as_u64)
                    .ok_or_else(|| RpcError::Failed("missing toRevision".into()))?)
                    .map_err(|_| RpcError::Failed("toRevision is out of range".into()))?;
                let revision = deps.bot.store()
                    .rollback_skill_revision(&bot_id, &name, to_revision)
                    .map_err(|error| RpcError::Failed(error.to_string()))?;
                RpcReply::value(&serde_json::json!({
                    "changed": revision.is_some(),
                    "revision": revision,
                }))
            }
            methods::RETIRE_BOT_SKILL => {
                if !matches!(nia_rpc::caller(), nia_rpc::Caller::Local) {
                    return Err(RpcError::Failed("只有本人可以停用技能。".into()));
                }
                let deps = self.bot_deps()?;
                let bot_id = bot_str(&params, "botId")?;
                self.bot_scope(&bot_id)?;
                let name = bot_str(&params, "name")?;
                let retired = match params.get("retired") {
                    None => true,
                    Some(value) => value
                        .as_bool()
                        .ok_or_else(|| RpcError::Failed("retired 必须是布尔值".into()))?,
                };
                let changed = deps.bot.store()
                    .set_skill_retired(&bot_id, &name, retired)
                    .map_err(|error| RpcError::Failed(error.to_string()))?;
                RpcReply::value(&serde_json::json!({ "changed": changed, "retired": retired }))
            }
            methods::ROTATE_BOT_HOME_CHAT => {
                let deps = self.bot_deps()?;
                let bot_id = bot_str(&params, "botId")?;
                // Only the person (app/CLI) may rotate, never an agent:
                // the agent's own chat is one of the two being swapped.
                if matches!(nia_rpc::caller(), nia_rpc::Caller::Agent { .. }) {
                    return Err(RpcError::Failed(
                        "only a person can rotate a Bot's main chat".into(),
                    ));
                }
                let from_chat_id = params
                    .get("fromChatId")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned);
                let rotated = crate::bot::rotate::rotate_home_chat(
                    &deps,
                    &bot_id,
                    from_chat_id.as_deref(),
                )
                .map_err(|error| RpcError::Failed(error.to_string()))?;
                RpcReply::value(&serde_json::json!(rotated))
            }
            methods::ARCHIVE_TICKET => {
                let deps = self.bot_deps()?;
                let store = deps.bot.store();
                let ticket_id = bot_str(&params, "ticketId")?;
                self.bot_scope_for_ticket(&ticket_id)?;
                if matches!(nia_rpc::caller(), nia_rpc::Caller::Agent { .. }) {
                    return Err(RpcError::Failed(
                        "only a person can archive a ticket".into(),
                    ));
                }
                let archived = params
                    .get("archived")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(true);
                let current = store
                    .ticket(&ticket_id)
                    .map_err(|error| RpcError::Failed(error.to_string()))?
                    .ok_or_else(|| RpcError::Failed(format!("no such ticket: {ticket_id}")))?;
                let ticket = store
                    .set_ticket_archived(&current, archived)
                    .map_err(|error| RpcError::Failed(error.to_string()))?;
                deps.bot.notify();
                RpcReply::value(&serde_json::json!(ticket))
            }
            methods::DELETE_TICKET => {
                let deps = self.bot_deps()?;
                let store = deps.bot.store();
                let ticket_id = bot_str(&params, "ticketId")?;
                self.bot_scope_for_ticket(&ticket_id)?;
                if matches!(nia_rpc::caller(), nia_rpc::Caller::Agent { .. }) {
                    return Err(RpcError::Failed(
                        "only a person can delete a ticket".into(),
                    ));
                }
                let ticket = store
                    .ticket(&ticket_id)
                    .map_err(|error| RpcError::Failed(error.to_string()))?
                    .ok_or_else(|| RpcError::Failed(format!("no such ticket: {ticket_id}")))?;
                store
                    .set_ticket_archived(&ticket, true)
                    .map_err(|error| RpcError::Failed(error.to_string()))?;
                deps.bot.notify();
                RpcReply::value(&serde_json::json!({ "deleted": false, "archived": true }))
            }
            methods::SET_TICKET_STATUS => {
                let deps = self.bot_deps()?;
                let store = deps.bot.store();
                let ticket_id = bot_str(&params, "ticketId")?;
                self.bot_scope_for_ticket(&ticket_id)?;
                if matches!(nia_rpc::caller(), nia_rpc::Caller::Agent { .. }) {
                    return Err(RpcError::Failed(
                        "only a person can change a ticket's status by hand".into(),
                    ));
                }
                let raw = bot_str(&params, "status")?;
                let status = nia_proto::bot::TicketStatus::from_str_lossy(&raw)
                    .ok_or_else(|| RpcError::Failed(format!("unknown status: {raw}")))?;
                let current = store
                    .ticket(&ticket_id)
                    .map_err(|error| RpcError::Failed(error.to_string()))?
                    .ok_or_else(|| RpcError::Failed(format!("no such ticket: {ticket_id}")))?;
                if matches!(
                    status,
                    nia_proto::bot::TicketStatus::Running
                        | nia_proto::bot::TicketStatus::Waiting
                ) {
                    return Err(RpcError::Failed(
                        "running and waiting are a worker's states; a person moves a ticket among todo, done and cancelled".into(),
                    ));
                }
                if current.completion_policy == nia_proto::bot::TicketCompletionPolicy::VerifiedPullRequest {
                    if status == nia_proto::bot::TicketStatus::Done {
                        if params.get("prepareManual").and_then(serde_json::Value::as_bool) == Some(true) {
                            let pull_request = current.result.as_ref()
                                .and_then(|result| result.pull_request.as_deref())
                                .and_then(nia_proto::bot::real_pull_request_url)
                                .or(store.delivery_record(&current.id)
                                    .map_err(|error| RpcError::Failed(error.to_string()))?
                                    .and_then(|delivery| delivery.pull_request));
                            return RpcReply::value(&serde_json::json!({
                                "manualConfirmationRequired": true,
                                "goalRevision": current.goal_revision,
                                "controlRevision": current.control_revision,
                                "resultRevision": current.result_revision,
                                "pullRequest": pull_request,
                            }));
                        }
                        for (key, expected) in [
                            ("goalRevision", current.goal_revision),
                            ("controlRevision", current.control_revision),
                            ("resultRevision", current.result_revision),
                        ] {
                            if params.get(key).and_then(serde_json::Value::as_u64) != Some(expected) {
                                return Err(RpcError::Failed("工单状态已变化或尚未核对，请刷新后重新确认。".into()));
                            }
                        }
                        let note = bot_str(&params, "note")?;
                        let supplied = params.get("pullRequest")
                            .and_then(serde_json::Value::as_str)
                            .map(str::trim)
                            .filter(|link| !link.is_empty())
                            .map(|link| {
                                nia_proto::bot::real_pull_request_url(link)
                                    .ok_or_else(|| RpcError::Failed("请输入有效的 PR 链接。".into()))
                            })
                            .transpose()?
                            .map(|pull_request| nia_proto::bot::TicketResult {
                                pull_request: Some(pull_request),
                                ..Default::default()
                            });
                        let completed = crate::bot::service::complete_verified_manually(
                            &deps, &current, supplied.as_ref(), &note,
                        ).map_err(RpcError::Failed)?;
                        return RpcReply::value(&completed);
                    }
                    if status != nia_proto::bot::TicketStatus::Cancelled {
                        return Err(RpcError::Failed("Use Retry or Cancel; only verified delivery can close this ticket as done".into()));
                    }
                    let ticket = crate::bot::service::cancel_current_ticket(&deps, &current, "owner")
                        .map_err(|error| RpcError::Failed(error.to_string()))?;
                    if let Some(chat) = current.worker_chat_id.as_deref() {
                        let _ = deps.sessions.interrupt(chat).await;
                    }
                    deps.bot.notify();
                    return RpcReply::value(&ticket);
                }
                // A worker still holding the ticket is stopped before the
                // person's word takes over: its late events must not drag
                // the ticket back, and a queued one is dispatched fresh.
                if current.status != status {
                    if let Ok(Some(lease)) = store.live_dispatch(&ticket_id) {
                        if let Some(chat) = current
                            .worker_chat_id
                            .as_deref()
                            .filter(|chat| !chat.is_empty())
                        {
                            let _ = deps.sessions.interrupt(chat).await;
                        }
                        let _ = store.end_dispatch(&lease.attempt_key, nia_bot::DISPATCH_RELEASED);
                    }
                }
                let ticket = store
                    .set_ticket_status_by_hand(&ticket_id, status)
                    .map_err(|error| RpcError::Failed(error.to_string()))?;
                if status == nia_proto::bot::TicketStatus::Todo
                    && current.status != nia_proto::bot::TicketStatus::Todo
                {
                    // A reopened ticket starts a fresh dispatch, not the old
                    // worker (which the person just took the ticket from).
                    let _ = store.set_ticket_dispatch(&ticket_id, "", None, 0);
                    let deps_for_tick = deps.clone();
                    tokio::spawn(async move {
                        crate::bot::scheduler::dispatch_queued(&deps_for_tick).await;
                    });
                }
                deps.bot.notify();
                RpcReply::value(&serde_json::json!(ticket))
            }
            methods::CONTROL_OUTCOME => {
                let deps = self.bot_deps()?;
                let ticket_id = bot_str(&params, "ticketId")?;
                self.bot_scope_for_ticket(&ticket_id)?;
                if matches!(nia_rpc::caller(), nia_rpc::Caller::Agent { .. })
                    || matches!(nia_rpc::caller(), nia_rpc::Caller::Peer { device: None })
                {
                    return Err(RpcError::Failed("outcome controls need the local owner".into()));
                }
                use nia_proto::bot::OutcomeControl;
                let command = params.get("command").cloned().unwrap_or_default();
                let command = match command.get("kind").and_then(serde_json::Value::as_str) {
                    Some("pause") => OutcomeControl::Pause,
                    Some("resume") => OutcomeControl::Resume,
                    Some("cancel") => OutcomeControl::Cancel,
                    Some("reopen") => OutcomeControl::Reopen,
                    Some("amend-goal") => OutcomeControl::AmendGoal {
                        brief: command.get("brief").and_then(serde_json::Value::as_str)
                            .unwrap_or_default().to_string(),
                        done_means: command.get("doneMeans").and_then(serde_json::Value::as_str)
                            .unwrap_or_default().to_string(),
                    },
                    Some("resolve-action") => OutcomeControl::ResolveAction {
                        attempt_key: command.get("attemptKey").and_then(serde_json::Value::as_str)
                            .unwrap_or_default().to_string(),
                        note: command.get("note").and_then(serde_json::Value::as_str)
                            .unwrap_or_default().to_string(),
                    },
                    _ => return Err(RpcError::Failed("unknown outcome control".into())),
                };
                if matches!(command, OutcomeControl::ResolveAction { .. })
                    && !matches!(nia_rpc::caller(), nia_rpc::Caller::Local)
                {
                    return Err(RpcError::Failed(
                        "记录核对结果只能在原设备本机进行。".into(),
                    ));
                }
                if matches!(command, OutcomeControl::Reopen | OutcomeControl::AmendGoal { .. }
                    | OutcomeControl::Resume | OutcomeControl::ResolveAction { .. })
                    && let Some(current) = deps.bot.store().ticket(&ticket_id)
                        .map_err(|error| RpcError::Failed(error.to_string()))?
                    && crate::bot::binder::worker_is_active(&deps, &current)
                {
                    return Err(RpcError::Failed("先等原 worker 停稳，再继续这项操作".into()));
                }
                let ticket = deps.bot.store().control_outcome(
                    &ticket_id,
                    params.get("goalRevision").and_then(serde_json::Value::as_u64).unwrap_or(u64::MAX),
                    params.get("controlRevision").and_then(serde_json::Value::as_u64).unwrap_or(u64::MAX),
                    command.clone(),
                ).map_err(|error| RpcError::Failed(error.to_string()))?;
                if matches!(command, OutcomeControl::Cancel | OutcomeControl::Pause)
                    && let Some(chat) = ticket.worker_chat_id.as_deref() {
                    let _ = deps.sessions.interrupt(chat).await;
                }
                deps.bot.notify();
                if ticket.status == nia_proto::bot::TicketStatus::Todo {
                    let deps = deps.clone();
                    tokio::spawn(async move { crate::bot::scheduler::dispatch_queued(&deps).await; });
                }
                RpcReply::value(&serde_json::json!(ticket))
            }
            methods::CANCEL_TICKET | methods::RETRY_TICKET => {
                use nia_proto::bot::TicketStatus;
                let deps = self.bot_deps()?;
                let store = deps.bot.store();
                let ticket_id = bot_str(&params, "ticketId")?;
                self.bot_scope_for_ticket(&ticket_id)?;
                if matches!(nia_rpc::caller(), nia_rpc::Caller::Agent { .. }) {
                    return Err(RpcError::Failed(
                        "取消和重试按钮只能由用户操作；Bot 取消时须带本轮完整用户原话。".into(),
                    ));
                }
                let current = store
                    .ticket(&ticket_id)
                    .map_err(|error| RpcError::Failed(error.to_string()))?
                    .ok_or_else(|| RpcError::Failed(format!("no such ticket: {ticket_id}")))?;
                let worker_chat = current
                    .worker_chat_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|chat| !chat.is_empty())
                    .map(str::to_owned);
                let ticket = if method == methods::CANCEL_TICKET {
                    let ticket = crate::bot::service::cancel_current_ticket(&deps, &current, "owner")
                        .map_err(|error| RpcError::Failed(error.to_string()))?;
                    if ticket.status == TicketStatus::Cancelled
                        && let Some(chat) = worker_chat.as_deref()
                    {
                        let _ = deps.sessions.interrupt(chat).await;
                    }
                    ticket
                } else {
                    if current.status.is_closed() {
                        return Err(RpcError::Failed(
                            "closed tickets stay closed; open a new ticket".into(),
                        ));
                    }
                    if let Some(chat) = worker_chat.as_deref() {
                        if crate::bot::binder::worker_is_active(&deps, &current) {
                            if current.completion_policy == nia_proto::bot::TicketCompletionPolicy::VerifiedPullRequest {
                                return Err(RpcError::Failed("先暂停并等原 worker 停稳，再重试。".into()));
                            }
                            let _ = deps.sessions.interrupt(chat).await;
                        }
                    }
                    // A manual retry un-pauses the ticket (clearing a user
                    // stop / exhausted attempts) and requeues it; the worker
                    // session and worktree are kept so the dispatcher can
                    // continue in the same place.
                    let ticket = store.retry_current_ticket(&current)
                    .map_err(|error| RpcError::Failed(error.to_string()))?;
                    let deps_for_tick = deps.clone();
                    tokio::spawn(async move {
                        crate::bot::scheduler::dispatch_queued(&deps_for_tick).await;
                    });
                    ticket
                };
                deps.bot.notify();
                RpcReply::value(&serde_json::json!(ticket))
            }
            methods::WATCH_SIDEBAR_PREFERENCES => Ok(RpcReply::Stream(watch_stream(
                self.workspace.watch_sidebar_preferences(),
            ))),
            methods::WATCH_DEVICES if wants_changes(&params) => Ok(RpcReply::Stream(
                keyed_changes_stream(self.workspace.watch_devices(), "id"),
            )),
            methods::WATCH_DEVICES => Ok(RpcReply::Stream(watch_stream(
                self.workspace.watch_devices(),
            ))),
            methods::GET_USAGE_STATS => RpcReply::value(
                &serde_json::to_value(self.workspace.usage_stats()).unwrap_or_default(),
            ),
            methods::WATCH_SPACES => Ok(RpcReply::Stream(watch_stream(
                self.workspace.watch_spaces(),
            ))),
            methods::WATCH_SESSIONS => {
                // Local live statuses merged with remote devices' workspace rows.
                let merged = self
                    .workspace
                    .merged_sessions_watch(self.sessions.watch_sessions());
                if wants_changes(&params) {
                    return Ok(RpcReply::Stream(keyed_changes_stream(merged, "chatId")));
                }
                Ok(RpcReply::Stream(watch_stream(merged)))
            }
            methods::LOCAL_DEVICE => {
                RpcReply::value(&serde_json::json!({ "deviceId": self.doc_host.device_id() }))
            }
            methods::UPDATE_STATUS => Ok(RpcReply::Stream(watch_stream(self.updater()?.watch()))),
            methods::APPLY_UPDATE => {
                let applied = self
                    .updater()?
                    .apply()
                    .await
                    .map_err(|e| RpcError::Failed(format!("{e:#}")))?;
                RpcReply::value(&serde_json::json!({
                    "ok": true,
                    "version": applied.version,
                    "updateId": applied.update_id,
                }))
            }
            methods::WATCH_HARNESS_UPDATES => {
                let coordinator = self.harness_updates()?;
                // A view of the rows just opened: re-check any CLI that
                // changed on disk since its last check (stat-only otherwise).
                coordinator.recheck_changed_binaries_soon();
                Ok(RpcReply::Stream(watch_stream(coordinator.watch())))
            }
            methods::CHECK_HARNESS_UPDATES => {
                let p: HarnessUpdateParams = parse_params(params)?;
                let coordinator = self.harness_updates()?.clone();
                // Provider checks are engine-owned once accepted. If a
                // Settings view closes or a relay drops, the request future
                // may disappear; detaching the work prevents a permanent
                // `Checking` status and still publishes the result by watch.
                let statuses = tokio::spawn(async move {
                    if let Some(harness) = p.harness {
                        coordinator.check_one(harness).await?;
                    } else {
                        coordinator.check_all().await;
                    }
                    Ok::<_, String>(coordinator.snapshot())
                })
                .await
                .map_err(|error| {
                    RpcError::Failed(format!("agent update check task failed: {error}"))
                })?
                .map_err(RpcError::Failed)?;
                RpcReply::value(&statuses)
            }
            methods::APPLY_HARNESS_UPDATE => {
                let p: HarnessUpdateParams = parse_params(params)?;
                let harness = p
                    .harness
                    .ok_or_else(|| RpcError::BadParams("harness is required".into()))?;
                let version = self
                    .harness_updates()?
                    .apply(harness)
                    .await
                    .map_err(RpcError::Failed)?;
                RpcReply::value(&serde_json::json!({ "ok": true, "version": version }))
            }
            methods::CANCEL_HARNESS_UPDATE => {
                let p: HarnessUpdateParams = parse_params(params)?;
                let harness = p
                    .harness
                    .ok_or_else(|| RpcError::BadParams("harness is required".into()))?;
                RpcReply::value(&serde_json::json!({
                    "cancelled": self.harness_updates()?.cancel(harness),
                }))
            }
            methods::DISMISS_HARNESS_UPDATE => {
                let p: DismissHarnessUpdateParams = parse_params(params)?;
                RpcReply::value(&self.harness_updates()?.dismiss(p.harness, p.version))
            }
            methods::SET_HARNESS_UPDATE_POLICY => {
                let p: SetHarnessUpdatePolicyParams = parse_params(params)?;
                RpcReply::value(&self.harness_updates()?.set_policy(p.harness, p.policy))
            }
            methods::MUTATE => {
                let p: MutateParams = parse_params(params)?;
                if let MutateParams::CreateChat {
                    chat_id,
                    space_id,
                    device_id,
                    config,
                    branch,
                    cwd,
                    parent_chat_id,
                    child_kind,
                } = &p
                {
                    tracing::debug!(target: "first_word", chat = %chat_id, "create chat");
                    let failed = |e: crate::EngineError| RpcError::Failed(e.to_string());
                    // A voice orchestrator is hidden, so the chats it creates are
                    // the user's top-level sessions rather than its side chats.
                    let parent_chat_id = parent_chat_id
                        .as_ref()
                        .filter(|parent| !nia_proto::voice::is_orchestrator_chat(parent));
                    self.workspace
                        .create_chat_hosted(
                            chat_id,
                            space_id.as_deref(),
                            device_id.as_deref(),
                            None,
                            config.clone(),
                            cwd.clone(),
                            parent_chat_id.cloned(),
                            *child_kind,
                        )
                        .map_err(failed)?;
                    if let Some(branch) = branch.as_deref().filter(|b| !b.is_empty()) {
                        self.workspace
                            .set_chat_branch(chat_id, branch)
                            .map_err(failed)?;
                    }
                    return RpcReply::value(&serde_json::json!({ "ok": true }));
                }
                let sidebar_pins = matches!(&p, MutateParams::ChangeSidebarPin { .. });
                self.mutate(p)?;
                if sidebar_pins {
                    return RpcReply::value(&serde_json::json!({
                        "ok": true, "sidebarPreferences": self.workspace.sidebar_preferences_snapshot(),
                    }));
                }
                RpcReply::value(&serde_json::json!({ "ok": true }))
            }
            methods::WATCH_CHECKOUT_DIFFS => {
                // A chat seen from another device: its transcript stream runs on
                // the viewer's engine, so naming it here is what keeps its
                // checkout scanned on this host.
                let interest = params
                    .get("chatId")
                    .and_then(|chat_id| chat_id.as_str())
                    .map(|chat_id| self.diff_sync.retain_chat(chat_id));
                Ok(RpcReply::Stream(
                    watch_stream(self.diff_sync.watch_diffs())
                        .map(move |frame| {
                            let _held = &interest;
                            frame
                        })
                        .boxed(),
                ))
            }
            methods::WATCH_WORKSPACE_GIT_STATUS => {
                let request: nia_proto::WatchWorkspaceFilesRequest = parse_params(params)?;
                let workspace = self.workspace_files.resolve_target(&request.target).await?;
                // A file browser can outlive its chat's transcript stream, or
                // have none (a project's).
                let interest = match request.target.chat_id.as_deref() {
                    Some(chat_id) => vec![self.diff_sync.retain_chat(chat_id)],
                    None => self.diff_sync.retain_checkout(&workspace.root),
                };
                let rx = self.diff_sync.watch_git_statuses();
                // Only this authorized checkout crosses the connection. None means
                // unavailable, including plain folders and initial/restarting engines.
                let stream = futures::stream::unfold(
                    (rx, workspace.checkout_id, None, false),
                    |(mut rx, checkout_id, mut previous, mut emitted)| async move {
                        loop {
                            if emitted {
                                rx.changed().await.ok()?;
                            }
                            let next = rx
                                .borrow_and_update()
                                .iter()
                                .find(|s| s.checkout_id == checkout_id)
                                .cloned();
                            if !emitted || previous != next {
                                emitted = true;
                                previous = next.clone();
                                let value =
                                    serde_json::to_value(nia_proto::WorkspaceGitStatusFrame {
                                        status: next,
                                    })
                                    .ok()?;
                                return Some((value, (rx, checkout_id, previous, emitted)));
                            }
                        }
                    },
                );
                Ok(RpcReply::Stream(
                    stream
                        .map(move |frame| {
                            let _held = &interest;
                            frame
                        })
                        .boxed(),
                ))
            }
            methods::WATCH_CHECKOUT_CHANGE_REQUEST => {
                let p: CheckoutChangeRequestParams = parse_params(params)?;
                let cwd = self.change_request_root(&p.cwd).await?;
                let stream = self
                    .change_requests
                    .watch_for_branch(&cwd, p.branch.as_deref())
                    .await
                    .map_err(|error| RpcError::Failed(error.to_string()))?
                    .filter_map(|status| async move { serde_json::to_value(status).ok() });
                Ok(RpcReply::Stream(stream.boxed()))
            }
            methods::GET_CHANGE_REQUEST_REPOSITORY => {
                #[derive(Deserialize)]
                struct P {
                    cwd: String,
                    #[serde(default)]
                    repository: Option<String>,
                }
                let p: P = parse_params(params)?;
                // Only a chat or project checkout on this device: a caller
                // never probes arbitrary directories for their remotes.
                let cwd = self.change_request_root(&p.cwd).await?;
                let cwd = cwd.as_path();
                let resolver = crate::source_control::ChangeRequestResolver::new();
                let repository = match p.repository {
                    Some(repository) => {
                        resolver
                            .matching_repository_for_checkout(cwd, &repository, &self.github)
                            .await
                    }
                    None => resolver.repository_for_checkout(cwd).await,
                };
                RpcReply::value(&repository)
            }
            methods::LIST_CHANGE_REQUEST_PAGE => {
                #[derive(Deserialize)]
                struct P {
                    repository: String,
                    #[serde(default)]
                    filter: nia_proto::ChangeRequestFilter,
                    #[serde(default)]
                    after: Option<String>,
                    #[serde(default)]
                    refresh: bool,
                    /// Serve the first page's on-disk copy when there is one.
                    #[serde(default)]
                    cached: bool,
                }
                let p: P = parse_params(params)?;
                if !crate::source_control::valid_pr_repository(&p.repository) {
                    return Err(RpcError::BadParams("repository must be owner/repo".into()));
                }
                if p.after
                    .as_deref()
                    .is_some_and(|cursor| !crate::source_control::valid_page_cursor(cursor))
                {
                    return Err(RpcError::BadParams("invalid page cursor".into()));
                }
                let page = self
                    .github
                    .list_page(
                        &p.repository,
                        p.filter,
                        p.after.as_deref(),
                        p.refresh,
                        p.cached,
                    )
                    .await
                    .map_err(change_request_rpc_error)?;
                RpcReply::value(&page)
            }
            methods::POST_CHANGE_REQUEST_REVIEW_COMMENT => {
                #[derive(Deserialize)]
                struct P {
                    url: String,
                    #[serde(flatten)]
                    line: crate::source_control::ReviewLine,
                    body: String,
                }
                let p: P = parse_params(params)?;
                if !p.line.valid() {
                    return Err(RpcError::BadParams(
                        "A line comment needs a file, a line from 1, LEFT or RIGHT, and a 40-character commit".into(),
                    ));
                }
                if !crate::source_control::valid_comment_body(&p.body) {
                    return Err(RpcError::BadParams("Comment must contain 1–60000 bytes".into()));
                }
                let comment = self
                    .github
                    .post_review_comment(&p.url, &p.line, &p.body)
                    .await
                    .map_err(change_request_rpc_error)?;
                RpcReply::value(&comment)
            }
            methods::REPLY_CHANGE_REQUEST_THREAD | methods::RESOLVE_CHANGE_REQUEST_THREAD => {
                #[derive(Deserialize)]
                struct P {
                    url: String,
                    thread: String,
                    #[serde(default)]
                    body: String,
                    #[serde(default)]
                    resolved: Option<bool>,
                }
                let p: P = parse_params(params)?;
                if !crate::source_control::valid_node_id(&p.thread) {
                    return Err(RpcError::BadParams("Which review thread: its id".into()));
                }
                if method == methods::REPLY_CHANGE_REQUEST_THREAD {
                    if !crate::source_control::valid_comment_body(&p.body) {
                        return Err(RpcError::BadParams("Comment must contain 1–60000 bytes".into()));
                    }
                    let comment = self
                        .github
                        .reply_to_thread(&p.url, &p.thread, &p.body)
                        .await
                        .map_err(change_request_rpc_error)?;
                    return RpcReply::value(&comment);
                }
                let resolved = p.resolved.ok_or_else(|| RpcError::BadParams("resolved: true or false".into()))?;
                let now = self
                    .github
                    .set_thread_resolved(&p.url, &p.thread, resolved)
                    .await
                    .map_err(change_request_rpc_error)?;
                RpcReply::value(&serde_json::json!({ "resolved": now }))
            }
            methods::POST_CHANGE_REQUEST_COMMENT => {
                #[derive(Deserialize)]
                struct P {
                    url: String,
                    body: String,
                }
                let p: P = parse_params(params)?;
                if p.body.trim().is_empty() || p.body.len() > 60_000 {
                    return Err(RpcError::BadParams(
                        "Comment must contain 1–60000 bytes".into(),
                    ));
                }
                let comment = self
                    .github
                    .post_comment(&p.url, &p.body)
                    .await
                    .map_err(change_request_rpc_error)?;
                RpcReply::value(&comment)
            }
            methods::GET_CHANGE_REQUEST | methods::GET_CHANGE_REQUEST_DIFF => {
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct P {
                    url: String,
                    #[serde(default)]
                    refresh: bool,
                    #[serde(default)]
                    head_ref_oid: Option<String>,
                    #[serde(default)]
                    base_ref_oid: Option<String>,
                }
                let p: P = parse_params(params)?;
                let value = self
                    .github
                    .detail_request(
                        &p.url,
                        method == methods::GET_CHANGE_REQUEST_DIFF,
                        p.refresh,
                        p.head_ref_oid.as_deref(),
                        p.base_ref_oid.as_deref(),
                    )
                    .await
                    .map_err(change_request_rpc_error)?;
                RpcReply::value(&value)
            }
            // One-shot scoped capture for the Changes pane: `branch` diffs the
            // working tree against merge-base(baseRef, HEAD); `turn` diffs the
            // turn-start tree snapshot against the current tree; anything else
            // is the plain working-tree capture.
            methods::GET_CHECKOUT_DIFF => {
                // Keep the scoped-diff future off the dispatcher's stack. The
                // per-commit path adds another nested git-capture future.
                Box::pin(async move {
                    #[derive(Deserialize)]
                    #[serde(rename_all = "camelCase")]
                    struct P {
                        cwd: String,
                        #[serde(default)]
                        mode: String,
                        base_ref: Option<String>,
                        chat_id: Option<String>,
                        commit_sha: Option<String>,
                    }
                    let p: P = parse_params(params)?;
                    let identity = self
                        .repos
                        .checkout_identity(std::path::Path::new(&p.cwd))
                        .await
                        .map_err(|e| RpcError::Failed(e.to_string()))?;
                    let root = identity.root.as_path();
                    let snapshot = match p.mode.as_str() {
                        "branch" => {
                            let base_ref = p
                                .base_ref
                                .as_deref()
                                .ok_or_else(|| RpcError::Failed("baseRef required".into()))?;
                            let base = crate::diff_sync::merge_base(root, base_ref)
                                .await
                                .map_err(|e| RpcError::Failed(e.to_string()))?;
                            crate::diff_sync::capture_diff_against(&self.repos, root, Some(&base))
                                .await
                        }
                        // One commit's own changes (History → per-commit tab):
                        // parent (or the empty tree) vs the commit itself.
                        "commit" => {
                            let sha = p
                                .commit_sha
                                .as_deref()
                                .ok_or_else(|| RpcError::Failed("commitSha required".into()))?;
                            crate::diff_sync::capture_commit_diff(&self.repos, root, sha).await
                        }
                        "turn" => {
                            let chat_id = p
                                .chat_id
                                .as_deref()
                                .ok_or_else(|| RpcError::Failed("chatId required".into()))?;
                            let snapshot = self
                                .diff_sync
                                .turn_snapshot(chat_id)
                                .filter(|s| s.root == identity.root)
                                .ok_or_else(|| RpcError::Failed("no turn recorded".into()))?;
                            crate::diff_sync::capture_turn_diff(&self.repos, root, &snapshot.tree)
                                .await
                        }
                        _ => crate::diff_sync::capture_diff(&self.repos, root).await,
                    }
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                    RpcReply::value(&nia_proto::CheckoutDiff {
                        checkout_id: identity.id,
                        device_id: self.doc_host.device_id().to_string(),
                        cwd: identity.root.to_string_lossy().to_string(),
                        patch: snapshot.patch,
                        files: snapshot.files,
                        additions: snapshot.additions,
                        deletions: snapshot.deletions,
                        truncated: snapshot.truncated,
                        checksum: snapshot.checksum,
                        updated_at: chrono::Utc::now(),
                    })
                })
                .await
            }
            methods::DISCARD_WORKING_TREE => {
                // This destructive branch performs several nested filesystem
                // futures. Box it so unrelated RPC calls do not inherit that
                // state in the already-large dispatcher stack frame.
                Box::pin(async move {
                    let p: DiscardWorkingTreeParams = parse_params(params)?;
                    let chat = self
                        .workspace
                        .chat(&p.chat_id)
                        .map_err(|e| RpcError::Failed(e.to_string()))?
                        .ok_or_else(|| RpcError::Failed("chat not found".into()))?;
                    if chat.device_id != self.doc_host.device_id() {
                        return Err(RpcError::Failed("chat is not hosted by this device".into()));
                    }
                    let cwd = chat
                        .cwd
                        .as_deref()
                        .ok_or_else(|| RpcError::Failed("chat has no checkout".into()))?;
                    let identity = self
                        .repos
                        .checkout_identity(std::path::Path::new(cwd))
                        .await
                        .map_err(|e| RpcError::Failed(e.to_string()))?;
                    if identity.id != p.checkout_id {
                        return Err(RpcError::Failed(
                            "chat checkout changed since the confirmation was opened".into(),
                        ));
                    }

                    // Refuse the mutation when any local chat on this exact
                    // checkout has a live run. We never interrupt an agent as a
                    // side effect of discarding files.
                    let chats = self.workspace.watch_chats().borrow().clone();
                    for candidate in chats {
                        if candidate.device_id != self.doc_host.device_id() {
                            continue;
                        }
                        let same_checkout =
                            if candidate.checkout_id.as_deref() == Some(identity.id.as_str()) {
                                true
                            } else if let Some(candidate_cwd) = candidate.cwd.as_deref() {
                                self.repos
                                    .checkout_identity(std::path::Path::new(candidate_cwd))
                                    .await
                                    .is_ok_and(|candidate_identity| {
                                        candidate_identity.id == identity.id
                                    })
                            } else {
                                false
                            };
                        if same_checkout
                            && self
                                .sessions
                                .session_status(&candidate.id)
                                .is_some_and(|session| {
                                    matches!(
                                        session.status,
                                        nia_proto::SessionStatus::Working
                                            | nia_proto::SessionStatus::AwaitingInput
                                    )
                                })
                        {
                            return Err(RpcError::Failed(
                                "an agent is active in this working tree".into(),
                            ));
                        }
                    }

                    let snapshot = self
                        .diff_sync
                        .discard_working_tree(&identity, &p.expected_checksum)
                        .await
                        .map_err(|e| RpcError::Failed(e.to_string()))?;
                    RpcReply::value(&serde_json::json!({
                        "ok": true,
                        "checksum": snapshot.checksum,
                    }))
                })
                .await
            }
            methods::GET_CHECKOUT_FILE_DIFF_TEXT => {
                // This branch contains several large nested async futures. Keep it
                // behind an allocation so every unrelated RPC does not carry that
                // state in `EngineRpc::handle`'s stack frame.
                Box::pin(async move {
                    let p: nia_proto::GetCheckoutFileDiffTextRequest = parse_params(params)?;
                    let identity =
                        Box::pin(self.repos.checkout_identity(std::path::Path::new(&p.cwd)))
                            .await
                            .map_err(|error| RpcError::Failed(error.to_string()))?;
                    if identity.id != p.checkout_id {
                        return Err(RpcError::Failed("checkoutId does not match cwd".into()));
                    }
                    let root = identity.root.as_path();
                    // A turn's base tree lives in the snapshot's own object
                    // store, so the snapshot rides along with its sha.
                    let mut turn_snapshot = None;
                    let (snapshot, base, target) = match p.mode.as_str() {
                        "branch" => {
                            let base_ref = p
                                .base_ref
                                .as_deref()
                                .ok_or_else(|| RpcError::Failed("baseRef required".into()))?;
                            let base = Box::pin(crate::diff_sync::merge_base(root, base_ref))
                                .await
                                .map_err(|error| RpcError::Failed(error.to_string()))?;
                            let snapshot = Box::pin(crate::diff_sync::capture_diff_against(
                                &self.repos,
                                root,
                                Some(&base),
                            ))
                            .await
                            .map_err(|error| RpcError::Failed(error.to_string()))?;
                            (snapshot, base, None)
                        }
                        "commit" => {
                            let sha = p
                                .commit_sha
                                .as_deref()
                                .ok_or_else(|| RpcError::Failed("commitSha required".into()))?;
                            let base =
                                Box::pin(crate::diff_sync::commit_diff_base(root, sha)).await;
                            let snapshot = Box::pin(crate::diff_sync::capture_commit_diff(
                                &self.repos,
                                root,
                                sha,
                            ))
                            .await
                            .map_err(|error| RpcError::Failed(error.to_string()))?;
                            (snapshot, base, Some(sha.to_string()))
                        }
                        "turn" => {
                            let chat_id = p
                                .chat_id
                                .as_deref()
                                .ok_or_else(|| RpcError::Failed("chatId required".into()))?;
                            let turn = self
                                .diff_sync
                                .turn_snapshot(chat_id)
                                .filter(|snapshot| snapshot.root == identity.root)
                                .ok_or_else(|| RpcError::Failed("no turn recorded".into()))?;
                            let snapshot = Box::pin(crate::diff_sync::capture_turn_diff(
                                &self.repos,
                                root,
                                &turn.tree,
                            ))
                            .await
                            .map_err(|error| RpcError::Failed(error.to_string()))?;
                            let base = turn.tree.tree().to_string();
                            turn_snapshot = Some(turn.tree);
                            (snapshot, base, None)
                        }
                        _ => {
                            let base = Box::pin(crate::diff_sync::working_diff_base(root))
                                .await
                                .map_err(|error| RpcError::Failed(error.to_string()))?;
                            let snapshot =
                                Box::pin(crate::diff_sync::capture_diff(&self.repos, root))
                                    .await
                                    .map_err(|error| RpcError::Failed(error.to_string()))?;
                            (snapshot, base, None)
                        }
                    };
                    let stale = || nia_proto::CheckoutFileDiffText {
                        diff_checksum: p.diff_checksum.clone(),
                        old_text: None,
                        new_text: None,
                        old_content_hash: None,
                        new_content_hash: None,
                        binary: false,
                        truncated: false,
                        stale: true,
                    };
                    if snapshot.checksum != p.diff_checksum {
                        return RpcReply::value(&stale());
                    }
                    let file = snapshot
                        .files
                        .iter()
                        .find(|file| file.path == p.path)
                        .ok_or_else(|| {
                            RpcError::Failed("path is not part of diff snapshot".into())
                        })?;
                    let pair = Box::pin(crate::diff_sync::read_diff_file_text_at(
                        root,
                        &base,
                        turn_snapshot.as_ref(),
                        target.as_deref(),
                        file,
                    ))
                    .await
                    .map_err(|error| RpcError::Failed(error.to_string()))?;
                    let current = match p.mode.as_str() {
                        "branch" => {
                            Box::pin(crate::diff_sync::capture_diff_against(
                                &self.repos,
                                root,
                                Some(&base),
                            ))
                            .await
                        }
                        "turn" => match turn_snapshot.as_ref() {
                            Some(turn) => {
                                Box::pin(crate::diff_sync::capture_turn_diff(
                                    &self.repos,
                                    root,
                                    turn,
                                ))
                                .await
                            }
                            None => Err(crate::EngineError::Other("no turn recorded".into())),
                        },
                        "commit" => {
                            let sha = p
                                .commit_sha
                                .as_deref()
                                .ok_or_else(|| RpcError::Failed("commitSha required".into()))?;
                            Box::pin(crate::diff_sync::capture_commit_diff(
                                &self.repos,
                                root,
                                sha,
                            ))
                            .await
                        }
                        _ => Box::pin(crate::diff_sync::capture_diff(&self.repos, root)).await,
                    }
                    .map_err(|error| RpcError::Failed(error.to_string()))?;
                    if current.checksum != p.diff_checksum {
                        return RpcReply::value(&stale());
                    }
                    RpcReply::value(&nia_proto::CheckoutFileDiffText {
                        diff_checksum: p.diff_checksum,
                        old_text: pair.old_text,
                        new_text: pair.new_text,
                        old_content_hash: pair.old_content_hash,
                        new_content_hash: pair.new_content_hash,
                        binary: pair.binary,
                        truncated: pair.truncated,
                        stale: false,
                    })
                })
                .await
            }
            methods::LIST_REPOS => RpcReply::value(&self.repos.list().await),
            methods::ADD_REPO => {
                #[derive(Deserialize)]
                struct P {
                    path: String,
                }
                let p: P = parse_params(params)?;
                let repo = self
                    .repos
                    .add(&p.path)
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&repo)
            }
            methods::CLONE_REPO => {
                #[derive(Deserialize)]
                struct P {
                    url: String,
                    /// Clone into `<parent>/<name>`; default `{data_dir}/repos`.
                    #[serde(default)]
                    parent: Option<String>,
                }
                let p: P = parse_params(params)?;
                let cloned = match p
                    .parent
                    .as_deref()
                    .filter(|parent| !parent.trim().is_empty())
                {
                    Some(parent) => self.repos.clone_repo_in(&p.url, parent).await,
                    None => self.repos.clone_repo(&p.url).await,
                };
                let repo = cloned.map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&repo)
            }
            methods::CREATE_REPO => {
                #[derive(Deserialize)]
                struct P {
                    name: String,
                }
                let p: P = parse_params(params)?;
                let repo = self
                    .repos
                    .create(&p.name)
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&repo)
            }
            methods::LIST_BRANCHES => {
                let p: RepoPathParams = parse_params(params)?;
                let branches = self
                    .repos
                    .branches(std::path::Path::new(&p.repo_path))
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&branches)
            }
            methods::LIST_REFS => {
                let p: RepoPathParams = parse_params(params)?;
                let refs = self
                    .repos
                    .refs(std::path::Path::new(&p.repo_path))
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&refs)
            }
            methods::LIST_GIT_HISTORY => {
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct P {
                    cwd: String,
                    #[serde(default)]
                    cursor: usize,
                    #[serde(default = "default_git_history_limit")]
                    limit: usize,
                }
                fn default_git_history_limit() -> usize {
                    crate::repos::GIT_HISTORY_DEFAULT_LIMIT
                }
                let p: P = parse_params(params)?;
                let history = self
                    .repos
                    .history(std::path::Path::new(&p.cwd), p.cursor, p.limit)
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&history)
            }
            methods::SEARCH_GIT_HISTORY => {
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct P {
                    cwd: String,
                    query: String,
                    #[serde(default)]
                    cursor: usize,
                    #[serde(default = "default_git_history_search_limit")]
                    limit: usize,
                }
                fn default_git_history_search_limit() -> usize {
                    crate::repos::GIT_HISTORY_DEFAULT_LIMIT
                }
                let p: P = parse_params(params)?;
                let history = self
                    .repos
                    .search_history(std::path::Path::new(&p.cwd), &p.query, p.cursor, p.limit)
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&history)
            }
            methods::RESOLVE_GIT_AVATARS => {
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct P {
                    cwd: String,
                    authors: Vec<GitAvatarAuthor>,
                    #[serde(default)]
                    cursor: usize,
                    #[serde(default = "default_git_avatar_limit")]
                    limit: usize,
                }
                #[derive(Deserialize)]
                struct GitAvatarAuthor {
                    sha: String,
                    email: String,
                }
                fn default_git_avatar_limit() -> usize {
                    crate::repos::GIT_HISTORY_DEFAULT_LIMIT
                }
                let p: P = parse_params(params)?;
                let authors: Vec<_> = p
                    .authors
                    .into_iter()
                    .take(crate::repos::GIT_HISTORY_MAX_LIMIT)
                    .filter(|author| author.sha.len() <= 64 && author.email.len() <= 512)
                    .map(|author| (author.sha, author.email))
                    .collect();
                let avatar_paths = self
                    .repos
                    .history_avatar_urls(std::path::Path::new(&p.cwd), &authors, p.cursor, p.limit)
                    .await;
                let mut avatars = std::collections::HashMap::new();
                for (email, path) in avatar_paths {
                    if let Ok(bytes) = tokio::fs::read(path).await {
                        avatars.insert(
                            email,
                            base64::engine::general_purpose::STANDARD.encode(bytes),
                        );
                    }
                }
                RpcReply::value(&avatars)
            }
            methods::FETCH_ALL => {
                let p: RepoPathParams = parse_params(params)?;
                self.repos
                    .fetch_all(std::path::Path::new(&p.repo_path))
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                // Remote refs are repository state too. Force the checkout
                // watchers to publish a fresh snapshot instead of waiting for
                // the repair tick (some platforms do not report packed-refs).
                self.diff_sync.sync_all();
                RpcReply::value(&serde_json::json!({ "ok": true }))
            }
            methods::SWITCH_REF => {
                let p: SwitchRefParams = parse_params(params)?;
                let branch = self
                    .repos
                    .switch_ref(std::path::Path::new(&p.repo_path), &p.ref_name)
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&serde_json::json!({ "branch": branch }))
            }
            methods::GET_WORKTREE_SETTINGS => RpcReply::value(&self.repos.worktree_settings()),
            methods::SET_WORKTREE_SETTINGS => {
                let settings: nia_proto::WorktreeSettings = parse_params(params)?;
                let status = self
                    .repos
                    .set_worktree_settings(settings)
                    .await
                    .map_err(|error| RpcError::Failed(error.to_string()))?;
                RpcReply::value(&status)
            }
            methods::LIST_FOLDERS => {
                let p: ListFoldersParams = parse_params(params)?;
                let listing = self
                    .repos
                    .list_folders(p.path)
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&listing)
            }
            methods::SEARCH_HOME_FOLDERS => {
                let request: nia_proto::SearchHomeFoldersRequest = parse_params(params)?;
                if request.query.chars().count() > 256 {
                    return Err(RpcError::BadParams(
                        "SearchHomeFolders query must not exceed 256 characters".into(),
                    ));
                }
                let limit = request
                    .limit
                    .map_or(crate::repos::HOME_FOLDER_RESULTS, usize::from)
                    .min(crate::repos::HOME_FOLDER_MAX_RESULTS);
                let result = self
                    .repos
                    .search_home_folders(request.query, limit)
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&result)
            }
            methods::RELEASE_HOME_FOLDER_SEARCH => {
                self.repos.release_home_folder_search();
                RpcReply::value(&serde_json::json!({}))
            }
            methods::SCAN_LOCAL_PROJECTS => {
                let result = crate::project_scan::scan()
                    .await
                    .map_err(|error| RpcError::Failed(error.to_string()))?;
                RpcReply::value(&result)
            }
            methods::LIST_DRIVES => {
                let drives = self
                    .repos
                    .list_drives()
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&nia_proto::DriveListing { drives })
            }
            methods::SEARCH_FILES => {
                let p: FileSearchParams = parse_params(params)?;
                if p.query.chars().count() > 256 {
                    return Err(RpcError::BadParams(
                        "SearchFiles query must not exceed 256 characters".into(),
                    ));
                }
                let matches = tokio::time::timeout(FILE_SEARCH_RPC_TIMEOUT, async {
                    let root = self.file_search_root(&p).await?;
                    let featured_paths = p
                        .chat_id
                        .as_deref()
                        .filter(|_| p.query.is_empty())
                        .map(|chat_id| self.featured_file_paths(chat_id))
                        .unwrap_or_default();
                    self.repos
                        .search_files(root, p.query, featured_paths)
                        .await
                        .map_err(|e| RpcError::Failed(e.to_string()))
                })
                .await
                .map_err(|_| RpcError::Failed("file search timed out".into()))??;
                RpcReply::value(&matches)
            }
            methods::LIST_WORKSPACE_DIRECTORY => {
                let request: nia_proto::ListWorkspaceDirectoryRequest = parse_params(params)?;
                let page = tokio::time::timeout(
                    crate::workspace_files::WORKSPACE_FILE_RPC_TIMEOUT,
                    self.workspace_files.list_directory(request),
                )
                .await
                .map_err(|_| RpcError::Failed("workspace directory listing timed out".into()))?
                .map_err(RpcError::from)?;
                RpcReply::value(&page)
            }
            methods::SEARCH_WORKSPACE_FILES => {
                let request: nia_proto::SearchWorkspaceFilesRequest = parse_params(params)?;
                let matches = tokio::time::timeout(
                    crate::workspace_files::WORKSPACE_FILE_RPC_TIMEOUT,
                    self.workspace_files.search(request),
                )
                .await
                .map_err(|_| RpcError::Failed("workspace file search timed out".into()))?
                .map_err(RpcError::from)?;
                RpcReply::value(&matches)
            }
            methods::SEARCH_WORKSPACE_CONTENT => {
                let request: nia_proto::SearchWorkspaceContentRequest = parse_params(params)?;
                let result = tokio::time::timeout(
                    crate::workspace_files::WORKSPACE_FILE_RPC_TIMEOUT,
                    self.workspace_files.search_content(request),
                )
                .await
                .map_err(|_| RpcError::Failed("workspace content search timed out".into()))?
                .map_err(RpcError::from)?;
                RpcReply::value(&result)
            }
            methods::SEARCH_SESSION_CONTENT => {
                let request: nia_proto::SearchSessionContentRequest = parse_params(params)?;
                let query = request.query;
                if query.trim().is_empty() {
                    return Err(RpcError::Failed("query must not be empty".into()));
                }
                if query.chars().count() > crate::session_search::MAX_QUERY_CHARS {
                    return Err(RpcError::Failed(
                        "query must not exceed 256 characters".into(),
                    ));
                }
                let limit = usize::from(
                    request
                        .limit
                        .unwrap_or(crate::session_search::DEFAULT_LIMIT)
                        .clamp(1, crate::session_search::MAX_LIMIT),
                );
                // Only this device's chats: their transcripts are the ones
                // saved here (a peer's are searched on the peer).
                let device = self.workspace.device_id().to_string();
                let chats: Vec<(String, String)> = self
                    .workspace
                    .read_chats()
                    .map_err(|error| RpcError::Failed(error.to_string()))?
                    .into_iter()
                    .filter(|chat| chat.device_id == device)
                    .map(|chat| (chat.id, chat.title.unwrap_or_default()))
                    .collect();
                let store = self.doc_host.store().clone();
                let result = tokio::task::spawn_blocking(move || {
                    crate::session_search::search_chats(&store, &chats, &query, limit)
                })
                .await
                .map_err(|_| RpcError::Failed("session content search failed".into()))?;
                RpcReply::value(&result)
            }
            methods::WARM_WORKSPACE_SEARCH => {
                let request: nia_proto::WarmWorkspaceSearchRequest = parse_params(params)?;
                let result = tokio::time::timeout(
                    crate::workspace_files::WORKSPACE_FILE_RPC_TIMEOUT,
                    self.workspace_files.warm_search(request),
                )
                .await
                .map_err(|_| RpcError::Failed("workspace search warm-up timed out".into()))?
                .map_err(RpcError::from)?;
                RpcReply::value(&result)
            }
            methods::READ_WORKSPACE_IMAGE => {
                let request: nia_proto::ReadWorkspaceImageRequest = parse_params(params)?;
                let chunk = tokio::time::timeout(
                    crate::workspace_files::WORKSPACE_FILE_RPC_TIMEOUT,
                    self.workspace_files.read_image(request),
                )
                .await
                .map_err(|_| RpcError::Failed("Workspace image read timed out".into()))?
                .map_err(RpcError::from)?;
                RpcReply::value(&chunk)
            }
            methods::READ_WORKSPACE_FILE => {
                let request: nia_proto::ReadWorkspaceFileRequest = parse_params(params)?;
                let file = tokio::time::timeout(
                    crate::workspace_files::WORKSPACE_FILE_RPC_TIMEOUT,
                    self.workspace_files.read_file(request),
                )
                .await
                .map_err(|_| RpcError::Failed("workspace file read timed out".into()))?
                .map_err(RpcError::from)?;
                RpcReply::value(&file)
            }
            methods::DELETE_WORKSPACE_ENTRY => {
                let request: nia_proto::DeleteWorkspaceEntryRequest = parse_params(params)?;
                let outcome = self
                    .workspace_files
                    .delete_entry(request)
                    .await
                    .map_err(RpcError::from)?;
                RpcReply::value(&outcome)
            }
            methods::MOVE_WORKSPACE_ENTRY => {
                let request: nia_proto::MoveWorkspaceEntryRequest = parse_params(params)?;
                let outcome = self
                    .workspace_files
                    .move_entry(request)
                    .await
                    .map_err(RpcError::from)?;
                RpcReply::value(&outcome)
            }
            methods::CREATE_WORKSPACE_ENTRY => {
                let request: nia_proto::CreateWorkspaceEntryRequest = parse_params(params)?;
                let outcome = self
                    .workspace_files
                    .create_entry(request)
                    .await
                    .map_err(RpcError::from)?;
                RpcReply::value(&outcome)
            }
            methods::WRITE_WORKSPACE_FILE => {
                let request: nia_proto::WriteWorkspaceFileRequest = parse_params(params)?;
                let outcome = tokio::time::timeout(
                    crate::workspace_files::WORKSPACE_FILE_RPC_TIMEOUT,
                    self.workspace_files.write_file(request),
                )
                .await
                .map_err(|_| RpcError::Failed("workspace file write timed out".into()))?
                .map_err(RpcError::from)?;
                RpcReply::value(&outcome)
            }
            methods::WATCH_WORKSPACE_FILES => {
                let request: nia_proto::WatchWorkspaceFilesRequest = parse_params(params)?;
                let subscription = self
                    .workspace_files
                    .watch_files(request)
                    .await
                    .map_err(RpcError::from)?;
                let stream = futures::stream::unfold(subscription, |mut subscription| async move {
                    let changes = subscription.recv().await?;
                    let value = serde_json::to_value(changes).ok()?;
                    Some((value, subscription))
                });
                Ok(RpcReply::Stream(stream.boxed()))
            }
            methods::CREATE_WORKTREE => {
                let p: CreateWorktreeParams = parse_params(params)?;
                let setup_space = match p.space_id.as_deref() {
                    Some(space_id) => {
                        let space = self.local_project_action_space(space_id)?;
                        let space_root = std::fs::canonicalize(&space.path)
                            .map_err(|_| RpcError::Failed("Project root is unavailable".into()))?;
                        let repo_root = std::fs::canonicalize(&p.repo_path).map_err(|_| {
                            RpcError::Failed("Worktree repository is unavailable".into())
                        })?;
                        if space_root != repo_root {
                            return Err(RpcError::Failed(
                                "Worktree repository does not match project space".into(),
                            ));
                        }
                        Some((space, space_root))
                    }
                    None => None,
                };
                let worktree = self
                    .repos
                    .create_worktree(std::path::Path::new(&p.repo_path), &p.branch)
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                let mut outcome = CreateWorktreeOutcome {
                    worktree,
                    setup_action: None,
                    setup_error: None,
                };
                if let Some((space, project_root)) = setup_space {
                    match self
                        .project_actions
                        .setup_action(&space.id, std::path::Path::new(&space.path))
                    {
                        Ok(Some(action)) => {
                            let worktree_root = std::fs::canonicalize(&outcome.worktree.path)
                                .unwrap_or_else(|_| outcome.worktree.path.clone().into());
                            match crate::project_actions::launch_project_setup_action(
                                &self.terminals,
                                &action,
                                &project_root,
                                &worktree_root,
                                80,
                                24,
                            ) {
                                Ok(run) => outcome.setup_action = Some(run),
                                Err(err) => {
                                    tracing::warn!(
                                        space_id = %space.id,
                                        worktree = %outcome.worktree.path,
                                        error = %err,
                                        "failed to start project setup Action"
                                    );
                                    outcome.setup_error = Some(err.to_string());
                                }
                            }
                        }
                        Ok(None) => {}
                        Err(err) => {
                            tracing::warn!(
                                space_id = %space.id,
                                error = %err,
                                "failed to resolve project setup Action"
                            );
                            outcome.setup_error = Some(err.to_string());
                        }
                    }
                }
                RpcReply::value(&outcome)
            }
            methods::DELETE_WORKTREE => {
                let p: DeleteWorktreeParams = parse_params(params)?;
                self.repos
                    .delete_worktree(
                        std::path::Path::new(&p.repo_path),
                        std::path::Path::new(&p.worktree_path),
                    )
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&serde_json::json!({ "ok": true }))
            }
            methods::GET_WORKTREE_CLEANUP => {
                let Some(cleanup) = self.worktree_cleanup.clone() else {
                    return Err(RpcError::Failed(
                        "the worktree cleanup is not available here".into(),
                    ));
                };
                RpcReply::value(&cleanup.status().await)
            }
            methods::SET_WORKTREE_CLEANUP => {
                #[derive(Deserialize)]
                struct SetWorktreeCleanupParams {
                    settings: nia_proto::WorktreeCleanupSettings,
                }
                let p: SetWorktreeCleanupParams = parse_params(params)?;
                let Some(cleanup) = self.worktree_cleanup.clone() else {
                    return Err(RpcError::Failed(
                        "the worktree cleanup is not available here".into(),
                    ));
                };
                let status = cleanup
                    .set(p.settings)
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&status)
            }
            methods::PREVIEW_WORKTREE_CLEANUP => {
                #[derive(Deserialize)]
                struct PreviewWorktreeCleanupParams {
                    rule: Option<String>,
                    /// Every worktree, not only the ones a rule matches (the
                    /// manual list, where a person picks).
                    #[serde(default)]
                    all: bool,
                }
                let p: PreviewWorktreeCleanupParams = parse_params(params)?;
                let Some(cleanup) = self.worktree_cleanup.clone() else {
                    return Err(RpcError::Failed(
                        "the worktree cleanup is not available here".into(),
                    ));
                };
                let rule = p.rule.as_deref().and_then(nia_proto::WorktreeCleanupRule::parse);
                let preview = cleanup
                    .preview(rule, p.all)
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&preview)
            }
            methods::RUN_WORKTREE_CLEANUP => {
                #[derive(Deserialize)]
                struct RunWorktreeCleanupParams {
                    rule: Option<String>,
                }
                let p: RunWorktreeCleanupParams = parse_params(params)?;
                let Some(cleanup) = self.worktree_cleanup.clone() else {
                    return Err(RpcError::Failed(
                        "the worktree cleanup is not available here".into(),
                    ));
                };
                let rule = p.rule.as_deref().and_then(nia_proto::WorktreeCleanupRule::parse);
                let result = cleanup
                    .run(rule)
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&result)
            }
            methods::DELETE_WORKTREES => {
                #[derive(Deserialize)]
                struct DeleteWorktreesParams {
                    paths: Vec<String>,
                    #[serde(default)]
                    force: bool,
                }
                let p: DeleteWorktreesParams = parse_params(params)?;
                let Some(cleanup) = self.worktree_cleanup.clone() else {
                    return Err(RpcError::Failed(
                        "the worktree cleanup is not available here".into(),
                    ));
                };
                let result = cleanup
                    .delete_worktrees(p.paths, p.force)
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&result)
            }
            methods::LIST_PROJECT_ACTIONS => {
                let p: ListProjectActionsParams = parse_params(params)?;
                let space = self.local_project_action_space(&p.space_id)?;
                let actions = self.project_actions.clone();
                // Snapshots discover repository files; keep all filesystem work
                // (including mutation persistence below) off the async worker.
                let snapshot = tokio::task::spawn_blocking(move || {
                    actions.snapshot(&space.id, std::path::Path::new(&space.path))
                })
                .await
                .map_err(|err| RpcError::Failed(err.to_string()))?
                .map_err(|err| RpcError::Failed(err.to_string()))?;
                RpcReply::value(&snapshot)
            }
            methods::UPSERT_PROJECT_ACTION => {
                let p: UpsertProjectActionParams = parse_params(params)?;
                let space = self.local_project_action_space(&p.space_id)?;
                let actions = self.project_actions.clone();
                let snapshot = tokio::task::spawn_blocking(move || {
                    actions.upsert(
                        &space.id,
                        std::path::Path::new(&space.path),
                        p.action_id.as_deref(),
                        p.action,
                    )
                })
                .await
                .map_err(|err| RpcError::Failed(err.to_string()))?
                .map_err(|err| RpcError::Failed(err.to_string()))?;
                RpcReply::value(&snapshot)
            }
            methods::DELETE_PROJECT_ACTION => {
                let p: DeleteProjectActionParams = parse_params(params)?;
                let space = self.local_project_action_space(&p.space_id)?;
                let actions = self.project_actions.clone();
                let snapshot = tokio::task::spawn_blocking(move || {
                    actions.delete(&space.id, std::path::Path::new(&space.path), &p.action_id)
                })
                .await
                .map_err(|err| RpcError::Failed(err.to_string()))?
                .map_err(|err| RpcError::Failed(err.to_string()))?;
                RpcReply::value(&snapshot)
            }
            methods::RUN_PROJECT_ACTION => {
                let p: RunProjectActionParams = parse_params(params)?;
                let space = self.local_project_action_space(&p.space_id)?;
                let chat = self
                    .workspace
                    .chat(&p.chat_id)
                    .map_err(|err| RpcError::Failed(err.to_string()))?
                    .ok_or_else(|| RpcError::Failed("Project chat not found".into()))?;
                if chat.device_id != self.doc_host.device_id() {
                    return Err(RpcError::Failed(
                        "Project chat belongs to another device".into(),
                    ));
                }
                if chat.space_id.as_deref() != Some(space.id.as_str()) {
                    return Err(RpcError::Failed(
                        "Project chat belongs to another space".into(),
                    ));
                }
                let cwd = chat
                    .cwd
                    .map(std::path::PathBuf::from)
                    .ok_or_else(|| RpcError::Failed("Project chat has no checkout".into()))?;
                let checkout = self
                    .repos
                    .workspace_checkout(std::path::Path::new(&space.path), &cwd)
                    .await
                    .ok_or_else(|| {
                        RpcError::Failed("Project chat checkout is unavailable".into())
                    })?;
                let project_root = std::fs::canonicalize(&space.path)
                    .map_err(|_| RpcError::Failed("Project root is unavailable".into()))?;
                let action = self
                    .project_actions
                    .action(&space.id, std::path::Path::new(&space.path), &p.action_id)
                    .map_err(|err| RpcError::Failed(err.to_string()))?
                    .ok_or_else(|| RpcError::Failed("Project action not found".into()))?;
                let run = crate::project_actions::launch_project_action(
                    &self.terminals,
                    &action,
                    &project_root,
                    &checkout,
                    p.cols,
                    p.rows,
                )
                .map_err(|err| RpcError::Failed(err.to_string()))?;
                self.terminals
                    .associate_chat(&run.terminal.id, &p.chat_id)
                    .map_err(|err| RpcError::Failed(err.to_string()))?;
                RpcReply::value(&run)
            }
            methods::OPEN_TERMINAL => {
                let p: OpenTerminalParams = parse_params(params)?;
                // Prefer an explicit real path (new-chat canvas has no row
                // yet). `space-canvas:{spaceId}` names the selected project
                // so a missing/tilde cwd still lands in that folder. Only a
                // chat this device runs lends its folder and takes the
                // terminal (its activity rides that chat's session row,
                // which only its host writes), as for a project action.
                let hosted = self
                    .workspace
                    .chat(&p.chat_id)
                    .ok()
                    .flatten()
                    .filter(|chat| chat.device_id == self.doc_host.device_id());
                let chat_cwd = hosted.as_ref().and_then(|chat| chat.cwd.clone());
                // Likewise only a project made on this device: another's
                // folder is a path there.
                let space_cwd = canvas_space_id(&p.chat_id).and_then(|space_id| {
                    self.workspace
                        .space(space_id)
                        .ok()
                        .flatten()
                        .filter(|space| space.device_id == self.doc_host.device_id())
                        .map(|space| space.path)
                });
                let cwd = resolve_open_terminal_cwd(
                    p.cwd,
                    chat_cwd,
                    space_cwd,
                    &self.repos.scratch_root(),
                )
                .map_err(|error| RpcError::Failed(error.to_string()))?;
                let session = self
                    .terminals
                    .open(&cwd, p.cols, p.rows)
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                if hosted.is_some() {
                    self.terminals
                        .associate_chat(&session.id, &p.chat_id)
                        .map_err(|e| RpcError::Failed(e.to_string()))?;
                }
                RpcReply::value(&session)
            }
            methods::SUBSCRIBE_TERMINAL => {
                let p: SubscribeTerminalParams = parse_params(params)?;
                let rx = self
                    .terminals
                    .subscribe_viewer(&p.terminal_id, p.after_seq, !p.host_replies)
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                let stream = futures::stream::unfold(rx, |mut rx| async move {
                    let event = rx.recv().await?;
                    let value = serde_json::to_value(&event).ok()?;
                    Some((value, rx))
                });
                Ok(RpcReply::Stream(stream.boxed()))
            }
            methods::WRITE_TERMINAL => {
                let p: WriteTerminalParams = parse_params(params)?;
                match (p.client_id, p.input_seq) {
                    (Some(client), Some(seq)) => {
                        let bytes = base64::engine::general_purpose::STANDARD
                            .decode(&p.data)
                            .unwrap_or_else(|_| p.data.into_bytes());
                        self.terminals
                            .write_sequenced(&p.terminal_id, &client, seq, &bytes)
                            .map(|_| ())
                    }
                    _ => self.terminals.write(&p.terminal_id, &p.data),
                }
                .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&serde_json::json!({ "ok": true }))
            }
            methods::RESIZE_TERMINAL => {
                let p: ResizeTerminalParams = parse_params(params)?;
                self.terminals
                    .resize(&p.terminal_id, p.cols, p.rows)
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&serde_json::json!({ "ok": true }))
            }
            methods::CLOSE_TERMINAL => {
                let p: TerminalIdParams = parse_params(params)?;
                self.terminals
                    .close(&p.terminal_id)
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&serde_json::json!({ "ok": true }))
            }
            methods::RUN_COMMAND => {
                let p: RunCommandParams = parse_params(params)?;
                // Its chat's folder by default, when the chat runs here.
                let chat_cwd = p
                    .chat_id
                    .as_deref()
                    .and_then(|chat| self.workspace.chat(chat).ok().flatten())
                    .filter(|chat| chat.device_id == self.doc_host.device_id())
                    .and_then(|chat| chat.cwd);
                let cwd =
                    resolve_open_terminal_cwd(p.cwd, chat_cwd, None, &self.repos.scratch_root())
                        .map_err(RpcError::Failed)?;
                if p.background {
                    let started = self
                        .commands
                        .start(&cwd, &p.command, p.chat_id.as_deref())
                        .map_err(RpcError::Failed)?;
                    if let Ok(value) = serde_json::to_value(&started) {
                        self.show_command(None, &value);
                    }
                    return RpcReply::value(&started);
                }
                let timeout = p
                    .timeout_ms
                    .map(Duration::from_millis)
                    .unwrap_or(crate::commands::DEFAULT_TIMEOUT);
                let outcome = self
                    .commands
                    .run(&cwd, &p.command, timeout)
                    .await
                    .map_err(RpcError::Failed)?;
                RpcReply::value(&outcome)
            }
            methods::READ_COMMAND_OUTPUT => {
                let p: CommandIdParams = parse_params(params)?;
                if p.tail {
                    return RpcReply::value(&self.commands.tail(&p.id).map_err(RpcError::Failed)?);
                }
                RpcReply::value(&self.commands.read(&p.id).map_err(RpcError::Failed)?)
            }
            methods::STOP_COMMAND => {
                let p: CommandIdParams = parse_params(params)?;
                RpcReply::value(&self.commands.stop(&p.id).await.map_err(RpcError::Failed)?)
            }
            methods::LIST_BACKGROUND_COMMANDS => {
                let chat = params.get("chatId").and_then(|c| c.as_str());
                RpcReply::value(&self.commands.list(chat))
            }
            methods::WATCH_BACKGROUND_COMMANDS => {
                let chat = params
                    .get("chatId")
                    .and_then(|c| c.as_str())
                    .unwrap_or_default();
                Ok(RpcReply::Stream(self.commands.watch(chat.to_owned())))
            }
            methods::TERMINAL_STATUS => {
                let p: TerminalIdParams = parse_params(params)?;
                let status = self
                    .terminals
                    .status(&p.terminal_id)
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&status)
            }
            methods::LIST_TERMINALS => {
                let chat = params.get("chatId").and_then(|c| c.as_str());
                RpcReply::value(&self.terminals.list(chat))
            }
            methods::READ_TERMINAL => {
                let p: ReadTerminalParams = parse_params(params)?;
                let log = self
                    .terminals
                    .read(&p.terminal_id, p.lines)
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&log)
            }
            methods::LIST_AGENT_ACCOUNTS => {
                let p: ListAgentAccountsParams = parse_params(params)?;
                let snapshot = self
                    .agent_accounts
                    .list(p.force_usage.unwrap_or(false))
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&snapshot)
            }
            methods::ACTIVATE_AGENT_ACCOUNT => {
                self.voice.retire();
                let p: AgentAccountParams = parse_params(params)?;
                let snapshot = self
                    .agent_accounts
                    .activate(p.harness, &p.account_id)
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&snapshot)
            }
            methods::FORGET_AGENT_ACCOUNT => {
                self.voice.retire();
                let p: AgentAccountParams = parse_params(params)?;
                let snapshot = self
                    .agent_accounts
                    .forget(p.harness, &p.account_id)
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&snapshot)
            }
            methods::ADD_AGENT_API_KEY => {
                // (Never `parse_params`'s error: it can quote the input.)
                let p: AddAgentApiKeyParams = serde_json::from_value(params)
                    .map_err(|_| RpcError::BadParams("expected {harness, provider, key}".into()))?;
                if p
                    .target_device_id
                    .as_deref()
                    .is_some_and(|target| !target.is_empty() && target != self.doc_host.device_id())
                {
                    return Err(RpcError::Failed(
                        "API keys are added on the device that runs the agent — open Nia there."
                            .into(),
                    ));
                }
                let snapshot = self
                    .agent_accounts
                    .add_api_key(p.harness, &p.provider, &p.key, p.name.as_deref())
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&snapshot)
            }
            methods::RENAME_AGENT_ACCOUNT => {
                let p: RenameAgentAccountParams = parse_params(params)?;
                let snapshot = self
                    .agent_accounts
                    .rename_account(p.harness, &p.account_id, &p.name)
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&snapshot)
            }
            methods::CONSUME_CODEX_RESET_CREDIT => {
                let p: ConsumeCodexResetCreditParams = parse_params(params)?;
                let outcome = self
                    .agent_accounts
                    .consume_codex_reset_credit(&p.account_id, &p.credit_id, &p.idempotency_key)
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&outcome)
            }
            methods::START_AGENT_LOGIN => {
                let p: StartAgentLoginParams = parse_params(params)?;
                // A requester naming this device is no remote login at all:
                // publishing a callback route for ourselves would be a no-op
                // at best, so never register one.
                let own_id = self.doc_host.device_id();
                let requester = p
                    .requester_device_id
                    .as_deref()
                    .filter(|requester| !requester.is_empty() && *requester != own_id);
                let start = self
                    .agent_accounts
                    .start_login_with(p.harness, p.provider.as_deref(), requester)
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&start)
            }
            methods::RELAY_AGENT_LOGIN_CALLBACK => {
                #[derive(serde::Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct Params {
                    login_id: String,
                    requester_device_id: String,
                    path: String,
                }
                let p: Params = parse_params(params)?;
                let relayed = self
                    .agent_accounts
                    .relay_callback(&p.login_id, &p.requester_device_id, &p.path)
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&relayed)
            }
            methods::COMPLETE_AGENT_LOGIN => {
                let p: CompleteAgentLoginParams = parse_params(params)?;
                let snapshot = self
                    .agent_accounts
                    .complete_login(&p.login_id, &p.code)
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&snapshot)
            }
            methods::POLL_AGENT_LOGIN => {
                let p: LoginIdParams = parse_params(params)?;
                let poll = self
                    .agent_accounts
                    .poll_login(&p.login_id)
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&poll)
            }
            methods::CANCEL_AGENT_LOGIN => {
                let p: LoginIdParams = parse_params(params)?;
                self.agent_accounts.cancel_login(&p.login_id);
                RpcReply::value(&serde_json::json!({ "ok": true }))
            }
            methods::UPLOAD_CHUNK => {
                let p: UploadChunkParams = parse_params(params)?;
                self.uploads
                    .append(&p.upload_id, &p.data, p.seq)
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&serde_json::json!({ "ok": true }))
            }
            methods::UPLOAD_COMMIT => {
                let p: UploadCommitParams = parse_params(params)?;
                let path = self
                    .uploads
                    .commit(&p.upload_id, &p.file_name)
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                // Bytes just landed on this device: any command deferred on
                // them (queued-attachment refs) is executable NOW.
                self.doc_host.kick_drains();
                RpcReply::value(&serde_json::json!({ "path": path }))
            }
            methods::READ_ATTACHMENT_CHUNK => {
                let p: ReadAttachmentChunkParams = parse_params(params)?;
                // Path jail: the uploads dir plus every workspace-known chat cwd.
                let roots: Vec<std::path::PathBuf> = self
                    .workspace
                    .read_chats()
                    .unwrap_or_default()
                    .into_iter()
                    .filter_map(|chat| chat.cwd)
                    .map(std::path::PathBuf::from)
                    .collect();
                let uploads = self.uploads.clone();
                let chunk = tokio::task::spawn_blocking(move || {
                    uploads.read_chunk(&p.path, p.offset, &roots)
                })
                .await
                .map_err(|e| RpcError::Failed(e.to_string()))?
                .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&chunk)
            }
            methods::READ_CHAT_IMAGE_CHUNK => {
                let p: ReadChatImageChunkParams = parse_params(params)?;
                let (folder, uploads_root) = self.chat_image_sources(&p.chat_id)?;
                // A synced reply may name the uploads path of the device that
                // wrote it; the same upload usually exists here under the same
                // name, and `local_copy` maps it into this host's uploads dir.
                let path = self.uploads.local_copy(&p.path).unwrap_or(p.path);
                let chunk = tokio::task::spawn_blocking(move || {
                    crate::uploads::read_chat_image_chunk(
                        &path,
                        p.offset,
                        folder.as_deref().unwrap_or(&uploads_root),
                        Some(&uploads_root),
                    )
                })
                .await
                .map_err(|e| RpcError::Failed(e.to_string()))?
                .map_err(|e| RpcError::BadParams(e.to_string()))?;
                RpcReply::value(&chunk)
            }
            methods::READ_TOOL_OUTPUT => {
                let p: ReadToolOutputParams = parse_params(params)?;
                // Only the host has the journal; the same chat check as a
                // reply's pictures (`chat_image_sources`). A subagent's doc is
                // its root chat's.
                let chat_id = crate::tool_output::journal_chat(&p.chat_id);
                let chat = self
                    .workspace
                    .chat(chat_id)
                    .map_err(|e| RpcError::Failed(e.to_string()))?
                    .ok_or_else(|| RpcError::BadParams("chat not found".into()))?;
                if chat.device_id != self.doc_host.device_id() {
                    return Err(RpcError::BadParams("chat belongs to another device".into()));
                }
                use crate::tool_output::ToolOutputError as E;
                let chunk = self
                    .sessions
                    .read_tool_output(&p.chat_id, &p.tool_id, p.execution_key.as_deref(), p.offset)
                    .await
                    .map_err(|e| match e {
                        E::NotACommand | E::BadOffset => RpcError::BadParams(e.to_string()),
                        // Stable codes: a client words these for its reader.
                        E::NotAvailable => RpcError::Capability(
                            capability_errors::TOOL_OUTPUT_UNAVAILABLE.into(),
                        ),
                        E::NotFinished => RpcError::Capability(
                            capability_errors::TOOL_OUTPUT_NOT_FINISHED.into(),
                        ),
                        E::Journal(err) => RpcError::Failed(err.to_string()),
                    })?;
                RpcReply::value(&chunk)
            }
            methods::PUBLISH_VISUAL => {
                let p: PublishVisualParams = parse_params(params)?;
                let title: String = p
                    .title
                    .trim()
                    .chars()
                    .take(nia_proto::VISUAL_MAX_TITLE_CHARS)
                    .collect();
                if title.is_empty() {
                    return Err(RpcError::BadParams("title is empty".into()));
                }
                if p.script.trim().is_empty() || p.script.len() > nia_proto::VISUAL_MAX_BYTES {
                    return Err(RpcError::BadParams(format!(
                        "script must be 1 to {} bytes",
                        nia_proto::VISUAL_MAX_BYTES
                    )));
                }
                // Before decoding and storing anything (checked again below).
                if !self.sessions.has_run(&p.chat_id) {
                    return Err(no_turn_for_visual());
                }
                let id = format!("v:{}", crate::new_id());
                let assets = decode_visual_assets(&p.assets)?;
                // Run the script the way the desktop will (setup, render,
                // every draw, every control) before anyone sees it, so the
                // agent gets its errors with line numbers and can fix them.
                let uploads = self.uploads.clone();
                let (stored_id, script) = (id.clone(), p.script);
                let (path, report) = tokio::task::spawn_blocking(move || {
                    let files = nia_visual::Assets::new(
                        assets
                            .iter()
                            .map(|(name, bytes)| (name.clone(), bytes.as_slice().into()))
                            .collect(),
                    );
                    let checked = nia_visual::check_with_assets(
                        &script,
                        nia_visual::seed_for(&stored_id),
                        files,
                    );
                    let report = checked
                        .map_err(|e| RpcError::BadParams(format!("visual script failed: {e}")))?;
                    // Assets first: a script is only ever found with its files.
                    uploads
                        .store_visual_assets(&stored_id, &assets)
                        .map_err(|e| RpcError::Failed(e.to_string()))?;
                    let path = uploads.store_visual(&stored_id, &script).map_err(|e| {
                        uploads.remove_visual(&stored_id);
                        RpcError::Failed(e.to_string())
                    })?;
                    Ok::<_, RpcError>((path, report))
                })
                .await
                .map_err(|e| RpcError::Failed(e.to_string()))??;
                let event = AgentEvent::Visual {
                    id: id.clone(),
                    path: path.clone(),
                    title: title.clone(),
                };
                if !self.sessions.inject_event(&p.chat_id, event) {
                    self.uploads.remove_visual(&id);
                    return Err(no_turn_for_visual());
                }
                RpcReply::value(&serde_json::json!({
                    "id": id,
                    "title": title,
                    "checkedInteractions": report.interactions,
                    "printed": report.logs,
                }))
            }
            methods::PUBLISH_IMAGE => {
                use base64::Engine as _;
                let p: PublishImageParams = parse_params(params)?;
                if !self.sessions.has_run(&p.chat_id) {
                    return Err(no_turn_for("show_image"));
                }
                // Bounded before decoding: base64 is 4 bytes per 3.
                if p.data.len() > nia_proto::IMAGE_MAX_BYTES.div_ceil(3) * 4 {
                    return Err(RpcError::BadParams(format!(
                        "an image is at most {} MB",
                        nia_proto::IMAGE_MAX_BYTES / (1024 * 1024)
                    )));
                }
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(&p.data)
                    .map_err(|e| RpcError::BadParams(format!("image data is not base64: {e}")))?;
                let id = format!("img:{}", crate::new_id());
                let uploads = self.uploads.clone();
                let (stored_id, name) = (id.clone(), p.name);
                let image = tokio::task::spawn_blocking(move || {
                    uploads.store_shown_image(&stored_id, &name, &bytes)
                })
                .await
                .map_err(|e| RpcError::Failed(e.to_string()))?
                .map_err(|e| RpcError::BadParams(e.to_string()))?;
                let event = AgentEvent::GeneratedImage {
                    id: id.clone(),
                    path: image.path.clone(),
                    name: image.name.clone(),
                    mime_type: image.mime_type.clone(),
                };
                if !self.sessions.inject_event(&p.chat_id, event) {
                    let _ = std::fs::remove_file(&image.path);
                    return Err(no_turn_for("show_image"));
                }
                RpcReply::value(&serde_json::json!({
                    "id": id,
                    "name": image.name,
                    "mimeType": image.mime_type,
                    "bytes": image.size,
                }))
            }
            methods::FETCH_TOOL_BLOB => {
                let p: FetchToolBlobParams = parse_params(params)?;
                let text = self
                    .doc_host
                    .fetch_tool_blob(&p.blob_ref)
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&serde_json::json!({ "text": text }))
            }
            other => Err(RpcError::UnknownMethod(other.to_string())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// No warm start for an agent known to be signed out; one whose logins
    /// aren't known yet, or that signs in from the environment, still gets it.
    #[test]
    fn a_new_chat_starts_early_only_for_an_agent_not_known_signed_out() {
        use nia_proto::HarnessId;
        let snapshot = |accounts: serde_json::Value| -> nia_proto::AgentAccountsSnapshot {
            serde_json::from_value(serde_json::json!({ "accounts": accounts, "warnings": [] }))
                .unwrap()
        };
        let none = |_: &str| false;
        let signed_out = snapshot(serde_json::json!([]));
        let claude_in =
            snapshot(serde_json::json!([{ "id": "a", "harness": "claude-code", "active": true }]));
        let claude_saved =
            snapshot(serde_json::json!([{ "id": "a", "harness": "claude-code", "active": false }]));
        // No login listed, none in the environment: signed out.
        assert!(warm_signed_out(Some(&signed_out), HarnessId::ClaudeCode, none));
        assert!(warm_signed_out(Some(&signed_out), HarnessId::Codex, none));
        // A saved login that isn't the live one doesn't sign the CLI in.
        assert!(warm_signed_out(Some(&claude_saved), HarnessId::ClaudeCode, none));
        // A live login, or a key the CLI reads from the environment.
        assert!(!warm_signed_out(Some(&claude_in), HarnessId::ClaudeCode, none));
        assert!(!warm_signed_out(Some(&signed_out), HarnessId::ClaudeCode, |n| n
            == "ANTHROPIC_API_KEY"));
        assert!(!warm_signed_out(Some(&signed_out), HarnessId::Codex, |n| n == "OPENAI_API_KEY"));
        // Never listed yet: unknown, not signed out.
        assert!(!warm_signed_out(None, HarnessId::ClaudeCode, none));
        // An agent whose logins aren't tracked here.
        assert!(!warm_signed_out(Some(&signed_out), HarnessId::Opencode, none));
    }

    /// What a viewport does with a keyed list frame: the list it shows after.
    fn apply_frame(list: &[serde_json::Value], frame: &serde_json::Value, key: &str) -> Vec<serde_json::Value> {
        if let Some(whole) = frame.as_array() {
            return whole.clone();
        }
        let id = |row: &serde_json::Value| row[key].as_str().unwrap_or_default().to_owned();
        let removed: Vec<&str> = frame["removed"].as_array().unwrap().iter().filter_map(|k| k.as_str()).collect();
        let mut rows: Vec<serde_json::Value> = list.iter().filter(|row| !removed.contains(&id(row).as_str())).cloned().collect();
        for row in frame["changed"].as_array().unwrap() {
            match rows.iter_mut().find(|r| id(r) == id(row)) {
                Some(slot) => *slot = row.clone(),
                None => rows.push(row.clone()),
            }
        }
        if let Some(order) = frame["order"].as_array() {
            rows = order.iter().filter_map(|k| rows.iter().find(|r| id(r) == k.as_str().unwrap()).cloned()).collect();
        }
        rows
    }

    /// `{"changes": true}`: the whole list once, then only the rows that
    /// changed (a seen mark on one chat sends that chat, not all of them),
    /// nothing for a change that changed no row, and, applied in order,
    /// always the very list the whole-list stream sends.
    #[test]
    fn a_keyed_watch_sends_only_the_rows_that_changed() {
        use serde_json::json;
        let lists = [
            json!([{ "id": "a", "seen": 1 }, { "id": "b", "seen": 1 }, { "id": "c", "seen": 1 }]),
            json!([{ "id": "a", "seen": 1 }, { "id": "b", "seen": 2 }, { "id": "c", "seen": 1 }]),
            json!([{ "id": "a", "seen": 1 }, { "id": "b", "seen": 2 }, { "id": "c", "seen": 1 }]),
            json!([{ "id": "c", "seen": 1 }, { "id": "a", "seen": 1 }, { "id": "d", "seen": 0 }]),
            json!([]),
        ];
        let mut sent = None;
        let mut shown: Vec<serde_json::Value> = Vec::new();
        let mut frames = Vec::new();
        for list in &lists {
            let rows = list.as_array().unwrap().clone();
            let (frame, now) = keyed_frame(rows, "id", sent.take());
            sent = Some(now);
            if let Some(frame) = &frame {
                shown = apply_frame(&shown, frame, "id");
            }
            assert_eq!(&serde_json::Value::Array(shown.clone()), list);
            frames.push(frame);
        }
        assert!(frames[0].as_ref().unwrap().is_array(), "the whole list first");
        assert_eq!(frames[1], Some(json!({ "changed": [{ "id": "b", "seen": 2 }], "removed": [] })));
        assert_eq!(frames[2], None, "nothing changed: nothing sent");
        assert_eq!(
            frames[3],
            Some(json!({ "changed": [{ "id": "d", "seen": 0 }], "removed": ["b"], "order": ["c", "a", "d"] }))
        );
        assert_eq!(frames[4], Some(json!({ "changed": [], "removed": ["c", "a", "d"] })));
    }

    /// Without asking, a watch is the whole list, as older viewports read it.
    #[test]
    fn changes_are_opt_in() {
        assert!(!wants_changes(&serde_json::json!({})));
        assert!(!wants_changes(&serde_json::Value::Null));
        assert!(wants_changes(&serde_json::json!({ "changes": true })));
    }

    #[tokio::test]
    async fn voice_owner_is_shared_across_services_and_shutdown_retires_it() {
        let temp = tempfile::tempdir().unwrap();
        let core = crate::EngineCore::assemble_with_profile(
            crate::EngineProfile::local(temp.path()).unwrap(),
            std::sync::Arc::new(HarnessRegistry::new()),
            HarnessId::Codex,
            None,
        )
        .unwrap();
        let first = core.rpc_service();
        let second = core.rpc_service();
        let lease = first.voice.reserve("chat").unwrap();
        assert!(second.voice.owns_chat("chat"));
        assert_eq!(
            second.voice.reserve("other").unwrap_err(),
            nia_proto::voice::VoiceRejection::Busy
        );
        let owner = second.voice.own(lease).unwrap();
        core.sessions.shutdown().await;
        assert!(!first.voice.owns_chat("chat"));
        drop(owner);
    }

    #[tokio::test]
    async fn chats_created_by_a_voice_orchestrator_are_top_level() {
        let temp = tempfile::tempdir().unwrap();
        let core = crate::EngineCore::assemble_with_profile(
            crate::EngineProfile::local(temp.path()).unwrap(),
            std::sync::Arc::new(HarnessRegistry::new()),
            HarnessId::Codex,
            None,
        )
        .unwrap();
        let rpc = core.rpc_service();
        let orchestrator = format!("{}1", nia_proto::voice::ORCHESTRATOR_CHAT_PREFIX);
        for (chat, parent, expected) in [
            ("worker", orchestrator.as_str(), None),
            ("side", "ordinary", Some("ordinary")),
        ] {
            rpc.handle(
                methods::MUTATE,
                serde_json::json!({"op":"createChat", "chatId":chat,
                    "parentChatId":parent, "deviceId":core.device_id,
                    "config":{"harness":"codex","sandbox":"workspace-write"}}),
            )
            .await
            .unwrap();
            let row = core.workspace.chat(chat).unwrap().unwrap();
            assert_eq!(row.parent_chat_id.as_deref(), expected);
        }
        core.sessions.shutdown().await;
    }

    #[tokio::test]
    async fn a_child_s_kind_is_recorded_only_with_a_parent() {
        let temp = tempfile::tempdir().unwrap();
        let core = crate::EngineCore::assemble_with_profile(
            crate::EngineProfile::local(temp.path()).unwrap(),
            std::sync::Arc::new(HarnessRegistry::new()),
            HarnessId::Codex,
            None,
        )
        .unwrap();
        let rpc = core.rpc_service();
        use nia_proto::ChildKind;
        for (chat, parent, kind, expected) in [
            ("sub", Some("main"), Some("subagent"), Some(ChildKind::Subagent)),
            ("side", Some("main"), Some("side"), Some(ChildKind::Side)),
            // A person's side chat names none; a newer peer's kind reads as none.
            ("plain-side", Some("main"), None, None),
            ("future", Some("main"), Some("orbit"), None),
            // Without a parent, no kind.
            ("top", None, Some("subagent"), None),
        ] {
            let mut params = serde_json::json!({"op":"createChat", "chatId":chat,
                "deviceId":core.device_id,
                "config":{"harness":"codex","sandbox":"workspace-write"}});
            if let Some(parent) = parent {
                params["parentChatId"] = parent.into();
            }
            if let Some(kind) = kind {
                params["childKind"] = kind.into();
            }
            rpc.handle(methods::MUTATE, params).await.unwrap();
            let row = core.workspace.chat(chat).unwrap().unwrap();
            assert_eq!(row.child_kind, expected, "{chat}");
        }
        core.sessions.shutdown().await;
    }

    #[tokio::test]
    async fn voice_origin_uses_normal_remote_routing() {
        let temp = tempfile::tempdir().unwrap();
        let core = crate::EngineCore::assemble_with_profile(
            crate::EngineProfile::local(temp.path()).unwrap(),
            std::sync::Arc::new(HarnessRegistry::new()),
            HarnessId::Codex,
            None,
        )
        .unwrap();
        let rpc = core.rpc_service();
        let lease = rpc.voice.reserve("voice-origin").unwrap();
        let owner = rpc.voice.own(lease).unwrap();
        for method in [methods::QUEUE_COMMAND, methods::QUEUE_MESSAGE] {
            let error = match rpc.handle(method, serde_json::json!({"originChatId":"voice-origin","targetDeviceId":"remote","chatId":"other"})).await {
                Err(error) => error,
                Ok(_) => panic!("offline remote routing unexpectedly succeeded"),
            };
            assert!(
                matches!(error, RpcError::Failed(ref message) if message == "cannot reach device remote: remote routing unavailable (offline)")
            );
        }
        // Voice origin follows the same forwarding boundary as ordinary MCP
        // calls; this fixture has no relay configured.
        rpc.handle(
            methods::MUTATE,
            serde_json::json!({"op":"createChat", "chatId":"remote-grok",
                "originChatId":"voice-origin", "deviceId":"remote",
                "config":{"harness":"grok","sandbox":"workspace-write"}}),
        )
        .await
        .unwrap();
        let chat = core.workspace.chat("remote-grok").unwrap().unwrap();
        assert_eq!(chat.device_id, "remote");
        assert_eq!(chat.config.unwrap().harness, HarnessId::Grok);
        drop(owner);
        core.sessions.shutdown().await;
    }

    // Each subprocess has private HOME/PATH/overrides, avoiding process-global test races.
    #[cfg(unix)]
    async fn installer_rpc_fixture(mode: &str) {
        use std::{os::unix::fs::PermissionsExt, sync::Arc};
        if std::env::var_os("NIA_INSTALL_FIXTURE_CHILD").is_none() {
            let root = tempfile::tempdir().unwrap();
            let bin = root.path().join("bin");
            std::fs::create_dir(&bin).unwrap();
            let script = match mode {
                "success" => {
                    "test -z \"$NIA_INSTALL_FIXTURE_CHILD\" && test -z \"$CLAUDECODE\" && printf '#!/bin/sh\\necho 99.0.0\\n' > \"$CODEX_EXECUTABLE\" && /bin/chmod +x \"$CODEX_EXECUTABLE\""
                }
                "failure" => "echo 'fixture failure api_key=private' >&2; exit 7",
                "missing" => "exit 0",
                "cancel" => "echo ready > \"$READY_FILE\"; sleep 60",
                "npm" => "npm install -g @openai/codex",
                _ => unreachable!(),
            };
            let test = format!("rpc::tests::installer_rpc_{mode}");
            let output = tokio::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", &test, "--nocapture", "--include-ignored"])
                .env("NIA_INSTALL_FIXTURE_CHILD", root.path())
                .env("NIA_INSTALLER_COMMAND_CODEX", script)
                .env("NIA_NO_LOGIN_SHELL", "1")
                .env("HOME", root.path())
                .env("XDG_CONFIG_HOME", root.path().join("config"))
                .env("CODEX_EXECUTABLE", bin.join("codex"))
                .env("CLAUDECODE", "nested-test")
                .env("READY_FILE", root.path().join("ready"))
                .env("npm_config_prefix", root.path())
                .env("npm_config_cache", root.path().join("npm-cache"))
                .env(
                    "PATH",
                    std::env::join_paths(
                        std::iter::once(bin)
                            .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
                    )
                    .unwrap(),
                )
                .output()
                .await
                .unwrap();
            assert!(
                output.status.success(),
                "{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            println!("{}", String::from_utf8_lossy(&output.stdout));
            return;
        }
        let root =
            std::path::PathBuf::from(std::env::var_os("NIA_INSTALL_FIXTURE_CHILD").unwrap());
        let registry = Arc::new(HarnessRegistry::new());
        registry.register(Arc::new(nia_harness::CodexHarness::new()));
        let core = crate::EngineCore::assemble(
            &root.join("engine"),
            registry.clone(),
            HarnessId::Codex,
            None,
        )
        .unwrap();
        let rpc = core.rpc_service();
        let params = serde_json::json!({"harness": "codex"});
        assert!(!registry.descriptors()[0].installed);
        assert_eq!(registry.descriptors()[0].enabled, Some(false));
        let result = if mode == "cancel" {
            let rpc = rpc.clone();
            let task = tokio::spawn(async move {
                rpc.handle(
                    methods::INSTALL_HARNESS,
                    serde_json::json!({"harness": "codex"}),
                )
                .await
            });
            tokio::time::timeout(std::time::Duration::from_secs(5), async {
                while !root.join("ready").exists() {
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap();
            // A second service for the same device must share the in-flight guard.
            let other = core.rpc_service();
            assert!(
                matches!(other.handle(methods::INSTALL_HARNESS, params.clone()).await, Err(RpcError::Failed(e)) if e == "already installing")
            );
            other.handle(methods::CANCEL_INSTALL, params).await.unwrap();
            tokio::time::timeout(std::time::Duration::from_secs(5), task)
                .await
                .unwrap()
                .unwrap()
        } else {
            rpc.handle(methods::INSTALL_HARNESS, params).await
        };
        match mode {
            "success" | "npm" => {
                let RpcReply::Value(value) = result.unwrap() else {
                    panic!("expected descriptors");
                };
                let list: Vec<crate::registry::HarnessDescriptor> =
                    serde_json::from_value(value).unwrap();
                assert!(list[0].installed);
                assert_eq!(list[0].enabled, Some(true));
                assert!(list[0].can_install);
                let path = root.join("bin/codex");
                assert!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o111 != 0);
                println!(
                    "InstallHarness ({mode}): installed=false/enabled=false -> installed=true/enabled=true; {}",
                    path.display()
                );
            }
            "failure" => assert!(
                matches!(result, Err(RpcError::Failed(e)) if e.contains("fixture failure") && e.contains("[REDACTED]") && !e.contains("private"))
            ),
            "missing" => assert!(
                matches!(result, Err(RpcError::Failed(e)) if e.contains("installer finished but `codex` was not found on PATH"))
            ),
            "cancel" => {
                assert!(matches!(result, Err(RpcError::Failed(e)) if e.contains("cancelled")));
                assert!(registry.installs.begin(HarnessId::Codex).is_ok());
            }
            _ => unreachable!(),
        }
        assert!(forwardable(methods::CANCEL_INSTALL));
        core.shutdown().await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn installer_rpc_success() {
        installer_rpc_fixture("success").await;
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn installer_rpc_failure() {
        installer_rpc_fixture("failure").await;
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn installer_rpc_missing() {
        installer_rpc_fixture("missing").await;
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn installer_rpc_cancel() {
        installer_rpc_fixture("cancel").await;
    }
    #[cfg(unix)]
    #[tokio::test]
    #[ignore = "downloads the official npm package into an isolated temporary prefix"]
    async fn installer_rpc_npm() {
        installer_rpc_fixture("npm").await;
    }

    #[tokio::test]
    async fn explicit_install_rpc_verifies_archive_and_refreshes_descriptors() {
        use sha2::{Digest, Sha512};
        use std::io::Write;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use nia_harness::archive_install::{ArchivePin, ensure_installed, installed_entry};
        if std::env::var_os("NIA_INSTALL_RPC_TEST").is_none() {
            let root = tempfile::tempdir().unwrap();
            let output = tokio::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "rpc::tests::explicit_install_rpc_verifies_archive_and_refreshes_descriptors",
                    "--nocapture",
                ])
                .env("NIA_INSTALL_RPC_TEST", "1")
                .env("NIA_ADAPTERS_DIR", root.path())
                .output()
                .await
                .unwrap();
            assert!(
                output.status.success(),
                "{} {}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }
        if !nia_harness::acp::can_install(HarnessId::Antigravity) {
            return;
        }
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        zip.start_file("server", zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(b"#!/bin/sh\nexit 0\n").unwrap();
        let bytes = zip.finish().unwrap().into_inner();
        let digest = Box::leak(format!("{:x}", Sha512::digest(&bytes)).into_boxed_str());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = Box::leak(
            format!("http://{}/archive.zip", listener.local_addr().unwrap()).into_boxed_str(),
        );
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut headers = Vec::new();
            let mut buf = [0; 4096];
            while !headers.windows(4).any(|bytes| bytes == b"\r\n\r\n") {
                let count = socket.read(&mut buf).await.unwrap();
                assert!(count > 0, "archive request closed before its headers");
                headers.extend_from_slice(&buf[..count]);
            }
            socket
                .write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        bytes.len()
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
            socket.write_all(&bytes).await.unwrap();
        });
        let pin = ArchivePin {
            name: "explicit-install-test",
            version: "1",
            url,
            entry: "server",
            sha512: digest,
        };
        let registry = HarnessRegistry::new();
        let descriptor = serde_json::from_value(serde_json::json!({
            "id": "antigravity", "name": "Antigravity", "supportsSteering": true,
            "steeringMode": "turn-boundary", "reasoningLevels": [], "installed": false
        }))
        .unwrap();
        registry.register_lazy(
            descriptor,
            Box::new(move || installed_entry(&pin).is_some()),
            Box::new(|| panic!("installation must not spawn the harness")),
        );
        assert!(!registry.descriptors()[0].installed);
        let result = install_harness_with(&registry, HarnessId::Antigravity, || async {
            ensure_installed(pin, "Test adapter").await.map(|_| ())
        })
        .await
        .unwrap();
        assert!(result[0].installed);
        assert_eq!(result[0].enabled, Some(true));
        assert!(result[0].can_install);
        assert!(installed_entry(&pin).unwrap().is_file());
        server.await.unwrap();
        // The verified marker makes another explicit install idempotent, even
        // after the archive server has stopped.
        install_harness_with(&registry, HarnessId::Antigravity, || async {
            ensure_installed(pin, "Test adapter").await.map(|_| ())
        })
        .await
        .unwrap();
        assert!(
            install_harness_with(&registry, HarnessId::Mock, || async {
                panic!("unsupported harness must not invoke an installer")
            })
            .await
            .is_err()
        );
        assert!(forwardable(methods::INSTALL_HARNESS));
        assert_eq!(
            forward_deadline(methods::INSTALL_HARNESS),
            std::time::Duration::from_secs(15 * 60)
        );
    }

    /// A reader that kept the transcript (opened before, or reconnecting)
    /// says what it holds and gets only what changed since: no tail, no
    /// whole copy. Then deltas as ever.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_reader_holding_the_transcript_gets_what_changed_since() {
        use crate::doc_host::{DocHost, DocHostConfig};
        use std::sync::Arc;
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(nia_sync::DocsStore::open(dir.path()).unwrap());
        let host = DocHost::new(
            store,
            DocHostConfig { device_id: "viewer".into(), default_harness: nia_proto::HarnessId::Mock, edge: None },
        );
        let handle = host.open("kept").unwrap();
        for i in 0..300 {
            handle.write_user_message(&format!("m{i}"), &format!("words {i}"), i).unwrap();
        }
        // What the reader holds: the whole copy as sent, summed as it holds it.
        let mut whole = doc_messages_stream(handle.watch_messages(), handle.doc_arc(), Default::default());
        let sent = whole.next().await.unwrap();
        drop(whole);
        let held: Vec<serde_json::Value> = sent["reset"].as_array().unwrap().clone();
        let known: Vec<(String, u64)> = held
            .iter()
            .map(|e| (e["id"].as_str().unwrap().to_owned(), nia_doc::entry_sum(e)))
            .collect();
        // While it was away: one more message.
        handle.write_user_message("away", "while away", 400).unwrap();
        let mut stream = since_doc_messages_stream(host.clone(), "kept".into(), Default::default(), known)
            .await
            .unwrap();
        let first = stream.next().await.unwrap();
        assert_eq!(first["since"], true);
        assert!(first.get("reset").is_none(), "a delta, not the whole copy");
        let upserts = first["upsert"].as_array().unwrap();
        assert_eq!(upserts.len(), 1);
        assert_eq!(upserts[0]["entry"]["id"], "away");
        assert_eq!(first["count"], 301);
        let ids: Vec<String> = handle.doc().read_entries().unwrap().into_iter().map(|e| e.id).collect();
        assert_eq!(
            first["orderSum"].as_u64(),
            Some(nia_doc::order_sum(ids.iter().map(String::as_str))),
            "the order the reader must hold its rows in"
        );
        assert!(serde_json::to_string(&first).unwrap().len() < 4_000);
        // Then live changes, as deltas.
        handle.write_user_message("next", "after", 500).unwrap();
        let next = tokio::time::timeout(Duration::from_secs(5), stream.next()).await.unwrap().unwrap();
        assert_eq!(next["upsert"][0]["entry"]["id"], "next");
        assert_eq!(next["count"], 302);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn local_opening_tail_arrives_before_full_mirror_and_keeps_all_history() {
        use crate::doc_host::{DocHost, DocHostConfig};
        use std::sync::Arc;
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(nia_sync::DocsStore::open(dir.path()).unwrap());
        let host = DocHost::new(
            store,
            DocHostConfig {
                device_id: "viewer".into(),
                default_harness: nia_proto::HarnessId::Mock,
                edge: None,
            },
        );
        let handle = host.open("whale").unwrap();
        handle
            .doc()
            .push_message(&nia_doc::SessionMessageEntry {
                id: "turn".into(),
                role: nia_doc::MessageRole::Assistant,
                parts: (0..500)
                    .map(|i| nia_doc::MessagePart::Text {
                        id: format!("part-{i}"),
                        text: "local text".into(),
                    })
                    .collect(),
                created_at: 0,
                device_id: "host".into(),
                status: None,
                continuation_of: None,
                duration_ms: None,
            })
            .unwrap();
        // Hold publication blocked: the opening must not await the full mirror.
        let held = handle.clone();
        let (locked_tx, locked_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let blocker = std::thread::spawn(move || {
            held.import_transcript(|| {
                locked_tx.send(()).unwrap();
                release_rx.recv().unwrap();
            })
        });
        locked_rx.recv().unwrap();
        let opening = tokio::time::timeout(
            Duration::from_secs(2),
            opening_doc_messages_stream(host.clone(), "whale".into(), Default::default()),
        )
        .await;
        release_tx.send(()).unwrap();
        blocker.join().unwrap();
        let mut stream = opening
            .expect("first paint must not wait for publication")
            .unwrap();
        let preview = stream.next().await.unwrap();
        assert_eq!(preview["historyPending"], true);
        assert_eq!(preview["reset"][0]["parts"].as_array().unwrap().len(), 128);
        assert_eq!(preview["reset"][0]["parts"][0]["id"], "part-372");
        // Changes between preview and subscribe must appear in the full reset.
        handle
            .write_user_message("arrived", "new local message", 1)
            .unwrap();
        let full = stream.next().await.unwrap();
        assert!(full.get("historyPending").is_none());
        assert_eq!(full["reset"][0]["parts"].as_array().unwrap().len(), 500);
        assert_eq!(full["reset"][1]["id"], "arrived");
        handle
            .write_user_message("live", "after attach", 2)
            .unwrap();
        let live = tokio::time::timeout(Duration::from_secs(2), stream.next())
            .await
            .unwrap()
            .unwrap();
        let mut entries = Vec::new();
        for value in [full, live] {
            let update: nia_doc::TranscriptUpdate = serde_json::from_value(value).unwrap();
            nia_doc::apply_transcript_frame(&mut entries, update.frame).unwrap();
        }
        assert_eq!(entries.len(), 3);
        assert_eq!(entries.last().unwrap().id, "live");
        host.shutdown_workers().await;
    }

    #[tokio::test]
    async fn antigravity_disable_does_not_launch_the_server() {
        let registry = HarnessRegistry::new();
        let executable = std::env::current_exe().unwrap();
        registry.register(std::sync::Arc::new(
            nia_harness::AcpHarness::grok().with_executable(executable.clone()),
        ));
        registry.register(std::sync::Arc::new(
            nia_harness::AcpHarness::antigravity().with_executable(executable),
        ));
        registry.set_enabled(HarnessId::Antigravity, true).unwrap();

        update_harness_enabled(&registry, HarnessId::Antigravity, false)
            .await
            .unwrap();
        assert!(!registry.enabled_set().contains(&HarnessId::Antigravity));
    }

    /// The UI's Switch/Forget calls send `{id, accountId, harness}` (+ optional
    /// `targetDeviceId`); the extra fields must be tolerated, `accountId` wins.
    #[test]
    fn list_models_force_is_optional_and_backward_compatible() {
        let old: ListModelsParams =
            serde_json::from_value(serde_json::json!({"harness":"codex"})).unwrap();
        assert!(!old.force);
        let forced: ListModelsParams =
            serde_json::from_value(serde_json::json!({"harness":"codex","force":true})).unwrap();
        assert!(forced.force);
    }

    #[test]
    fn agent_account_params_accept_ui_shape() {
        let p: AgentAccountParams = parse_params(serde_json::json!({
            "id": "acct-1",
            "accountId": "acct-1",
            "harness": "claude-code",
            "targetDeviceId": "dev-2",
        }))
        .expect("ui param shape");
        assert_eq!(p.account_id, "acct-1");
        assert_eq!(p.harness, HarnessId::ClaudeCode);
    }

    #[test]
    fn sidebar_preferences_mutation_accepts_desktop_wire_shape() {
        let p: MutateParams = parse_params(serde_json::json!({
            "op": "changeSidebarPin",
            "change": {"action":"move","sessionId":"chat-b","before":"chat-a","after":null},
        }))
        .expect("sidebar preferences params");
        assert!(matches!(
            p,
            MutateParams::ChangeSidebarPin { change: nia_proto::SidebarPinChange::Move { session_id, before, .. } }
                if session_id == "chat-b" && before.as_deref() == Some("chat-a")
        ));
    }

    #[test]
    fn ticket_methods_are_forwardable_to_the_ledger_device() {
        // A paired device edits a ticket on the device that owns its Bot's
        // ledger; these travel there, and are not refused to a peer.
        for method in [
            methods::GET_TICKET,
            methods::UPDATE_TICKET,
            methods::CANCEL_TICKET,
            methods::RETRY_TICKET,
            methods::SET_TICKET_STATUS,
            methods::ARCHIVE_TICKET,
            methods::DELETE_TICKET,
        ] {
            assert!(forwardable(method), "{method} is not forwardable");
            assert!(forwardable_ticket(method), "{method} is not a ticket method");
            assert!(!is_stream_method(method), "{method} is a stream");
            assert!(!nia_rpc::local_only(method), "{method} is local only");
            assert!(
                !nia_rpc::peer_refused(method, &serde_json::json!({})),
                "{method} is refused to a peer"
            );
        }
        // A Bot's settings stay on the device that runs it; only its tickets
        // travel.
        for method in [
            methods::GET_BOT,
            methods::CREATE_BOT,
            methods::UPDATE_BOT,
            methods::DELETE_BOT,
            methods::CREATE_TICKET,
        ] {
            assert!(!forwardable_ticket(method), "{method} is not a ticket edit");
            assert!(!forwardable(method), "{method} is forwarded");
        }
    }

    #[test]
    fn local_device_is_not_forwardable() {
        assert!(!forwardable(methods::LOCAL_DEVICE));
        assert!(!forwardable(methods::FOCUS_CHAT));
        assert!(!forwardable(methods::ENGINE_INFO));
        assert!(!forwardable(methods::ENGINE_READY));
        // The bearer is for local clients only, never a remote device's ask.
        assert!(!forwardable(methods::ACCESS_TOKEN));
        // An API key never leaves the device it was typed on: not forwarded,
        // not served to a peer through the relay, not an agent's to call.
        assert!(!forwardable(methods::ADD_AGENT_API_KEY));
        assert!(nia_rpc::local_only(methods::ADD_AGENT_API_KEY));
        assert!(nia_rpc::peer_refused(methods::ADD_AGENT_API_KEY, &serde_json::json!({})));
        assert!(!nia_rpc::agent_allowed(methods::ADD_AGENT_API_KEY));
        // Per-provider account actions do travel, provider and all.
        assert!(forwardable(methods::START_AGENT_LOGIN));
        assert!(forwardable(methods::ACTIVATE_AGENT_ACCOUNT));
        // A key's name is no secret: renamed wherever the key lives.
        assert!(forwardable(methods::RENAME_AGENT_ACCOUNT));
        assert!(!nia_rpc::local_only(methods::RENAME_AGENT_ACCOUNT));
        assert!(forwardable(methods::QUEUE_COMMAND));
        assert!(forwardable(methods::SEARCH_FILES));
        assert!(forwardable(methods::SEARCH_GIT_HISTORY));
        assert!(forwardable(methods::FETCH_ALL));
        assert!(forwardable(methods::RESOLVE_GIT_AVATARS));
        assert!(forwardable(methods::WATCH_CHECKOUT_CHANGE_REQUEST));
        assert!(is_stream_method(methods::WATCH_CHECKOUT_CHANGE_REQUEST));
        assert!(forwardable(methods::DISCARD_WORKING_TREE));
        assert!(forwardable(methods::LIST_WORKSPACE_DIRECTORY));
        assert!(forwardable(methods::SEARCH_WORKSPACE_FILES));
        assert!(forwardable(methods::READ_WORKSPACE_FILE));
        assert!(forwardable(methods::READ_WORKSPACE_IMAGE));
        assert!(forwardable(methods::DELETE_WORKSPACE_ENTRY));
        assert!(forwardable(methods::MOVE_WORKSPACE_ENTRY));
        assert!(forwardable(methods::CREATE_WORKSPACE_ENTRY));
        assert!(forwardable(methods::TERMINAL_STATUS));
        assert!(forwardable(methods::WRITE_WORKSPACE_FILE));
        assert!(forwardable(methods::WATCH_WORKSPACE_FILES));
        assert!(forwardable(methods::WATCH_WORKSPACE_GIT_STATUS));
        assert!(!is_stream_method(methods::LIST_WORKSPACE_DIRECTORY));
        assert!(!is_stream_method(methods::SEARCH_WORKSPACE_FILES));
        assert!(forwardable(methods::WARM_WORKSPACE_SEARCH));
        assert!(!is_stream_method(methods::WARM_WORKSPACE_SEARCH));
        assert!(forwardable(methods::SEARCH_WORKSPACE_CONTENT));
        assert!(!is_stream_method(methods::SEARCH_WORKSPACE_CONTENT));
        assert!(forwardable(methods::SEARCH_SESSION_CONTENT));
        assert!(!is_stream_method(methods::SEARCH_SESSION_CONTENT));
        assert!(forwardable(methods::SEARCH_HOME_FOLDERS));
        assert!(forwardable(methods::RELEASE_HOME_FOLDER_SEARCH));
        assert!(forwardable(methods::SCAN_LOCAL_PROJECTS));
        assert!(!is_stream_method(methods::SCAN_LOCAL_PROJECTS));
        assert!(!is_stream_method(methods::READ_WORKSPACE_FILE));
        assert!(!is_stream_method(methods::WRITE_WORKSPACE_FILE));
        assert!(is_stream_method(methods::WATCH_WORKSPACE_FILES));
        assert!(is_stream_method(methods::WATCH_WORKSPACE_GIT_STATUS));
        assert!(forwardable(methods::WATCH_HARNESS_UPDATES));
        assert!(is_stream_method(methods::WATCH_HARNESS_UPDATES));
        assert!(forwardable(methods::CHECK_HARNESS_UPDATES));
        assert!(forwardable(methods::APPLY_HARNESS_UPDATE));
        assert!(forwardable(methods::LIST_CHANGE_REQUEST_PAGE));
        assert!(!is_stream_method(methods::LIST_CHANGE_REQUEST_PAGE));
        assert!(forwardable(methods::GET_CHANGE_REQUEST_REPOSITORY));
        assert!(forwardable(methods::GET_CHANGE_REQUEST));
        assert!(forwardable(methods::GET_CHANGE_REQUEST_DIFF));
        assert!(forwardable(methods::POST_CHANGE_REQUEST_COMMENT));
        for method in [
            methods::POST_CHANGE_REQUEST_REVIEW_COMMENT,
            methods::REPLY_CHANGE_REQUEST_THREAD,
            methods::RESOLVE_CHANGE_REQUEST_THREAD,
        ] {
            assert!(forwardable(method) && !is_stream_method(method), "{method}");
        }
        assert!(!is_stream_method(methods::POST_CHANGE_REQUEST_COMMENT));
        assert!(!is_stream_method(methods::GET_CHANGE_REQUEST));
        assert!(!is_stream_method(methods::GET_CHANGE_REQUEST_DIFF));
    }

    /// Every forwardable unary method gets a bounded reply deadline —
    /// interactive calls fail fast, network-bound git/update calls get the
    /// long leash, and nothing awaits forever (the "Sending…" wedge).
    #[test]
    fn forward_deadlines_are_tiered_and_bounded() {
        for method in [
            methods::LIST_MODELS,
            methods::LIST_COMMANDS,
            methods::COMPOSER_CATALOG,
        ] {
            assert_eq!(
                forward_deadline(method),
                std::time::Duration::from_secs(100)
            );
        }
        use std::time::Duration;
        assert_eq!(
            forward_deadline(methods::CREATE_WORKTREE),
            Duration::from_secs(120)
        );
        assert_eq!(
            forward_deadline(methods::CLONE_REPO),
            Duration::from_secs(15 * 60)
        );
        // Never shorter than the updater it waits on.
        assert!(
            forward_deadline(methods::APPLY_HARNESS_UPDATE)
                > crate::harness_updates::UPDATE_TIMEOUT
        );
        assert_eq!(
            forward_deadline(methods::CHECK_HARNESS_UPDATES),
            Duration::from_secs(4 * 60)
        );
        assert_eq!(
            forward_deadline(methods::LIST_BRANCHES),
            Duration::from_secs(30)
        );
        assert_eq!(
            forward_deadline(methods::QUEUE_COMMAND),
            Duration::from_secs(30)
        );
        assert_eq!(
            forward_deadline(methods::LIST_CHANGE_REQUEST_PAGE),
            Duration::from_secs(30)
        );
    }

    #[test]
    fn pull_request_errors_are_stable_and_sanitized() {
        for (error, expected) in [
            (
                ChangeRequestError::CliUnavailable,
                capability_errors::PULL_REQUESTS_CLI_UNAVAILABLE,
            ),
            (
                ChangeRequestError::Authentication,
                capability_errors::PULL_REQUESTS_AUTHENTICATION,
            ),
            (
                ChangeRequestError::RateLimited,
                capability_errors::PULL_REQUESTS_RATE_LIMITED,
            ),
            (
                ChangeRequestError::Timeout,
                capability_errors::PULL_REQUESTS_TIMEOUT,
            ),
            (
                ChangeRequestError::Decode,
                capability_errors::PULL_REQUESTS_DECODE,
            ),
            (
                ChangeRequestError::CommandFailed,
                capability_errors::PULL_REQUESTS_COMMAND_FAILED,
            ),
        ] {
            assert!(matches!(
                change_request_rpc_error(error),
                RpcError::Capability(code) if code == expected
            ));
        }
    }

    #[test]
    fn chat_image_folders_fail_closed() {
        let home = tempfile::tempdir().unwrap();
        let project = home.path().join("code").join("app");
        let data = home.path().join(".nia");
        let scratch_root = data.join("scratch");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::create_dir_all(scratch_root.join("2026-10-25-a1b2c3d4")).unwrap();
        let data_dirs = [
            data.clone(),
            data.join("orgs").join("o").join("u").join("uploads"),
            scratch_root.clone(),
        ];
        let folder =
            |cwd: Option<&str>| chat_image_folder(cwd, &scratch_root, home.path(), &data_dirs);
        assert_eq!(
            folder(Some(&project.to_string_lossy())),
            Ok(project.clone())
        );
        assert_eq!(
            folder(Some("~/.nia/scratch/2026-10-25-a1b2c3d4")),
            Ok(scratch_root.join("2026-10-25-a1b2c3d4"))
        );
        let text = |path: &std::path::Path| path.to_string_lossy().into_owned();
        let missing = text(&home.path().join("gone"));
        let home_text = text(home.path());
        let above_home = text(home.path().parent().unwrap());
        // `/`, or the drive (`C:\`) on Windows, where `/` isn't absolute.
        let root = text(home.path().ancestors().last().unwrap());
        let data_text = text(&data);
        let scratch_text = text(&scratch_root);
        for (cwd, why) in [
            (None, "no working folder of its own"),
            (Some("~"), "no working folder of its own"),
            (Some(""), "no working folder of its own"),
            (Some("relative/app"), "not an absolute path"),
            (Some(missing.as_str()), "doesn't exist"),
            (
                Some("~/.nia/scratch/2026-10-25-zzzz9999"),
                "doesn't exist",
            ),
            (Some(home_text.as_str()), "home folder, above it"),
            (Some(above_home.as_str()), "home folder, above it"),
            (Some(root.as_str()), "home folder, above it"),
            (Some(data_text.as_str()), "around Nia's data"),
            (Some(scratch_text.as_str()), "around Nia's data"),
            (Some("~/.nia/scratch/."), "around Nia's data"),
            (Some("~/.nia/scratch/.."), "around Nia's data"),
        ] {
            let error = folder(cwd).expect_err(&format!("{cwd:?}"));
            assert!(error.contains(why), "{cwd:?}: {error}");
        }
        assert!(!scratch_root.join("2026-10-25-zzzz9999").exists());
    }

    #[test]
    fn open_terminal_cwd_prefers_explicit_then_chat_then_space_then_home() {
        let home = crate::repos::session_home_dir()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        assert_eq!(
            resolve_open_terminal_cwd(
                Some("/proj".into()),
                Some("/chat".into()),
                Some("/space".into()),
                std::path::Path::new("/scratch")
            )
            .unwrap(),
            "/proj"
        );
        assert_eq!(
            resolve_open_terminal_cwd(
                None,
                Some("/chat".into()),
                Some("/space".into()),
                std::path::Path::new("/scratch")
            )
            .unwrap(),
            "/chat"
        );
        assert_eq!(
            resolve_open_terminal_cwd(
                Some("~".into()),
                None,
                Some("/space".into()),
                std::path::Path::new("/scratch")
            )
            .unwrap(),
            "/space",
            "tilde is a fallback, not an override of the selected project"
        );
        assert_eq!(
            resolve_open_terminal_cwd(
                None,
                None,
                Some("/space".into()),
                std::path::Path::new("/scratch")
            )
            .unwrap(),
            "/space"
        );
        assert_eq!(
            resolve_open_terminal_cwd(None, None, None, std::path::Path::new("/scratch")).unwrap(),
            home
        );
        assert_eq!(
            resolve_open_terminal_cwd(
                Some("~".into()),
                Some("/chat".into()),
                None,
                std::path::Path::new("/scratch")
            )
            .unwrap(),
            "/chat"
        );
        assert_eq!(
            resolve_open_terminal_cwd(
                Some("  ".into()),
                Some("/chat".into()),
                None,
                std::path::Path::new("/scratch")
            )
            .unwrap(),
            "/chat"
        );
        assert_eq!(canvas_space_id("space-canvas:s1"), Some("s1"));
        assert_eq!(canvas_space_id("space-canvas:"), None);
        assert_eq!(canvas_space_id("chat-1"), None);
    }

    #[test]
    fn tool_file_paths_keep_workspace_activity_only() {
        assert_eq!(
            tool_file_path(&ToolCall::EditFile {
                path: "src/main.rs".into(),
                old_string: None,
                new_string: None,
            }),
            Some("src/main.rs")
        );
        assert_eq!(
            tool_file_path(&ToolCall::Exec {
                command: "cargo test".into(),
            }),
            None
        );
    }
}

#[cfg(test)]
mod context_usage_tests {
    use super::*;
    use futures::StreamExt;
    use std::sync::Arc;

    #[tokio::test]
    async fn replay_cutoff_travels_with_coalesced_backfill_and_live_content() {
        use crate::doc_host::{DocHost, DocHostConfig};
        use nia_sync::chat_client::ChatDocSink;
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(nia_sync::DocsStore::open(dir.path()).unwrap());
        let host = DocHost::new(
            store.clone(),
            DocHostConfig {
                device_id: "viewer".into(),
                default_harness: nia_proto::HarnessId::Mock,
                edge: None,
            },
        );
        let handle = host.open("replay-chat").unwrap();
        let sink = crate::chat2_host::EngineChatSink::new(&handle.doc_arc(), store, "replay-chat")
            .with_handle(Arc::downgrade(&handle));
        let mut stream = doc_messages_stream(handle.watch_messages(), handle.doc_arc(), Default::default());
        let first: nia_doc::TranscriptUpdate =
            serde_json::from_value(stream.next().await.unwrap()).unwrap();
        assert!(first.replay_baseline.unwrap().entries.is_empty());

        let source = nia_doc::SessionDoc::init("replay-chat").unwrap();
        let append = |id: &str| {
            source
                .push_message(&nia_doc::SessionMessageEntry {
                    id: id.into(),
                    role: nia_doc::MessageRole::Assistant,
                    parts: vec![nia_doc::MessagePart::Text {
                        id: "text".into(),
                        text: id.into(),
                    }],
                    created_at: 0,
                    device_id: "writer".into(),
                    status: Some(nia_doc::MessageStatus::Streaming),
                    continuation_of: None,
                    duration_ms: None,
                })
                .unwrap()
        };
        append("cached");
        sink.apply_checkpoint(&source.export_snapshot().unwrap(), 0)
            .unwrap();
        let checkpoint: nia_doc::TranscriptUpdate = serde_json::from_value(
            tokio::time::timeout(std::time::Duration::from_secs(2), stream.next())
                .await
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        assert!(
            checkpoint
                .replay_baseline
                .unwrap()
                .entries
                .contains_key("cached")
        );

        let version = source.doc().oplog_vv();
        append("away");
        sink.apply_replay_row(
            &source
                .doc()
                .export(loro::ExportMode::updates(&version))
                .unwrap(),
            1,
        );
        let version = source.doc().oplog_vv();
        append("live");
        sink.apply_row(
            &source
                .doc()
                .export(loro::ExportMode::updates(&version))
                .unwrap(),
            2,
        );
        // Neither the doc worker nor the RPC consumer ran between these
        // imports. They must not flatten their different presentation origins.
        let update: nia_doc::TranscriptUpdate = serde_json::from_value(
            tokio::time::timeout(std::time::Duration::from_secs(2), stream.next())
                .await
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        let cutoff = update.replay_baseline.unwrap();
        assert!(cutoff.entries.contains_key("away"));
        assert!(!cutoff.entries.contains_key("live"));
        let mut entries = vec![];
        nia_doc::apply_transcript_frame(&mut entries, checkpoint.frame).unwrap();
        nia_doc::apply_transcript_frame(&mut entries, update.frame).unwrap();
        assert_eq!(entries.len(), 3);

        let version = source.doc().oplog_vv();
        append("next-live");
        sink.apply_row(
            &source
                .doc()
                .export(loro::ExportMode::updates(&version))
                .unwrap(),
            3,
        );
        let update: nia_doc::TranscriptUpdate = serde_json::from_value(
            tokio::time::timeout(std::time::Duration::from_secs(2), stream.next())
                .await
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        assert!(
            update.replay_baseline.is_none(),
            "live updates must not resend the history watermark"
        );
        let mut reopened = doc_messages_stream(handle.watch_messages(), handle.doc_arc(), Default::default());
        let opening: nia_doc::TranscriptUpdate =
            serde_json::from_value(reopened.next().await.unwrap()).unwrap();
        assert_eq!(
            opening.replay_baseline.unwrap().entries.len(),
            4,
            "reopening includes all existing content as history"
        );
        host.shutdown_workers().await;
    }

    #[tokio::test]
    async fn replay_metadata_and_backfill_leave_interleaved_local_content_live() {
        use crate::doc_host::{DocHost, DocHostConfig};
        use nia_sync::chat_client::ChatDocSink;
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(nia_sync::DocsStore::open(dir.path()).unwrap());
        let host = DocHost::new(
            store.clone(),
            DocHostConfig {
                device_id: "host".into(),
                default_harness: nia_proto::HarnessId::Mock,
                edge: None,
            },
        );
        let handle = host.open("interleaved").unwrap();
        let sink = crate::chat2_host::EngineChatSink::new(&handle.doc_arc(), store, "interleaved")
            .with_handle(Arc::downgrade(&handle));
        let mut stream = doc_messages_stream(handle.watch_messages(), handle.doc_arc(), Default::default());
        stream.next().await.unwrap();
        let source = nia_doc::SessionDoc::init("interleaved").unwrap();
        sink.apply_checkpoint(&source.export_snapshot().unwrap(), 0)
            .unwrap();
        let entry = |id: &str| nia_doc::SessionMessageEntry {
            id: id.into(),
            role: nia_doc::MessageRole::Assistant,
            parts: vec![nia_doc::MessagePart::Text {
                id: "text".into(),
                text: id.into(),
            }],
            created_at: 0,
            device_id: "host".into(),
            status: Some(nia_doc::MessageStatus::Streaming),
            continuation_of: None,
            duration_ms: None,
        };
        handle.doc().push_message(&entry("local-before")).unwrap();
        source.update_context_usage(Some(10), Some(100)).unwrap();
        sink.apply_replay_row(&source.export_snapshot().unwrap(), 1);
        let update: nia_doc::TranscriptUpdate = serde_json::from_value(
            tokio::time::timeout(std::time::Duration::from_secs(2), stream.next())
                .await
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        assert!(
            update.replay_baseline.is_none(),
            "metadata must not reset ongoing live animations"
        );
        let mut entries = vec![];
        nia_doc::apply_transcript_frame(&mut entries, update.frame).unwrap();
        assert_eq!(entries[0].id, "local-before");
        let version = source.doc().oplog_vv();
        source.push_message(&entry("historical")).unwrap();
        handle.doc().push_message(&entry("local-between")).unwrap();
        sink.apply_replay_row(
            &source
                .doc()
                .export(loro::ExportMode::updates(&version))
                .unwrap(),
            2,
        );
        handle.doc().push_message(&entry("local-after")).unwrap();
        let update: nia_doc::TranscriptUpdate = serde_json::from_value(
            tokio::time::timeout(std::time::Duration::from_secs(2), stream.next())
                .await
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        let baseline = update.replay_baseline.unwrap();
        assert_eq!(baseline.entries.len(), 1);
        assert!(baseline.entries.contains_key("historical"));
        nia_doc::apply_transcript_frame(&mut entries, update.frame).unwrap();
        assert_eq!(entries.len(), 4);
        host.shutdown_workers().await;
    }

    #[tokio::test]
    async fn replay_preserves_each_watchers_opening_cutoff_without_consuming_live_text() {
        use crate::doc_host::{DocHost, DocHostConfig};
        use nia_sync::chat_client::ChatDocSink;
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(nia_sync::DocsStore::open(dir.path()).unwrap());
        let host = DocHost::new(
            store.clone(),
            DocHostConfig {
                device_id: "viewer".into(),
                default_harness: nia_proto::HarnessId::Mock,
                edge: None,
            },
        );
        let handle = host.open("cached-replay").unwrap();
        let sink =
            crate::chat2_host::EngineChatSink::new(&handle.doc_arc(), store, "cached-replay")
                .with_handle(Arc::downgrade(&handle));
        let source = nia_doc::SessionDoc::init("cached-replay").unwrap();
        let mut writer = nia_doc::SegmentWriter::begin(&source, "reply", "host", 0).unwrap();
        let text = |id: &str, value: &str| nia_doc::MessagePart::Text {
            id: id.into(),
            text: value.into(),
        };
        let cached = text("body", "café histórico");
        writer.sync(&[cached.clone()]).unwrap();
        sink.apply_checkpoint(&source.export_snapshot().unwrap(), 0)
            .unwrap();
        // Cached content exists before the first watcher and never enters
        // the changed-parts tracker. It may not have been painted yet.
        let mut first = doc_messages_stream(handle.watch_messages(), handle.doc_arc(), Default::default());
        let opening: nia_doc::TranscriptUpdate =
            serde_json::from_value(first.next().await.unwrap()).unwrap();
        assert_eq!(
            opening.replay_baseline.unwrap().entries["reply"]["body"],
            "café histórico".len()
        );

        let live = text("body", "café histórico y nuevo");
        writer.sync(&[live.clone()]).unwrap();
        sink.apply_row(&source.export_snapshot().unwrap(), 1);
        let update: nia_doc::TranscriptUpdate = serde_json::from_value(
            tokio::time::timeout(std::time::Duration::from_secs(2), first.next())
                .await
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        assert!(update.replay_baseline.is_none());
        // A later subscriber sees a longer historical prefix, but must not
        // change the first subscriber's ongoing live animation.
        let mut second = doc_messages_stream(handle.watch_messages(), handle.doc_arc(), Default::default());
        let opening: nia_doc::TranscriptUpdate =
            serde_json::from_value(second.next().await.unwrap()).unwrap();
        assert_eq!(
            opening.replay_baseline.unwrap().entries["reply"]["body"],
            "café histórico y nuevo".len()
        );

        let mut parts = vec![live];
        for ix in 0..2 {
            let id = format!("recovered-{ix}");
            parts.push(text(&id, "otro bloque histórico"));
            writer.sync(&parts).unwrap();
            sink.apply_replay_row(&source.export_snapshot().unwrap(), 2 + ix);
            for (stream, expected) in [
                (&mut first, "café histórico".len()),
                (&mut second, "café histórico y nuevo".len()),
            ] {
                let update: nia_doc::TranscriptUpdate = serde_json::from_value(
                    tokio::time::timeout(std::time::Duration::from_secs(2), stream.next())
                        .await
                        .unwrap()
                        .unwrap(),
                )
                .unwrap();
                let baseline = update.replay_baseline.unwrap();
                assert_eq!(
                    baseline.entries["reply"].get("body"),
                    Some(&expected),
                    "replay must retain this watcher's opening cutoff, excluding later live bytes"
                );
                assert_eq!(
                    baseline.entries["reply"][&id],
                    "otro bloque histórico".len()
                );
                assert_eq!(baseline.entries["reply"].len(), 2 + ix as usize);
            }
        }
        host.shutdown_workers().await;
    }

    #[tokio::test]
    async fn reopening_rearms_history_for_previously_live_text() {
        use crate::doc_host::{DocHost, DocHostConfig};
        use nia_sync::chat_client::ChatDocSink;
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(nia_sync::DocsStore::open(dir.path()).unwrap());
        let host = DocHost::new(
            store.clone(),
            DocHostConfig {
                device_id: "viewer".into(),
                default_harness: nia_proto::HarnessId::Mock,
                edge: None,
            },
        );
        let handle = host.open("reopen").unwrap();
        let sink = crate::chat2_host::EngineChatSink::new(&handle.doc_arc(), store, "reopen")
            .with_handle(Arc::downgrade(&handle));
        let source = nia_doc::SessionDoc::init("reopen").unwrap();
        let mut writer = nia_doc::SegmentWriter::begin(&source, "reply", "host", 0).unwrap();
        let part = |text: &str| nia_doc::MessagePart::Text {
            id: "body".into(),
            text: text.into(),
        };
        let mut stream = doc_messages_stream(handle.watch_messages(), handle.doc_arc(), Default::default());
        stream.next().await.unwrap();
        writer.sync(&[part("live")]).unwrap();
        sink.apply_row(&source.export_snapshot().unwrap(), 1);
        let _: serde_json::Value =
            tokio::time::timeout(std::time::Duration::from_secs(2), stream.next())
                .await
                .unwrap()
                .unwrap();
        drop(stream);
        // No unwatched commit clears provenance before the new attach.
        let mut stream = doc_messages_stream(handle.watch_messages(), handle.doc_arc(), Default::default());
        stream.next().await.unwrap();
        writer.sync(&[part("live plus recovered")]).unwrap();
        sink.apply_replay_row(&source.export_snapshot().unwrap(), 2);
        let update: nia_doc::TranscriptUpdate = serde_json::from_value(
            tokio::time::timeout(std::time::Duration::from_secs(2), stream.next())
                .await
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            update.replay_baseline.unwrap().entries["reply"]["body"],
            "live plus recovered".len()
        );
        host.shutdown_workers().await;
    }

    /// A long reply's calls arriving and finishing: a watcher that asked for
    /// part patches gets the changed calls alone; one that didn't, the reply
    /// whole as ever. Both end with the same transcript.
    #[tokio::test]
    async fn part_patches_carry_a_reply_s_changed_calls_alone_when_asked_for() {
        use crate::doc_host::{DocHost, DocHostConfig};
        use nia_sync::chat_client::ChatDocSink;
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(nia_sync::DocsStore::open(dir.path()).unwrap());
        let host = DocHost::new(
            store.clone(),
            DocHostConfig {
                device_id: "viewer".into(),
                default_harness: nia_proto::HarnessId::Mock,
                edge: None,
            },
        );
        let handle = host.open("parts").unwrap();
        let sink = crate::chat2_host::EngineChatSink::new(&handle.doc_arc(), store, "parts")
            .with_handle(Arc::downgrade(&handle));
        let source = nia_doc::SessionDoc::init("parts").unwrap();
        let mut writer = nia_doc::SegmentWriter::begin(&source, "reply", "host", 0).unwrap();
        let call = |i: usize, output: Option<&str>| -> nia_doc::MessagePart {
            serde_json::from_value(serde_json::json!({
                "kind": "tool", "id": format!("t{i}"),
                "call": { "kind": "exec", "command": format!("echo {i}") },
                "resolved": output.is_some(), "output": output,
            }))
            .unwrap()
        };
        let mut calls: Vec<_> = (0..40).map(|i| call(i, Some("ok"))).collect();
        calls.push(call(40, None));
        writer.sync(&calls).unwrap();
        sink.apply_row(&source.export_snapshot().unwrap(), 1);
        let options = nia_doc::DiffOptions { part_patches: true };
        let mut patched = doc_messages_stream(handle.watch_messages(), handle.doc_arc(), options);
        let mut whole = doc_messages_stream(handle.watch_messages(), handle.doc_arc(), Default::default());
        async fn next(stream: &mut BoxStream<'static, serde_json::Value>) -> serde_json::Value {
            tokio::time::timeout(std::time::Duration::from_secs(2), stream.next())
                .await
                .unwrap()
                .unwrap()
        }
        let read = |value: serde_json::Value| serde_json::from_value::<nia_doc::TranscriptUpdate>(value).unwrap();
        let (mut a, mut b) = (vec![], vec![]);
        nia_doc::apply_transcript_frame(&mut a, read(next(&mut patched).await).frame).unwrap();
        nia_doc::apply_transcript_frame(&mut b, read(next(&mut whole).await).frame).unwrap();
        // The call in flight finishes, and the next arrives.
        calls[40] = call(40, Some("done"));
        calls.push(call(41, None));
        writer.sync(&calls).unwrap();
        sink.apply_row(&source.export_snapshot().unwrap(), 2);
        let value = next(&mut patched).await;
        assert!(value.get("upsert").is_none_or(|u| u.as_array().is_some_and(Vec::is_empty)), "{value}");
        let ids: Vec<_> = value["parts"].as_array().unwrap().iter().map(|p| p["part"]["id"].as_str().unwrap().to_owned()).collect();
        assert_eq!(ids, ["t40", "t41"]);
        nia_doc::apply_transcript_frame(&mut a, read(value).frame).unwrap();
        let value = next(&mut whole).await;
        assert!(value.get("parts").is_none(), "{value}");
        assert_eq!(value["upsert"].as_array().map(Vec::len), Some(1));
        nia_doc::apply_transcript_frame(&mut b, read(value).frame).unwrap();
        assert_eq!(a, b);
        assert_eq!(a[0].parts.len(), 42);
        host.shutdown_workers().await;
    }

    #[tokio::test]
    async fn context_only_commits_reach_remote_watch_and_reconnect() {
        let host = nia_doc::SessionDoc::init("context-chat").unwrap();
        host.update_context_usage(Some(42000), Some(200000))
            .unwrap();
        // The viewing engine reads a replicated document, with no harness process.
        let remote = Arc::new(nia_doc::SessionDoc::from_doc(loro::LoroDoc::new()));
        remote
            .doc()
            .import(&host.export_snapshot().unwrap())
            .unwrap();
        let (tx, rx) = watch::channel(crate::doc_host::TranscriptSnapshot::default());
        let mut stream = doc_messages_stream(rx, remote.clone(), Default::default());
        let first = stream.next().await.unwrap();
        assert_eq!(first["contextUsage"]["tokens"], 42000);
        assert!(first.get("reset").is_some());
        let version = host.doc().oplog_vv();
        host.update_context_usage(Some(0), None).unwrap();
        remote
            .doc()
            .import(
                &host
                    .doc()
                    .export(loro::ExportMode::updates(&version))
                    .unwrap(),
            )
            .unwrap();
        tx.send_replace(crate::doc_host::TranscriptSnapshot::default());
        let update = tokio::time::timeout(std::time::Duration::from_secs(1), stream.next())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(update["contextUsage"]["tokens"], 0);
        assert_eq!(update["contextUsage"]["window"], 200000);
        let mut reconnect = doc_messages_stream(tx.subscribe(), remote.clone(), Default::default());
        assert_eq!(
            reconnect.next().await.unwrap()["contextUsage"],
            update["contextUsage"]
        );
        remote.clear_context_usage().unwrap();
        tx.send_replace(crate::doc_host::TranscriptSnapshot::default());
        assert!(stream.next().await.unwrap()["contextUsage"].is_null());
    }
}

/// A chat opened while its doc is cold (not in the warm set, or its read
/// cache let go): the first `WatchDocMessages` frame comes from the doc's
/// newest entries, not from reading all of them.
#[cfg(test)]
mod cold_open_tests {
    use super::*;
    use crate::doc_host::{DocHost, DocHostConfig};
    use futures::StreamExt;
    use std::sync::Arc;
    use std::time::{Duration, Instant};
    use nia_doc::{MessagePart, MessageRole, MessageStatus, SessionDoc, SessionMessageEntry};

    /// Words for a synthetic chat: varied enough not to compress away.
    struct Words(u64);
    impl Words {
        const VOCAB: &'static [&'static str] = &[
            "the", "engine", "reads", "a", "chat", "document", "snapshot", "loro", "entry", "part",
            "tool", "output", "transcript", "frame", "tail", "known", "since", "cold", "warm",
            "cache", "import", "list", "container", "deep", "value", "json", "serialize", "hash",
            "order", "count", "delta", "upsert", "remove", "append", "reply", "assistant", "user",
            "prompt", "reasoning", "command", "cargo", "test", "build", "release", "window",
            "viewport", "skeleton", "latency", "milliseconds", "budget", "thread", "blocking",
        ];
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
        fn text(&mut self, bytes: usize) -> String {
            let mut out = String::with_capacity(bytes + 16);
            while out.len() < bytes {
                let word = Self::VOCAB[(self.next() % Self::VOCAB.len() as u64) as usize];
                out.push_str(word);
                // A number now and then: real text doesn't repeat this much.
                if self.next().is_multiple_of(5) {
                    out.push_str(&format!("{}", self.next() % 100_000));
                }
                out.push(if self.next().is_multiple_of(11) { '\n' } else { ' ' });
            }
            out
        }
    }

    /// One turn's worth: a prompt, or a reply with thinking, words and calls
    /// (~7 KB), as real chats hold them.
    fn synthetic_entry(i: usize, words: &mut Words) -> SessionMessageEntry {
        let id = format!("e{i:06}");
        if i.is_multiple_of(2) {
            return SessionMessageEntry {
                id: id.clone(),
                role: MessageRole::User,
                parts: vec![MessagePart::Text { id: format!("{id}-t"), text: words.text(300) }],
                created_at: i as i64,
                device_id: "host".into(),
                status: Some(MessageStatus::Complete),
                continuation_of: None,
                duration_ms: None,
            };
        }
        let mut parts = vec![MessagePart::Reasoning { id: format!("{id}-r"), text: words.text(900) }];
        parts.push(MessagePart::Text { id: format!("{id}-t0"), text: words.text(1200) });
        for call in 0..6 {
            parts.push(
                serde_json::from_value(serde_json::json!({
                    "kind": "tool",
                    "id": format!("{id}-c{call}"),
                    "call": { "kind": "exec", "command": words.text(60) },
                    "resolved": true,
                    "output": words.text(600),
                }))
                .unwrap(),
            );
        }
        parts.push(MessagePart::Text { id: format!("{id}-t1"), text: words.text(800) });
        SessionMessageEntry {
            id,
            role: MessageRole::Assistant,
            parts,
            created_at: i as i64,
            device_id: "host".into(),
            status: Some(MessageStatus::Complete),
            continuation_of: None,
            duration_ms: Some(1_000),
        }
    }

    /// A chat of `entries` entries, stored as the engine stores one (a
    /// chat2 snapshot), so a host opens it cold.
    fn store_synthetic_chat(store: &nia_sync::DocsStore, chat_id: &str, entries: usize) -> usize {
        let doc = SessionDoc::init(chat_id).unwrap();
        let mut words = Words(0x9e37_79b9_7f4a_7c15);
        for i in 0..entries {
            doc.push_message(&synthetic_entry(i, &mut words)).unwrap();
        }
        let bytes = doc.export_snapshot().unwrap();
        store
            .save_snapshot_with_cursor(chat_id, &bytes, 0, crate::chat2_host::CHAT2_DOC_EPOCH)
            .unwrap();
        bytes.len()
    }

    fn new_host(store: &Arc<nia_sync::DocsStore>) -> DocHost {
        DocHost::new(
            store.clone(),
            DocHostConfig {
                device_id: "viewer".into(),
                default_harness: nia_proto::HarnessId::Mock,
                edge: None,
            },
        )
    }

    /// What a reader holding these entries says it holds.
    fn known_of(entries: &[serde_json::Value]) -> Vec<(String, u64)> {
        entries
            .iter()
            .map(|e| (e["id"].as_str().unwrap().to_owned(), nia_doc::entry_sum(e)))
            .collect()
    }

    /// The transcript as a reader of the whole of it gets it.
    async fn whole_transcript(store: &Arc<nia_sync::DocsStore>, chat: &str) -> Vec<serde_json::Value> {
        let host = new_host(store);
        let handle = host.open(chat).unwrap();
        let rx = handle.watch_messages();
        let entries = rx.borrow().entries.clone();
        drop(rx);
        drop(handle);
        host.shutdown_workers().await;
        entries.iter().map(|e| serde_json::to_value(&**e).unwrap()).collect()
    }

    /// A reader holding a long chat's rows opens it cold: what changed among
    /// its newest entries comes first, without waiting on the whole read;
    /// then `since` from the rows as it then holds them, then live deltas.
    /// Its rows end as the transcript.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_reader_holding_rows_gets_a_cold_chats_newest_changes_first() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(nia_sync::DocsStore::open(dir.path()).unwrap());
        let chat = "long";
        assert!(store_synthetic_chat(&store, chat, 400) > 1 << 20);
        let whole: Vec<SessionMessageEntry> = whole_transcript(&store, chat)
            .await
            .into_iter()
            .map(|e| serde_json::from_value(e).unwrap())
            .collect();
        let n = whole.len();
        // What the reader holds: all but the newest three, two of them as
        // they were before a change (an old reply, one among the newest).
        let mut held = whole[..n - 3].to_vec();
        for at in [11, n - 5] {
            assert!(held[at].parts.len() > 1, "a reply");
            held[at].parts.truncate(1);
        }
        let known: Vec<(String, u64)> =
            held.iter().map(|e| (e.id.clone(), nia_doc::entry_sum_of(e))).collect();

        let host = new_host(&store);
        let handle = host.open(chat).unwrap();
        // The whole read held up: the first frame mustn't wait on it.
        let blocked = handle.clone();
        let (locked_tx, locked_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let blocker = std::thread::spawn(move || {
            blocked.import_transcript(|| {
                locked_tx.send(()).unwrap();
                release_rx.recv().unwrap();
            })
        });
        locked_rx.recv().unwrap();
        let options = nia_doc::DiffOptions { part_patches: true };
        let mut stream = tokio::time::timeout(
            Duration::from_secs(5),
            since_doc_messages_stream(host.clone(), chat.into(), options, known.clone()),
        )
        .await
        .expect("the first frame mustn't wait on the whole read")
        .unwrap();
        let preview = tokio::time::timeout(Duration::from_secs(5), stream.next())
            .await
            .expect("the first frame mustn't wait on the whole read")
            .unwrap();
        release_tx.send(()).unwrap();
        blocker.join().unwrap();
        assert_eq!(preview["historyPending"], true);
        assert!(preview.get("since").is_none());
        let ids: Vec<&str> =
            preview["reset"].as_array().unwrap().iter().map(|e| e["id"].as_str().unwrap()).collect();
        let newest: Vec<&str> = [n - 5, n - 3, n - 2, n - 1].iter().map(|&i| whole[i].id.as_str()).collect();
        assert_eq!(ids, newest, "of the newest entries, only what changed");
        // As the app takes an opening tail into rows it holds.
        let mut rows = held.clone();
        for entry in preview["reset"].as_array().unwrap() {
            let entry: SessionMessageEntry = serde_json::from_value(entry.clone()).unwrap();
            match rows.iter_mut().find(|e| e.id == entry.id) {
                Some(row) => *row = entry,
                None => rows.push(entry),
            }
        }
        // Then what changed since, from those rows.
        let since = stream.next().await.unwrap();
        assert_eq!(since["since"], true);
        let upserts: Vec<&str> =
            since["upsert"].as_array().unwrap().iter().map(|u| u["entry"]["id"].as_str().unwrap()).collect();
        assert_eq!(upserts, [whole[11].id.as_str()], "the older change, nothing of the tail again");
        let order = since["orderSum"].as_u64();
        let update: nia_doc::TranscriptUpdate = serde_json::from_value(since).unwrap();
        nia_doc::apply_transcript_frame(&mut rows, update.frame).unwrap();
        assert_eq!(rows, whole);
        assert_eq!(order, Some(nia_doc::order_sum(rows.iter().map(|e| e.id.as_str()))));
        // Then live changes, as deltas.
        handle.write_user_message("live", "after", 1).unwrap();
        let live = tokio::time::timeout(Duration::from_secs(5), stream.next()).await.unwrap().unwrap();
        let update: nia_doc::TranscriptUpdate = serde_json::from_value(live).unwrap();
        nia_doc::apply_transcript_frame(&mut rows, update.frame).unwrap();
        assert_eq!(rows.len(), n + 1);
        assert_eq!(rows.last().unwrap().id, "live");
        drop(stream);

        // Nothing among the newest entries changed: the `since` frame alone.
        let mut known: Vec<(String, u64)> =
            rows.iter().map(|e| (e.id.clone(), nia_doc::entry_sum_of(e))).collect();
        known[11].1 = 0;
        let mut again = since_doc_messages_stream(host.clone(), chat.into(), options, known).await.unwrap();
        let first = again.next().await.unwrap();
        assert_eq!(first["since"], true);
        assert!(first.get("historyPending").is_none());
        assert_eq!(first["upsert"][0]["entry"]["id"], whole[11].id.as_str());
        drop(again);
        drop(handle);
        host.shutdown_workers().await;
    }

    fn median(mut v: Vec<Duration>) -> Duration {
        v.sort();
        v[v.len() / 2]
    }

    /// Time from a `WatchDocMessages` request to its first frame (and to
    /// the whole history) for a cold doc: (a) the opening tail, no `known`;
    /// (b) `known` all but the newest few entries; and (b) again on the doc
    /// warm. Each frame is serialized as the RPC layer would. Run with:
    /// `cargo test --release -p nia-engine --lib cold_open_first_frame -- --ignored --nocapture`
    /// (`NIA_COLD_OPEN_ENTRIES=4000,20000` for other sizes).
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    #[ignore = "benchmark: builds tens of MB of chat"]
    async fn cold_open_first_frame_bench() {
        const RUNS: usize = 7;
        let sizes: Vec<usize> = std::env::var("NIA_COLD_OPEN_ENTRIES")
            .ok()
            .map(|v| v.split(',').map(|n| n.parse().unwrap()).collect())
            .unwrap_or_else(|| vec![4_000, 20_000]);
        for entries in sizes {
            let dir = tempfile::tempdir().unwrap();
            let store = Arc::new(nia_sync::DocsStore::open(dir.path()).unwrap());
            let chat = "bench";
            let built = Instant::now();
            let snapshot = store_synthetic_chat(&store, chat, entries);
            // The reader's rows: all but the newest three entries.
            let whole = whole_transcript(&store, chat).await;
            let json_bytes: usize = whole.iter().map(|e| e.to_string().len()).sum();
            let known = known_of(&whole[..whole.len() - 3]);
            eprintln!(
                "\n{entries} entries: snapshot {:.1} MB, transcript JSON {:.1} MB (built in {:.1?})",
                snapshot as f64 / 1e6,
                json_bytes as f64 / 1e6,
                built.elapsed()
            );
            // What any first frame waits on: the doc's snapshot loaded and imported.
            let mut opens = Vec::new();
            for _ in 0..RUNS {
                let host = new_host(&store);
                let start = Instant::now();
                let handle = tokio::task::spawn_blocking({
                    let host = host.clone();
                    move || host.open(chat).unwrap()
                })
                .await
                .unwrap();
                opens.push(start.elapsed());
                drop(handle);
                host.shutdown_workers().await;
            }
            eprintln!("  open alone (load + import)  {:>8.1?}", median(opens));
            let mut results = Vec::new();
            for scenario in ["(a) opening tail, cold", "(b) known, cold", "(b) known, warm"] {
                let (mut first, mut rest, mut bytes) = (Vec::new(), Vec::new(), (0, 0));
                for _ in 0..RUNS {
                    let host = new_host(&store);
                    let options = nia_doc::DiffOptions { part_patches: true };
                    if scenario.ends_with("warm") {
                        // Viewed a moment ago: open, its reader gone, its
                        // read cache kept.
                        let mut viewed =
                            since_doc_messages_stream(host.clone(), chat.into(), options, known.clone())
                                .await
                                .unwrap();
                        while let Some(frame) = viewed.next().await {
                            if frame.get("historyPending").is_none() {
                                break;
                            }
                        }
                    }
                    let start = Instant::now();
                    let mut stream = if scenario.starts_with("(a)") {
                        opening_doc_messages_stream(host.clone(), chat.into(), options).await.unwrap()
                    } else {
                        since_doc_messages_stream(host.clone(), chat.into(), options, known.clone())
                            .await
                            .unwrap()
                    };
                    let frame = stream.next().await.unwrap();
                    bytes.0 = serde_json::to_vec(&frame).unwrap().len();
                    first.push(start.elapsed());
                    // The whole history: (a)'s full reset, (b)'s `since`.
                    if frame.get("historyPending").is_some() {
                        let frame = stream.next().await.unwrap();
                        bytes.1 = serde_json::to_vec(&frame).unwrap().len();
                    }
                    rest.push(start.elapsed());
                    drop(stream);
                    host.shutdown_workers().await;
                }
                results.push((scenario, median(first), median(rest), bytes));
            }
            for (scenario, first, rest, (first_bytes, rest_bytes)) in results {
                eprintln!(
                    "  {scenario:<24} first frame {first:>8.1?} ({first_bytes} B)   whole history {rest:>8.1?} ({rest_bytes} B)"
                );
            }
        }
    }
}
