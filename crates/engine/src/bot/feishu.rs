//! Feishu channel adapter for Bot messages and lark-cli event integration.

use async_trait::async_trait;
use tokio::io::AsyncWriteExt;

use nia_bot::{AttachmentRef, ChannelBinding, ChannelCapabilities, ChannelKind, ChannelUser, InboundEvent, OutboundMessage, ReplyTarget};

use super::channel_host::{ChannelAdapter, ChannelError};

#[derive(Clone)]
pub struct FeishuConfig {
    pub app_id: String,
    pub app_secret: String,
    pub api_base: String,
}

impl FeishuConfig {
    pub fn from_env() -> Option<Self> {
        let app_id = std::env::var("NIA_FEISHU_APP_ID").ok()?.trim().to_owned();
        let app_secret = std::env::var("NIA_FEISHU_APP_SECRET").ok()?.trim().to_owned();
        if app_id.is_empty() || app_secret.is_empty() { return None; }
        Some(Self { app_id, app_secret,
            api_base: std::env::var("NIA_FEISHU_API_BASE").unwrap_or_else(|_| "https://open.feishu.cn".into()) })
    }

}

/// Configure the same lark-cli profile used by the event consumer. The
/// secret travels through stdin and is then owned by lark-cli's credential
/// store, so the event path does not need a tenant key or a raw HTTP token.
pub async fn configure_lark_cli(app_id: &str, app_secret: &str) -> Result<(), ChannelError> {
    let mut child = tokio::process::Command::new("lark-cli")
        .args(["config", "init", "--app-id", app_id.trim(), "--app-secret-stdin"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|error| ChannelError::Failed(format!("lark-cli config: {error}")))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(format!("{}\n", app_secret.trim()).as_bytes()).await
            .map_err(|error| ChannelError::Failed(format!("lark-cli config input: {error}")))?;
    }
    let output = child.wait_with_output().await
        .map_err(|error| ChannelError::Failed(format!("lark-cli config wait: {error}")))?;
    if !output.status.success() {
        let detail = String::from_utf8_lossy(&output.stderr).trim().chars().take(240).collect::<String>();
        return Err(ChannelError::Failed(if detail.is_empty() { "lark-cli could not save Feishu credentials".into() } else { detail }));
    }
    Ok(())
}

pub async fn probe_lark_cli() -> Result<(), ChannelError> {
    let output = tokio::process::Command::new("lark-cli")
        .args(["auth", "status", "--json"])
        .output().await
        .map_err(|error| ChannelError::Failed(format!("lark-cli auth status: {error}")))?;
    if !output.status.success() {
        let detail = String::from_utf8_lossy(&output.stderr).trim().chars().take(240).collect::<String>();
        return Err(ChannelError::Failed(if detail.is_empty() { "lark-cli Feishu authorization is unavailable".into() } else { detail }));
    }
    let body: serde_json::Value = serde_json::from_slice(&output.stdout)
        .map_err(|error| ChannelError::Failed(format!("lark-cli auth status JSON: {error}")))?;
    let available = body.pointer("/identities/bot/available").and_then(serde_json::Value::as_bool).unwrap_or(false);
    if !available {
        return Err(ChannelError::Failed(body.pointer("/identities/bot/message").and_then(serde_json::Value::as_str)
            .unwrap_or("lark-cli Feishu bot authorization is not ready").into()));
    }
    Ok(())
}

#[derive(Clone, Default)]
pub struct FeishuAdapter;

impl FeishuAdapter {
    pub fn new(_config: FeishuConfig) -> Self { Self }
}

/// Convert a Feishu v2 message event into the platform-neutral ingress model.
/// Signature verification and HTTP acknowledgement belong to the transport
/// layer. This function is pure and therefore easy to exercise with fixtures.
pub fn parse_message_event(binding_id: &str, payload: &serde_json::Value) -> Result<InboundEvent, ChannelError> {
    let event_id = payload.get("event_id").and_then(serde_json::Value::as_str)
        .or_else(|| payload.pointer("/header/event_id").and_then(serde_json::Value::as_str))
        .ok_or_else(|| ChannelError::Failed("feishu event_id missing".into()))?;
    let tenant_id = payload.pointer("/header/tenant_key").and_then(serde_json::Value::as_str).map(str::to_owned);
    if payload.get("type").and_then(serde_json::Value::as_str) == Some("card.action.trigger")
        || payload.pointer("/header/event_type").and_then(serde_json::Value::as_str) == Some("card.action.trigger") {
        let conversation_id = payload.get("chat_id").and_then(serde_json::Value::as_str)
            .or_else(|| payload.pointer("/event/open_chat_id")
            .or_else(|| payload.pointer("/event/context/open_chat_id"))
            .and_then(serde_json::Value::as_str))
            .ok_or_else(|| ChannelError::Failed("Feishu card chat_id missing".into()))?;
        let sender_id = payload.get("sender_id").and_then(serde_json::Value::as_str)
            .or_else(|| payload.pointer("/event/operator/open_id").and_then(serde_json::Value::as_str))
            .unwrap_or("unknown");
        let action = payload.get("action").cloned()
            .or_else(|| payload.pointer("/event/action/value").cloned())
            .unwrap_or(serde_json::Value::Null);
        let text = format!("[Feishu 卡片操作] {}", serde_json::to_string(&action).unwrap_or_default());
        let message_id = payload.get("message_id").and_then(serde_json::Value::as_str)
            .or_else(|| payload.pointer("/event/open_message_id").and_then(serde_json::Value::as_str))
            .map(str::to_owned);
        return Ok(InboundEvent {
            event_id: event_id.into(), binding_id: binding_id.into(), channel: ChannelKind::Feishu,
            tenant_id,
            sender: ChannelUser { id: sender_id.into(), display_name: None },
            reply_target: ReplyTarget { conversation_id: conversation_id.into(), message_id, thread_id: None },
            text, attachments: Vec::new(), direct: false, mentioned: true, received_at: chrono::Utc::now(),
        });
    }
    let message_id = payload.get("message_id").and_then(serde_json::Value::as_str)
        .or_else(|| payload.get("id").and_then(serde_json::Value::as_str))
        .or_else(|| payload.pointer("/event/message/message_id").and_then(serde_json::Value::as_str))
        .ok_or_else(|| ChannelError::Failed("feishu message_id missing".into()))?;
    let conversation_id = payload.get("chat_id").and_then(serde_json::Value::as_str)
        .or_else(|| payload.pointer("/event/message/chat_id")
        .or_else(|| payload.pointer("/event/open_chat_id"))
        .or_else(|| payload.pointer("/event/context/open_chat_id"))
        .and_then(serde_json::Value::as_str))
        .ok_or_else(|| ChannelError::Failed("feishu chat_id missing".into()))?;
    let sender_id = payload.get("sender_id").and_then(serde_json::Value::as_str)
        .or_else(|| payload.pointer("/event/sender/sender_id/open_id").and_then(serde_json::Value::as_str))
        .unwrap_or("unknown");
    let content = payload.get("content").and_then(serde_json::Value::as_str)
        .or_else(|| payload.pointer("/event/message/content").and_then(serde_json::Value::as_str));
    let text = if payload.get("content").is_some() {
        content.unwrap_or_default().trim().to_owned()
    } else {
        content
        .and_then(|content| serde_json::from_str::<serde_json::Value>(content).ok())
        .and_then(|content| content.get("text").and_then(serde_json::Value::as_str).map(str::to_owned))
        .unwrap_or_default()
    };
    let attachments = payload.pointer("/event/message/content").and_then(serde_json::Value::as_str)
        .and_then(|content| serde_json::from_str::<serde_json::Value>(content).ok())
        .into_iter()
        .flat_map(|content| ["image_key", "file_key", "file_name"].into_iter().filter_map(move |key| {
            content.get(key).and_then(serde_json::Value::as_str).map(|id| AttachmentRef {
                id: id.to_owned(), name: content.get("file_name").and_then(serde_json::Value::as_str).map(str::to_owned),
                mime_type: None, size: None,
            })
        }))
        .collect::<Vec<_>>();
    let direct = payload.get("chat_type").and_then(serde_json::Value::as_str)
        .or_else(|| payload.pointer("/event/message/chat_type").and_then(serde_json::Value::as_str))
        .map(|kind| kind == "p2p" || kind == "direct").unwrap_or(false);
    let mentioned = payload.get("mentions").and_then(serde_json::Value::as_array)
        .or_else(|| payload.pointer("/event/message/mentions").and_then(serde_json::Value::as_array))
        .is_some_and(|mentions| !mentions.is_empty())
        || text.contains("@Bot") || text.contains("@bot");
    let thread_id = payload.get("root_id").and_then(serde_json::Value::as_str)
        .or_else(|| payload.pointer("/event/message/root_id").and_then(serde_json::Value::as_str))
        .map(str::to_owned);
    Ok(InboundEvent { event_id: event_id.into(), binding_id: binding_id.into(), channel: ChannelKind::Feishu,
        tenant_id,
        sender: ChannelUser { id: sender_id.into(), display_name: None },
        reply_target: ReplyTarget { conversation_id: conversation_id.into(), message_id: Some(message_id.into()), thread_id },
        text, attachments, direct, mentioned, received_at: chrono::Utc::now() })
}

pub fn resolve_binding_id(store: &nia_bot::BotStore, payload: &serde_json::Value) -> Result<String, ChannelError> {
    let conversation_id = payload.get("chat_id").and_then(serde_json::Value::as_str)
        .or_else(|| payload.pointer("/event/message/chat_id").and_then(serde_json::Value::as_str))
        .ok_or_else(|| ChannelError::Failed("feishu chat_id missing".into()))?;
    let tenant_id = payload.pointer("/header/tenant_key").and_then(serde_json::Value::as_str).unwrap_or_default();
    let direct = payload.get("chat_type").and_then(serde_json::Value::as_str)
        .or_else(|| payload.pointer("/event/message/chat_type").and_then(serde_json::Value::as_str))
        .is_some_and(|kind| kind == "p2p" || kind == "direct");
    let bindings = store.all_channel_bindings().map_err(|error| ChannelError::Failed(format!("list Feishu bindings: {error}")))?;
    let candidates = bindings.into_iter().filter(|binding| {
        binding.enabled && binding.channel == ChannelKind::Feishu
            && (binding.tenant_id.is_empty() || tenant_id.is_empty() || binding.tenant_id == tenant_id)
            && if direct { true } else { binding.conversation_id == conversation_id }
    }).collect::<Vec<_>>();
    if direct {
        let mut bot_ids = candidates.iter().map(|binding| binding.bot_id.as_str()).collect::<Vec<_>>();
        bot_ids.sort_unstable();
        bot_ids.dedup();
        if bot_ids.len() > 1 {
            return Err(ChannelError::Failed("multiple Bots accept Feishu direct messages; configure one direct binding".into()));
        }
        return candidates.iter()
            .find(|binding| binding.conversation_id.is_empty())
            .or_else(|| candidates.first())
            .cloned()
            .map(|binding| binding.id)
            .ok_or_else(|| ChannelError::Failed("no Bot is configured to accept Feishu direct messages".into()));
    }
    candidates.into_iter().find(|binding| !binding.conversation_id.is_empty())
        .map(|binding| binding.id)
        .ok_or_else(|| ChannelError::Failed("this Feishu group is not configured for a Bot".into()))
}

/// Validate the verification token sent by Feishu's webhook challenge. The
/// transport must reject the request before parsing or claiming an event.
pub fn verify_event_token(payload: &serde_json::Value, expected: &str) -> bool {
    payload.pointer("/token").and_then(serde_json::Value::as_str)
        .is_some_and(|token| !expected.is_empty() && token == expected)
}

/// Handle Feishu's URL verification challenge. Message events are returned to
/// the caller for normal ingress processing after token validation.
pub fn webhook_challenge(payload: &serde_json::Value, expected_token: &str) -> Result<Option<serde_json::Value>, ChannelError> {
    if !verify_event_token(payload, expected_token) {
        return Err(ChannelError::Failed("feishu webhook token mismatch".into()));
    }
    if payload.get("type").and_then(serde_json::Value::as_str) == Some("url_verification") {
        let challenge = payload.get("challenge").cloned()
            .ok_or_else(|| ChannelError::Failed("feishu challenge missing".into()))?;
        return Ok(Some(serde_json::json!({ "challenge": challenge })));
    }
    Ok(None)
}

/// Parse and claim an event in one operation. A duplicate returns `Ok(None)`
/// and must still be acknowledged by the transport.
pub fn ingest_message(
    store: &nia_bot::BotStore,
    binding_id: &str,
    payload: &serde_json::Value,
) -> Result<Option<InboundEvent>, ChannelError> {
    let event = parse_message_event(binding_id, payload)?;
    let admitted = store.admits_inbound_event(&event)
        .map_err(|error| ChannelError::Failed(format!("admit feishu event: {error}")))?;
    if !admitted {
        return Ok(None);
    }
    let claimed = store.claim_inbound_event(&event)
        .map_err(|error| ChannelError::Failed(format!("claim feishu event: {error}")))?;
    if !claimed { return Ok(None); }
    Ok(Some(event))
}

/// Forward a claimed Feishu message into the Bot home chat. The Bot remains
/// responsible for admission, planning and ticket creation.
pub fn forward_to_bot(deps: &super::BotDeps, event: &InboundEvent) -> Result<(), ChannelError> {
    let binding = deps.bot.store().channel_binding(&event.binding_id)
        .map_err(|error| ChannelError::Failed(format!("read Feishu binding: {error}")))?
        .ok_or_else(|| ChannelError::Failed("binding is missing".into()))?;
    let bot_id = deps.bot.store().bot_id_for_channel_binding(&event.binding_id)
        .map_err(|error| ChannelError::Failed(format!("find bound Bot: {error}")))?
        .ok_or_else(|| ChannelError::Failed("binding is disabled or missing".into()))?;
    let bot = deps.bot.store().bot(&bot_id)
        .map_err(|error| ChannelError::Failed(format!("read Bot: {error}")))?
        .ok_or_else(|| ChannelError::Failed("bound Bot missing".into()))?;
    let home = bot.home_chat_id.ok_or_else(|| ChannelError::Failed("Bot home chat missing".into()))?;
    let defaults = match (binding.default_project.as_deref(), binding.default_branch.as_deref()) {
        (Some(project), Some(branch)) => format!("\n默认项目：{project}\n默认分支：{branch}"),
        (Some(project), None) => format!("\n默认项目：{project}"),
        (None, Some(branch)) => format!("\n默认分支：{branch}"),
        (None, None) => String::new(),
    };
    let text = format!("[Feishu 消息，用户 {}，事件 {}]{}\n{}", event.sender.id, event.event_id, defaults, event.text);
    deps.doc_host.queue_message_with_behavior(&home, &text, Vec::new(), false)
        .map_err(|error| ChannelError::Failed(format!("queue Bot message: {error}")))?;
    // Acknowledgement is sent through Outbox and keeps the original thread
    // reference.  The eventual Bot report can then be correlated by the
    // platform even when the user never opens the worker session.
    let ack = OutboundMessage {
        binding_id: event.binding_id.clone(),
        channel: ChannelKind::Feishu,
        target: event.reply_target.clone(),
        text: "已收到，Bot 正在拆分并推进这个请求。".into(),
        attachments: Vec::new(),
        content: None,
        kind: "inbound-ack".into(),
        idempotency_key: format!("feishu-ack:{}", event.event_id),
    };
    deps.bot.store().enqueue_outbox(&ack)
        .map(|_| ())
        .map_err(|error| ChannelError::Failed(format!("queue Feishu acknowledgement: {error}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_feishu_message_to_neutral_event() {
        let payload = serde_json::json!({
            "header": {"event_id": "evt-1"},
            "event": {"sender": {"sender_id": {"open_id": "ou_1"}},
                "message": {"message_id": "om_1", "chat_id": "oc_1", "chat_type": "p2p", "root_id": "om_root",
                    "content": "{\"text\":\"@Bot fix it\"}"}}
        });
        let event = parse_message_event("binding-1", &payload).expect("event");
        assert_eq!(event.event_id, "evt-1");
        assert_eq!(event.text, "@Bot fix it");
        assert_eq!(event.reply_target.thread_id.as_deref(), Some("om_root"));
    }

    #[test]
    fn parses_lark_cli_flat_message_event() {
        let payload = serde_json::json!({
            "event_id": "evt-flat",
            "message_id": "om-flat",
            "chat_id": "oc-flat",
            "chat_type": "p2p",
            "sender_id": "ou-user",
            "sender_type": "user",
            "content": "帮我开一个工单",
            "message_type": "text"
        });
        let event = parse_message_event("binding-1", &payload).expect("flat event");
        assert_eq!(event.event_id, "evt-flat");
        assert_eq!(event.reply_target.conversation_id, "oc-flat");
        assert_eq!(event.text, "帮我开一个工单");
        assert!(event.direct);
    }

    #[test]
    fn ingest_is_idempotent() {
        let store = nia_bot::BotStore::open_in_memory().expect("store");
        let now = chrono::Utc::now();
        store.upsert_channel_binding(&nia_bot::ChannelBinding {
            id: "binding".into(), bot_id: "bot".into(), channel: ChannelKind::Feishu,
            tenant_id: "tenant".into(), conversation_id: "oc_1".into(), app_id: None, app_secret: None, credentials_configured: false, mode: nia_bot::ChannelMode::Direct,
            enabled: true, allowed_users: vec!["ou_1".into()], admin_users: Vec::new(),
            default_project: None, default_branch: None, notify_progress: true, notify_delivery: true,
            created_at: now, updated_at: now,
        }).expect("binding");
        let payload = serde_json::json!({ "header": {"event_id": "evt-1", "tenant_key": "tenant"}, "event": {
            "sender": {"sender_id": {"open_id": "ou_1"}}, "message": {
                "message_id": "om_1", "chat_id": "oc_1", "chat_type": "p2p", "content": "{\"text\":\"hi\"}" }}});
        assert!(ingest_message(&store, "binding", &payload).expect("first").is_some());
        assert!(ingest_message(&store, "binding", &payload).expect("second").is_none());
    }

    #[test]
    fn verifies_webhook_token_before_ingress() {
        assert!(verify_event_token(&serde_json::json!({"token":"secret"}), "secret"));
        assert!(!verify_event_token(&serde_json::json!({"token":"wrong"}), "secret"));
    }

    #[test]
    fn resolves_binding_from_tenant_and_conversation() {
        let store = nia_bot::BotStore::open_in_memory().expect("store");
        let now = chrono::Utc::now();
        store.upsert_channel_binding(&nia_bot::ChannelBinding {
            id: "binding".into(), bot_id: "bot".into(), channel: ChannelKind::Feishu,
            tenant_id: "tenant".into(), conversation_id: "chat".into(), app_id: None, app_secret: None, credentials_configured: false, mode: nia_bot::ChannelMode::All,
            enabled: true, allowed_users: Vec::new(), admin_users: Vec::new(), default_project: None,
            default_branch: None, notify_progress: true, notify_delivery: true, created_at: now, updated_at: now,
        }).expect("binding");
        let payload = serde_json::json!({ "header": { "tenant_key": "tenant" }, "event": { "message": { "chat_id": "chat" } } });
        assert_eq!(resolve_binding_id(&store, &payload).expect("binding"), "binding");
    }

    #[test]
    fn resolves_direct_message_without_tenant_or_conversation_binding() {
        let store = nia_bot::BotStore::open_in_memory().expect("store");
        let now = chrono::Utc::now();
        store.upsert_channel_binding(&nia_bot::ChannelBinding {
            id: "direct".into(), bot_id: "bot".into(), channel: ChannelKind::Feishu,
            tenant_id: "".into(), conversation_id: "".into(), app_id: None, app_secret: None,
            credentials_configured: false, mode: nia_bot::ChannelMode::Mention, enabled: true,
            allowed_users: Vec::new(), admin_users: Vec::new(), default_project: None,
            default_branch: None, notify_progress: true, notify_delivery: true,
            created_at: now, updated_at: now,
        }).expect("binding");
        let payload = serde_json::json!({
            "event_id": "evt-direct", "message_id": "om-direct", "chat_id": "oc-direct",
            "chat_type": "p2p", "sender_id": "ou-user", "content": "hello"
        });
        assert_eq!(resolve_binding_id(&store, &payload).expect("direct binding"), "direct");
    }

    #[test]
    fn answers_url_verification_challenge() {
        let payload = serde_json::json!({"type":"url_verification","token":"secret","challenge":"c"});
        assert_eq!(webhook_challenge(&payload, "secret").expect("challenge").unwrap()["challenge"], "c");
    }

    #[test]
    fn parses_card_action_with_an_admitted_thread_target() {
        let payload = serde_json::json!({
            "header": {"event_id": "action-1", "tenant_key": "tenant", "event_type": "card.action.trigger"},
            "event": {"open_chat_id": "chat", "open_message_id": "message",
                "operator": {"open_id": "ou_1"}, "action": {"value": {"ticketId": "tk-1", "version": 3}}}
        });
        let event = parse_message_event("binding", &payload).expect("card action");
        assert_eq!(event.sender.id, "ou_1");
        assert!(event.mentioned);
        assert!(event.text.contains("ticketId"));
        assert_eq!(event.reply_target.message_id.as_deref(), Some("message"));
    }

    #[test]
    fn preserves_platform_attachment_as_a_reference() {
        let payload = serde_json::json!({
            "header": {"event_id": "evt-file", "tenant_key": "tenant"},
            "event": {"sender": {"sender_id": {"open_id": "ou_1"}}, "message": {
                "message_id": "om-file", "chat_id": "oc-file", "chat_type": "p2p",
                "content": "{\"file_key\":\"file-1\",\"file_name\":\"notes.txt\"}"
            }}
        });
        let event = parse_message_event("binding", &payload).expect("file event");
        assert_eq!(event.attachments[0].id, "file-1");
        assert_eq!(event.attachments[0].name.as_deref(), Some("notes.txt"));
    }
}

#[async_trait]
impl ChannelAdapter for FeishuAdapter {
    fn kind(&self) -> ChannelKind { ChannelKind::Feishu }

    fn capabilities(&self) -> ChannelCapabilities {
        ChannelCapabilities { direct_message: true, group_message: true, mention: true,
            thread_reply: true, rich_text: true, cards: true, choices: true,
            attachments_in: true, attachments_out: false, idempotency: true,
            max_text_length: Some(30_000), ..Default::default() }
    }

    async fn start(&self, _binding: ChannelBinding) -> Result<(), ChannelError> {
        probe_lark_cli().await?;
        Ok(())
    }

    async fn probe(&self) -> Result<(), ChannelError> { probe_lark_cli().await }

    async fn send(&self, message: OutboundMessage) -> Result<(), ChannelError> {
        let markdown = message.content.as_ref().and_then(|content| content.markdown.as_deref())
            .or_else(|| message.content.as_ref().and_then(|content| content.card.as_ref()).map(|card| card.body.as_str()));
        let text = markdown.unwrap_or(&message.text);
        let mut args = vec!["im".to_owned()];
        if let Some(thread_id) = message.target.thread_id.as_deref() {
            args.extend(["+messages-reply".into(), "--message-id".into(), thread_id.into(), "--reply-in-thread".into()]);
        } else {
            args.extend(["+messages-send".into(), "--chat-id".into(), message.target.conversation_id.clone()]);
        }
        args.push(format!("--{}={}", if markdown.is_some() { "markdown" } else { "text" }, text));
        args.extend(["--idempotency-key".into(), message.idempotency_key, "--as".into(), "bot".into(), "--json".into()]);
        let output = tokio::process::Command::new("lark-cli").args(&args).output().await
            .map_err(|error| ChannelError::Failed(format!("lark-cli send: {error}")))?;
        if !output.status.success() {
            let detail = String::from_utf8_lossy(&output.stderr).trim().chars().take(300).collect::<String>();
            return Err(ChannelError::Failed(if detail.is_empty() { "lark-cli Feishu send failed".into() } else { detail }));
        }
        Ok(())
    }

    async fn stop(&self, _binding_id: &str) -> Result<(), ChannelError> { Ok(()) }
}
