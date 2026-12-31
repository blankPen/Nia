//! Channel-neutral events and delivery records.
//!
//! Platform adapters belong in the engine. This module deliberately contains
//! no SDK types so the Bot domain remains independent of Feishu and future
//! channels.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ChannelKind {
    Feishu,
}

impl ChannelKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Feishu => "feishu",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum ChannelMode {
    #[default]
    Mention,
    All,
    Direct,
}

impl ChannelMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Mention => "mention",
            Self::All => "all",
            Self::Direct => "direct",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ChannelCapabilities {
    pub direct_message: bool,
    pub group_message: bool,
    pub mention: bool,
    pub thread_reply: bool,
    pub rich_text: bool,
    pub cards: bool,
    pub choices: bool,
    pub attachments_in: bool,
    pub attachments_out: bool,
    pub message_update: bool,
    pub idempotency: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_text_length: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChannelBinding {
    pub id: String,
    pub bot_id: String,
    pub channel: ChannelKind,
    /// Optional legacy Webhook tenant scope. lark-cli events omit it, so an
    /// empty value accepts the app's authorized tenant.
    pub tenant_id: String,
    /// Empty means the Bot accepts direct messages. A non-empty value scopes
    /// the binding to one configured group chat.
    pub conversation_id: String,
    /// The Feishu app id is local to this binding. The app secret below stays
    /// in the local Bot ledger and is never serialized to peers or returned to
    /// the UI.
    #[serde(default)]
    pub app_id: Option<String>,
    #[serde(default, skip_serializing)]
    pub app_secret: Option<String>,
    #[serde(default)]
    pub credentials_configured: bool,
    #[serde(default)]
    pub mode: ChannelMode,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub allowed_users: Vec<String>,
    #[serde(default)]
    pub admin_users: Vec<String>,
    #[serde(default)]
    pub default_project: Option<String>,
    #[serde(default)]
    pub default_branch: Option<String>,
    #[serde(default = "default_true")]
    pub notify_progress: bool,
    #[serde(default = "default_true")]
    pub notify_delivery: bool,
    #[serde(default = "default_now")]
    pub created_at: DateTime<Utc>,
    #[serde(default = "default_now")]
    pub updated_at: DateTime<Utc>,
}

fn default_true() -> bool {
    true
}

fn default_now() -> DateTime<Utc> {
    Utc::now()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelUser {
    pub id: String,
    pub display_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplyTarget {
    pub conversation_id: String,
    pub message_id: Option<String>,
    /// The message to reply under (`om_`). A Feishu topic is addressed by the
    /// root message that started it.
    pub thread_id: Option<String>,
    /// A Feishu topic id (`omt_`), when the platform supplied one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub topic_id: Option<String>,
}

/// 一条入站渠道消息对应的回复路由：主会话的自然语言回复按它回写原会话/线程。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChannelReplyRoute {
    pub message_id: String,
    pub binding_id: String,
    pub conversation_id: String,
    #[serde(default)]
    pub reply_message_id: Option<String>,
    #[serde(default)]
    pub thread_id: Option<String>,
    pub direct: bool,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboundEvent {
    pub event_id: String,
    pub binding_id: String,
    pub channel: ChannelKind,
    #[serde(default)]
    pub tenant_id: Option<String>,
    pub sender: ChannelUser,
    pub reply_target: ReplyTarget,
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<AttachmentRef>,
    /// Whether the source conversation is a one-to-one chat.  Admission uses
    /// this before any model call so group messages cannot reach a direct-only
    /// binding.
    #[serde(default)]
    pub direct: bool,
    /// Whether the Bot was explicitly mentioned in a group message.
    #[serde(default)]
    pub mentioned: bool,
    pub received_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutboundMessage {
    pub binding_id: String,
    #[serde(default = "default_channel")]
    pub channel: ChannelKind,
    pub target: ReplyTarget,
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<AttachmentRef>,
    /// Optional channel-neutral rich content. Adapters may render it as a
    /// card or fall back to `text` when that capability is unavailable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<OutboundContent>,
    pub kind: String,
    pub idempotency_key: String,
}

/// A platform-neutral reference. The bytes remain owned by the channel or
/// upload store and never enter the Bot prompt implicitly.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachmentRef {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OutboundContent {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub markdown: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card: Option<OutboundCard>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OutboundCard {
    pub title: String,
    pub body: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub choices: Vec<OutboundChoice>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OutboundChoice {
    pub id: String,
    pub label: String,
    /// Opaque action data. It must carry the ticket/version/idempotency
    /// context needed by the receiving Bot before any state mutation.
    pub value: serde_json::Value,
}

/// A Bot's dedicated Channel conversation. It shares the Bot's folder
/// (SOUL/MEMORY/memory) but keeps its own history, separate from the main
/// chat the person talks to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelSession {
    pub chat_id: String,
    pub bot_id: String,
    pub channel: ChannelKind,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// One admitted Channel message queued into a chat (the Channel session or
/// a topic-bound worker). The row keeps the delivery target so a later
/// assistant reply can be sent back to the exact Feishu conversation/topic.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelTurn {
    pub queued_id: String,
    pub chat_id: String,
    pub bot_id: String,
    pub binding_id: String,
    pub conversation_id: String,
    pub thread_id: Option<String>,
    pub topic_id: Option<String>,
    pub external_message_id: String,
    pub sender_id: String,
    pub created_at: DateTime<Utc>,
    pub replied_at: Option<DateTime<Utc>>,
}

/// A Feishu topic bound one-to-one to a worker ticket. `origin_message_id`
/// is the inbound message that opened the ticket; `root_id`/`topic_id` are
/// aliases when the platform provided them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TopicBinding {
    pub id: String,
    pub bot_id: String,
    pub binding_id: String,
    pub conversation_id: String,
    pub topic_id: Option<String>,
    pub root_id: Option<String>,
    pub origin_message_id: String,
    pub ticket_id: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

fn default_channel() -> ChannelKind {
    ChannelKind::Feishu
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutboxItem {
    pub id: i64,
    pub message: OutboundMessage,
    pub attempts: u32,
    pub activity_trace: Option<String>,
    pub activity_ticket: Option<String>,
}

impl ChannelBinding {
    /// Apply the binding's admission rules before forwarding text to a Bot.
    /// An empty allow-list means all users in the bound conversation are
    /// allowed.  Direct bindings still require a direct conversation, while
    /// mention bindings require an explicit mention in groups.
    pub fn admits(&self, event: &InboundEvent) -> bool {
        if !self.enabled || event.binding_id != self.id || event.channel != self.channel {
            return false;
        }
        if !self.tenant_id.is_empty()
            && event.tenant_id.as_deref().is_some_and(|tenant| tenant != self.tenant_id)
        {
            return false;
        }
        if !self.allowed_users.is_empty() && !self.allowed_users.iter().any(|id| id == &event.sender.id) {
            return false;
        }
        match self.mode {
            ChannelMode::Direct => event.direct,
            ChannelMode::Mention => event.direct || event.mentioned,
            ChannelMode::All => true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binding_defaults_to_enabled_notifications() {
        let json = r#"{"id":"b","botId":"bot","channel":"feishu","tenantId":"t","conversationId":"c","createdAt":"2026-12-21T00:00:00Z","updatedAt":"2026-12-21T00:00:00Z"}"#;
        let binding: ChannelBinding = serde_json::from_str(json).expect("binding");
        assert!(binding.enabled);
        assert!(binding.notify_progress);
        assert!(binding.notify_delivery);
    }

    #[test]
    fn admission_rejects_unlisted_users_and_unmentioned_group_messages() {
        let now = chrono::Utc::now();
        let binding = ChannelBinding { id: "b".into(), bot_id: "bot".into(), channel: ChannelKind::Feishu,
            tenant_id: "t".into(), conversation_id: "c".into(), app_id: None, app_secret: None, credentials_configured: false, mode: ChannelMode::Mention,
            enabled: true, allowed_users: vec!["u1".into()], admin_users: vec![], default_project: None,
            default_branch: None, notify_progress: true, notify_delivery: true, created_at: now, updated_at: now };
        let event = InboundEvent { event_id: "e".into(), binding_id: "b".into(), channel: ChannelKind::Feishu,
            tenant_id: Some("t".into()),
            sender: ChannelUser { id: "u2".into(), display_name: None }, reply_target: ReplyTarget {
                conversation_id: "c".into(), message_id: None, thread_id: None, topic_id: None }, text: "hi".into(),
            attachments: Vec::new(),
            direct: false, mentioned: false, received_at: now };
        assert!(!binding.admits(&event));
        let mut event = event;
        event.sender.id = "u1".into();
        assert!(!binding.admits(&event));
        event.mentioned = true;
        assert!(binding.admits(&event));
    }
}
