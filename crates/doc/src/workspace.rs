//! Workspace entity state shared by the registry replica and the workspace view,
//! plus the lenient row shapes the registry decodes.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use nia_proto::{Chat, ChatConfig, Device, Session, SessionStatus, Space};

/// Everything in the workspace registry replica, materialized.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceState {
    pub devices: Vec<Device>,
    pub spaces: Vec<Space>,
    pub chats: Vec<Chat>,
    pub sessions: Vec<Session>,
}

/// Result of a `delete_space` cascade — the chat ids removed alongside the
/// space so the engine can drop local run state / doc-host handles.
#[derive(Debug, Clone, PartialEq)]
pub struct DeletedSpace {
    pub existed: bool,
    pub chat_ids: Vec<String>,
}

fn dt(ms: i64) -> DateTime<Utc> {
    DateTime::from_timestamp_millis(ms).unwrap_or(DateTime::UNIX_EPOCH)
}

// ── doc-resident row shapes (epoch-millis timestamps) ───────────────────────

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RawDevice {
    id: String,
    name: String,
    platform: String,
    #[serde(default)]
    last_seen_at: Option<i64>,
    #[serde(default)]
    created_at: Option<i64>,
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    cursor_sdk_version: Option<String>,
    #[serde(default)]
    cursor_sdk_engine_version: Option<String>,
    #[serde(default)]
    capabilities: Vec<String>,
}

impl From<RawDevice> for Device {
    fn from(raw: RawDevice) -> Self {
        let sdk_version = raw
            .cursor_sdk_version
            .filter(|_| raw.version.is_some() && raw.version == raw.cursor_sdk_engine_version);
        Device {
            id: raw.id,
            name: raw.name,
            platform: raw.platform,
            last_seen_at: raw.last_seen_at.map(dt),
            created_at: raw.created_at.map(dt),
            version: raw.version,
            cursor_sdk_version: sdk_version,
            capabilities: raw.capabilities,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RawSpace {
    id: String,
    device_id: String,
    path: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    git_detected: bool,
    #[serde(default)]
    git_checked_at: Option<i64>,
    #[serde(default)]
    checkout_id: Option<String>,
    #[serde(default)]
    repository_id: Option<String>,
    github_repo: Option<String>,
    /// (Read leniently: a malformed icon is no icon, never a lost row.)
    #[serde(default)]
    icon: Option<serde_json::Value>,
    #[serde(default)]
    created_at: i64,
}

impl From<RawSpace> for Space {
    fn from(raw: RawSpace) -> Self {
        let icon = raw
            .icon
            .and_then(|v| serde_json::from_value::<nia_proto::SpaceIcon>(v).ok())
            .and_then(|icon| icon.normalized().ok().flatten());
        Space {
            icon,
            id: raw.id,
            device_id: raw.device_id,
            path: raw.path,
            name: raw.name,
            git_detected: raw.git_detected,
            git_checked_at: raw.git_checked_at.map(dt),
            checkout_id: raw.checkout_id,
            repository_id: raw.repository_id,
            github_repo: raw.github_repo,
            created_at: dt(raw.created_at),
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RawChat {
    id: String,
    device_id: String,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    archived: bool,
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default)]
    branch: Option<String>,
    #[serde(default)]
    checkout_id: Option<String>,
    #[serde(default)]
    source_context: Option<nia_proto::ConversationSourceContext>,
    /// LENIENT: a config this build can't decode (a harness/reasoning/sandbox
    /// id from a NEWER peer — field incident: pre-v0.2.10 laptops dropped
    /// every `"opencode"` chat row wholesale, so new sessions silently never
    /// appeared in the sidebar) degrades to `None` instead of failing the
    /// row. The chat stays visible and selectable with generic defaults;
    /// up-to-date devices still see the real config.
    #[serde(default, deserialize_with = "lenient_chat_config")]
    config: Option<ChatConfig>,
    #[serde(default)]
    last_message_preview: Option<String>,
    #[serde(default)]
    last_message_at: Option<i64>,
    #[serde(default)]
    created_at: i64,
    #[serde(default)]
    harness_session_id: Option<String>,
    #[serde(default)]
    harness_session_cwd: Option<String>,
    #[serde(default)]
    harness_session_harness: Option<String>,
    #[serde(default)]
    space_id: Option<String>,
    #[serde(default)]
    last_seen_at: Option<i64>,
    #[serde(default)]
    room_gen: Option<u32>,
    #[serde(default)]
    parent_chat_id: Option<String>,
    /// LENIENT, as `config`: a kind from a newer peer reads as none.
    #[serde(default, deserialize_with = "nia_proto::lenient_child_kind")]
    child_kind: Option<nia_proto::ChildKind>,
    /// Its sleep, a field apiece so each is its own last write
    /// ([`crate::RegistryDoc::set_chat_sleep`]): until (ms; none, awake),
    /// when it was put to sleep, and when it woke early.
    #[serde(default)]
    sleep_until: Option<i64>,
    #[serde(default)]
    slept_at: Option<i64>,
    #[serde(default)]
    sleep_woke_at: Option<i64>,
    /// The Bot whose home chat this is (absent on older peers).
    #[serde(default)]
    bot_id: Option<String>,
    #[serde(default)]
    bot_heartbeat: bool,
}

/// Decode a chat row's `config` leniently: unknown enum values (a newer
/// peer's harness id, reasoning level or sandbox mode) cost the CONFIG, not
/// the row. Mirrors the transcript salvage rule: a missing field must cost
/// at most what the field carried.
fn lenient_chat_config<'de, D>(deserializer: D) -> Result<Option<ChatConfig>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(value.and_then(|value| match serde_json::from_value::<ChatConfig>(value) {
        Ok(config) => Some(config),
        Err(err) => {
            tracing::warn!(error = %err, "chat config from a newer peer; showing the row without it");
            None
        }
    }))
}

impl From<RawChat> for Chat {
    fn from(raw: RawChat) -> Self {
        Chat {
            id: raw.id,
            device_id: raw.device_id,
            title: raw.title,
            archived: raw.archived,
            cwd: raw.cwd,
            branch: raw.branch,
            checkout_id: raw.checkout_id,
            source_context: raw.source_context,
            config: raw.config,
            last_message_preview: raw.last_message_preview,
            last_message_at: raw.last_message_at.map(dt),
            created_at: dt(raw.created_at),
            harness_session_id: raw.harness_session_id,
            harness_session_cwd: raw.harness_session_cwd,
            harness_session_harness: raw.harness_session_harness,
            space_id: raw.space_id,
            last_seen_at: raw.last_seen_at.map(dt),
            room_gen: raw.room_gen,
            parent_chat_id: raw.parent_chat_id,
            child_kind: raw.child_kind,
            sleep: raw.sleep_until.map(|until| nia_proto::ChatSleep {
                until: dt(until),
                at: dt(raw.slept_at.unwrap_or(until)),
                woke_at: raw.sleep_woke_at.map(dt),
            }),
            bot_id: raw.bot_id,
            bot_heartbeat: raw.bot_heartbeat,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RawSession {
    #[serde(default)]
    last_turn_outcome: Option<nia_proto::NativeTurnOutcome>,
    #[serde(default)]
    terminal_activity: Option<nia_proto::TerminalActivity>,
    #[serde(default)]
    last_completed_turn: Option<String>,
    chat_id: String,
    device_id: String,
    status: SessionStatus,
    #[serde(default)]
    started_at: Option<i64>,
    #[serde(default)]
    updated_at: i64,
    #[serde(default)]
    running_subagents: u32,
    #[serde(default)]
    background_tasks: Vec<nia_proto::BackgroundTask>,
    /// LENIENT, as a chat's `config`: a wait this build can't read (a newer
    /// peer's) costs the wait, not the row.
    #[serde(default, deserialize_with = "lenient_waiting")]
    waiting: Option<nia_proto::SessionWaiting>,
    #[serde(default)]
    blocked_on_wait: bool,
}

fn lenient_waiting<'de, D>(deserializer: D) -> Result<Option<nia_proto::SessionWaiting>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(value.and_then(|value| serde_json::from_value(value).ok()))
}

impl From<RawSession> for Session {
    fn from(raw: RawSession) -> Self {
        Session {
            last_completed_turn: raw.last_completed_turn,
            chat_id: raw.chat_id,
            device_id: raw.device_id,
            status: raw.status,
            started_at: raw.started_at.map(dt),
            updated_at: dt(raw.updated_at),
            last_turn_outcome: raw.last_turn_outcome,
            terminal_activity: raw.terminal_activity,
            running_subagents: raw.running_subagents,
            background_tasks: raw.background_tasks,
            waiting: raw.waiting,
            blocked_on_wait: raw.blocked_on_wait,
        }
    }
}
