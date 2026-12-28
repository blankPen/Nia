//! Channel conversations and Feishu message routing.
//!
//! Feishu traffic no longer shares the Bot's main chat. Each Bot gets a
//! dedicated Channel session (same folder, SOUL and memory; separate
//! history), and a Feishu topic that opened a ticket binds one-to-one to
//! that ticket's worker. Inbound messages in a bound topic are written
//! straight into the worker chat as ordinary user messages; everything else
//! goes to the Channel session. Replies leave through the Outbox to the
//! exact Feishu conversation/topic they came from, never through the main
//! chat's turn path.
//!
//! The split mirrors router-agent: topic bindings resolve by alias priority
//! (`omt_` topic id, root message id, triggering message id), and outbox
//! delivery keeps the original Feishu thread anchor.

use chrono::Utc;
use nia_bot::{ChannelKind, ChannelSession, ChannelTurn, InboundEvent, OutboundMessage, ReplyTarget};
use nia_proto::Bot;

use super::channel_host::ChannelError;
use super::BotDeps;

/// The message payload the Feishu adapter can carry reliably.
const REPLY_CHUNK_CHARS: usize = 24_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RouteOutcome {
    /// The message went straight into a topic-bound worker chat.
    Worker { ticket_id: String, chat_id: String, queued_id: String },
    /// The message went into the Bot's dedicated Channel session.
    ChannelSession { chat_id: String, queued_id: String },
}

fn failed(what: &str, error: impl std::fmt::Display) -> ChannelError {
    ChannelError::Failed(format!("{what}: {error}"))
}

/// Get or lazily create the Bot's dedicated Channel chat. The chat lives in
/// the Bot's folder so the same SOUL.md / MEMORY.md / memory files apply,
/// while its transcript stays independent from the main home chat.
pub fn ensure_channel_session(deps: &BotDeps, bot: &Bot) -> Result<ChannelSession, ChannelError> {
    let store = deps.bot.store();
    if let Some(session) = store.channel_session_for_bot(&bot.id)
        .map_err(|error| failed("read Channel session", error))?
    {
        return Ok(session);
    }
    let chat_id = uuid::Uuid::new_v4().to_string();
    let files = nia_bot::BotFiles::new(deps.bot.folder(&bot.folder));
    let config = bot.home_config();
    let cwd = files.root().to_string_lossy().to_string();
    deps.workspace
        .create_chat_hosted(
            &chat_id,
            None,
            Some(&deps.doc_host.device_id()),
            None,
            Some(config),
            Some(cwd),
            None,
            None,
        )
        .map_err(|error| failed("create Channel session chat", error))?;
    let _ = deps.workspace.rename_chat(&chat_id, &format!("{} · 渠道会话", bot.name));
    let _ = deps.workspace.set_chat_bot(&chat_id, Some(&bot.id));
    let session = store
        .insert_channel_session(&bot.id, ChannelKind::Feishu, &chat_id)
        .map_err(|error| failed("store Channel session", error))?;
    deps.bot.notify();
    Ok(session)
}

fn topic_keys(event: &InboundEvent) -> Vec<Option<&str>> {
    vec![
        event.reply_target.topic_id.as_deref(),
        event.reply_target.thread_id.as_deref(),
        event.reply_target.message_id.as_deref(),
    ]
}

/// Record where a plain Channel reply for this message would go, so the
/// native front desk knows whether the conversation is shared (group vs DM)
/// and direct-binding broadcasts can find their latest conversation. Actual
/// replies still leave through `channel_turns` + `on_turn_end`.
fn record_reply_route(
    store: &nia_bot::BotStore,
    queued_id: &str,
    event: &InboundEvent,
    thread_id: Option<&str>,
) {
    let route = nia_bot::ChannelReplyRoute {
        message_id: queued_id.to_owned(),
        binding_id: event.binding_id.clone(),
        conversation_id: event.reply_target.conversation_id.clone(),
        reply_message_id: event.reply_target.message_id.clone(),
        thread_id: thread_id.map(str::to_owned),
        direct: event.direct,
        created_at: Utc::now().to_rfc3339(),
    };
    if let Err(error) = store.record_channel_reply_route(&route) {
        tracing::warn!(target: "nia::bot", %error, "channel: cannot record reply route");
    }
}

/// Route one admitted Feishu message. A topic bound to a live worker takes
/// precedence; otherwise the Bot's Channel session answers.
pub fn route_inbound(deps: &BotDeps, event: &InboundEvent) -> Result<RouteOutcome, ChannelError> {
    let store = deps.bot.store();
    let binding = store
        .channel_binding(&event.binding_id)
        .map_err(|error| failed("read Feishu binding", error))?
        .ok_or_else(|| ChannelError::Failed("binding is missing".into()))?;
    let bot_id = store
        .bot_id_for_channel_binding(&event.binding_id)
        .map_err(|error| failed("find bound Bot", error))?
        .ok_or_else(|| ChannelError::Failed("binding is disabled or missing".into()))?;
    let bot = store
        .bot(&bot_id)
        .map_err(|error| failed("read Bot", error))?
        .ok_or_else(|| ChannelError::Failed("bound Bot missing".into()))?;
    let external_message_id = event
        .reply_target
        .message_id
        .clone()
        .unwrap_or_else(|| event.event_id.clone());

    // 1. A Feishu topic bound to a live worker: direct hand-off into the
    // worker chat, as if the person typed there. Nothing touches the
    // Channel session or the main chat on this path.
    if let Some(topic) = store
        .topic_binding_for_keys(
            &event.binding_id,
            &event.reply_target.conversation_id,
            &topic_keys(event),
        )
        .map_err(|error| failed("resolve Feishu topic", error))?
    {
        let live_ticket = store
            .ticket(&topic.ticket_id)
            .map_err(|error| failed("read bound ticket", error))?
            .filter(|ticket| !ticket.status.is_closed());
        if let Some(ticket) = live_ticket
            && let Some(worker_chat) = ticket.worker_chat_id.clone()
            && deps
                .workspace
                .chat(&worker_chat)
                .ok()
                .flatten()
                .is_some()
        {
            let queued_id = crate::new_id();
            // Reply under the topic root (or the triggering message, which
            // starts a topic); lark-cli only accepts om_ message ids.
            let anchor = event
                .reply_target
                .thread_id
                .clone()
                .or_else(|| topic.root_id.clone())
                .or_else(|| {
                    event
                        .reply_target
                        .topic_id
                        .as_ref()
                        .map(|_| topic.origin_message_id.clone())
                })
                .or_else(|| event.reply_target.message_id.clone());
            store
                .record_channel_turn(&ChannelTurn {
                    queued_id: queued_id.clone(),
                    chat_id: worker_chat.clone(),
                    bot_id: bot.id.clone(),
                    binding_id: event.binding_id.clone(),
                    conversation_id: event.reply_target.conversation_id.clone(),
                    thread_id: anchor.clone(),
                    topic_id: event.reply_target.topic_id.clone(),
                    external_message_id: external_message_id.clone(),
                    sender_id: event.sender.id.clone(),
                    created_at: Utc::now(),
                    replied_at: None,
                })
                .map_err(|error| failed("record Channel turn", error))?;
            deps.doc_host
                .queue_message_with_id(&worker_chat, &event.text, Vec::new(), false, queued_id.clone())
                .map_err(|error| failed("queue worker message", error))?;
            record_reply_route(store, &queued_id, event, anchor.as_deref());
            return Ok(RouteOutcome::Worker {
                ticket_id: ticket.id,
                chat_id: worker_chat,
                queued_id,
            });
        }
    }

    // 2. Every other message belongs to the dedicated Channel session.
    let session = ensure_channel_session(deps, &bot)?;
    let defaults = match (binding.default_project.as_deref(), binding.default_branch.as_deref()) {
        (Some(project), Some(branch)) => format!("\n默认项目：{project}\n默认分支：{branch}"),
        (Some(project), None) => format!("\n默认项目：{project}"),
        (None, Some(branch)) => format!("\n默认分支：{branch}"),
        (None, None) => String::new(),
    };
    let header = format!(
        "[Feishu 消息，用户 {}，事件 {}]{}\n",
        event.sender.id, event.event_id, defaults
    );
    let queued_id = super::frontdesk::feishu_id(&event.binding_id, &event.sender.id, header.len());
    // Reply under the existing topic root, or start a topic under this
    // message. A ticket opened from this turn binds that topic, so later
    // topic messages reach its worker directly.
    let anchor = event
        .reply_target
        .thread_id
        .clone()
        .or_else(|| Some(external_message_id.clone()));
    store
        .record_channel_turn(&ChannelTurn {
            queued_id: queued_id.clone(),
            chat_id: session.chat_id.clone(),
            bot_id: bot.id.clone(),
            binding_id: event.binding_id.clone(),
            conversation_id: event.reply_target.conversation_id.clone(),
            thread_id: anchor.clone(),
            topic_id: event.reply_target.topic_id.clone(),
            external_message_id,
            sender_id: event.sender.id.clone(),
            created_at: Utc::now(),
            replied_at: None,
        })
        .map_err(|error| failed("record Channel turn", error))?;
    deps.doc_host
        .queue_bot_inbound_with_id(&session.chat_id, &header, event, queued_id.clone())
        .map_err(|error| failed("queue Channel session message", error))?;
    record_reply_route(store, &queued_id, event, anchor.as_deref());
    Ok(RouteOutcome::ChannelSession {
        chat_id: session.chat_id,
        queued_id,
    })
}

/// Called when a turn settles. If the last user message came from Feishu,
/// send the assistant's text back to its original conversation/topic via
/// the Outbox. Ordinary UI-typed messages in the same chat have no
/// `channel_turns` row and are ignored.
pub async fn on_turn_end(deps: &BotDeps, chat_id: &str) -> Result<bool, ChannelError> {
    let store = deps.bot.store();
    let handle = deps
        .doc_host
        .open(chat_id)
        .map_err(|error| failed("open chat document", error))?;
    let entries = handle
        .doc()
        .read_entries_shared()
        .map_err(|error| failed("read chat transcript", error))?;
    let Some(last_user_index) = entries
        .iter()
        .rposition(|entry| matches!(entry.role, nia_doc::MessageRole::User))
    else {
        return Ok(false);
    };
    let last_user = &entries[last_user_index];
    // Only a matching Channel turn row authorizes outbound delivery; engine
    // notices, continuations and UI-typed messages have no such row.
    let Some(turn) = store
        .channel_turn(&last_user.id)
        .map_err(|error| failed("read Channel turn", error))?
    else {
        return Ok(false);
    };
    if turn.chat_id != chat_id || turn.replied_at.is_some() {
        return Ok(false);
    }
    let mut texts = Vec::new();
    let mut last_assistant_id: Option<String> = None;
    for entry in &entries[last_user_index + 1..] {
        if !matches!(entry.role, nia_doc::MessageRole::Assistant) {
            continue;
        }
        let mut parts = Vec::new();
        for part in &entry.parts {
            if let nia_doc::MessagePart::Text { text, .. } = part {
                let text = text.trim();
                if !text.is_empty() {
                    parts.push(text.to_owned());
                }
            }
        }
        if !parts.is_empty() {
            texts.push(parts.join("\n"));
            last_assistant_id = Some(entry.id.clone());
        }
    }
    let Some(last_assistant_id) = last_assistant_id else {
        return Ok(false);
    };
    let reply = texts.join("\n\n");
    if reply.trim().is_empty() {
        return Ok(false);
    }
    let mut queued = false;
    for (index, chunk) in chunk_reply(&reply, REPLY_CHUNK_CHARS).into_iter().enumerate() {
        let outbound = OutboundMessage {
            binding_id: turn.binding_id.clone(),
            channel: ChannelKind::Feishu,
            target: ReplyTarget {
                conversation_id: turn.conversation_id.clone(),
                message_id: Some(turn.external_message_id.clone()),
                thread_id: turn.thread_id.clone(),
                topic_id: turn.topic_id.clone(),
            },
            text: chunk,
            attachments: Vec::new(),
            content: None,
            kind: "channel-reply".into(),
            idempotency_key: format!("feishu-reply:{}:{}:{index}", turn.chat_id, last_assistant_id),
        };
        queued |= store
            .enqueue_outbox(&outbound)
            .map_err(|error| failed("queue Feishu reply", error))?;
    }
    store
        .mark_channel_turn_replied(&turn.queued_id)
        .map_err(|error| failed("mark Channel turn replied", error))?;
    if queued {
        super::outbox::flush(store, &deps.channels, &deps.doc_host).await;
    }
    Ok(true)
}

fn chunk_reply(text: &str, limit: usize) -> Vec<String> {
    if text.chars().count() <= limit {
        return vec![text.to_owned()];
    }
    let mut chunks = Vec::new();
    let mut current = String::new();
    let mut count = 0usize;
    for ch in text.chars() {
        if count >= limit {
            chunks.push(std::mem::take(&mut current));
            count = 0;
        }
        current.push(ch);
        count += 1;
    }
    if !current.is_empty() {
        chunks.push(current);
    }
    chunks
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reply_chunks_respect_the_character_limit() {
        let text = "长".repeat(50);
        let chunks = chunk_reply(&text, 20);
        assert_eq!(chunks.len(), 3);
        assert_eq!(chunks.iter().map(|s| s.chars().count()).sum::<usize>(), 50);
        assert!(chunks.iter().all(|chunk| chunk.chars().count() <= 20));
        assert_eq!(chunk_reply("short", 20), vec!["short".to_owned()]);
    }
}
