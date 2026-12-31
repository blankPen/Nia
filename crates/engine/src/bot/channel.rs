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
/// precedence; otherwise the Bot's Channel session answers. Both paths first
/// leave one durable intake request under the transport's stable message id.
pub async fn route_inbound(deps: &BotDeps, event: &InboundEvent) -> Result<RouteOutcome, ChannelError> {
    let trace = inbound_trace(event);
    let started = std::time::Instant::now();
    let result = crate::activity::in_trace(trace.clone(), route_inbound_inner(deps, event)).await;
    if let Err(error) = &result {
        crate::activity::error("bot", "channel.route_failed", "飞书消息未能投递给 BOT")
            .trace(trace)
            .ok(false)
            .duration(started.elapsed())
            .error(error.to_string())
            .data(serde_json::json!({"bindingId": event.binding_id, "eventId": event.event_id}))
            .emit();
    }
    result
}

pub(super) fn inbound_trace(event: &InboundEvent) -> String {
    crate::activity::channel_trace(
        &event.binding_id,
        event.reply_target.message_id.as_deref().unwrap_or(&event.event_id),
    )
}

async fn route_inbound_inner(deps: &BotDeps, event: &InboundEvent) -> Result<RouteOutcome, ChannelError> {
    let store = deps.bot.store();
    if !store.admits_inbound_event(event).map_err(|error| failed("admit Feishu event", error))? {
        return Err(ChannelError::Failed("sender is not admitted by this binding".into()));
    }
    let binding = store.channel_binding(&event.binding_id)
        .map_err(|error| failed("read Feishu binding", error))?
        .ok_or_else(|| ChannelError::Failed("binding is missing".into()))?;
    let bot_id = store.bot_id_for_channel_binding(&event.binding_id)
        .map_err(|error| failed("find bound Bot", error))?
        .ok_or_else(|| ChannelError::Failed("binding is disabled or missing".into()))?;
    let bot = store.bot(&bot_id)
        .map_err(|error| failed("read Bot", error))?
        .ok_or_else(|| ChannelError::Failed("bound Bot missing".into()))?;
    let probe = super::intake::feishu_incoming(deps, &bot, event, "", "", None);
    let existing = store.request_by_source_key(&probe.source_key())
        .map_err(|error| failed("read duplicate request", error))?;
    let event = if let Some(receipt) = &existing {
        let nia_bot::intake::Origin::Feishu(original) = &receipt.incoming.origin else {
            return Err(ChannelError::Failed("receipt is not a Feishu request".into()));
        };
        if receipt.incoming.bot_id != bot.id
            || original.sender.id != event.sender.id
            || original.tenant_id != event.tenant_id
            || receipt.error.is_some()
        {
            return Err(ChannelError::Failed("Feishu request identity changed or handoff was rejected".into()));
        }
        original.as_ref()
    } else {
        event
    };
    let external_message_id = event.reply_target.message_id.clone().unwrap_or_else(|| event.event_id.clone());
    crate::activity::info(
        "bot",
        "channel.inbound",
        format!(
            "收到飞书消息（{}）：{}",
            event.sender.id,
            crate::activity::truncate_chars(&event.text.split_whitespace().collect::<Vec<_>>().join(" "), 120)
        ),
    )
    .trace(inbound_trace(event))
    .bot(bot.id.clone())
    .data(serde_json::json!({
        "sender": event.sender.id,
        "bindingId": event.binding_id,
        "conversationId": event.reply_target.conversation_id,
        "eventId": event.event_id,
        "messageId": event.reply_target.message_id,
        "text": crate::activity::truncate_chars(&event.text, 2000),
        "duplicate": existing.is_some(),
    }))
    .emit();
    if let Some(existing) = &existing && existing.handed_off {
        return Ok(match &existing.incoming.worker {
            Some(worker) => RouteOutcome::Worker {
                ticket_id: worker.ticket_id.clone(),
                chat_id: existing.incoming.chat_id.clone(),
                queued_id: existing.incoming.message_id.clone(),
            },
            None => RouteOutcome::ChannelSession {
                chat_id: existing.incoming.chat_id.clone(),
                queued_id: existing.incoming.message_id.clone(),
            },
        });
    }

    let worker = if let Some(topic) = store.topic_binding_for_keys(
        &event.binding_id, &event.reply_target.conversation_id, &topic_keys(event),
    ).map_err(|error| failed("resolve Feishu topic", error))? {
        let live_ticket = store.ticket(&topic.ticket_id)
            .map_err(|error| failed("read bound ticket", error))?
            .filter(|ticket| !ticket.status.is_closed());
        if let Some(ticket) = live_ticket
            && let Some(worker_chat) = ticket.worker_chat_id.clone()
            && deps.workspace.chat(&worker_chat).ok().flatten().is_some()
        {
            if ticket.paused {
                return Err(ChannelError::Failed("this worker topic is paused".into()));
            }
            Some((ticket, worker_chat, topic))
        } else { None }
    } else { None };

    if let Some((ticket, worker_chat, topic)) = worker {
        let target = nia_bot::intake::WorkerTarget::from_ticket(&ticket);
        let incoming = super::intake::feishu_incoming(
            deps, &bot, event, &worker_chat, &event.event_id, Some(target.clone()),
        );
        ensure_same_destination(existing.as_ref(), &incoming)?;
        let request = store.accept_request(&incoming).map_err(|error| failed("record worker request", error))?;
        ensure_same_destination(Some(&request), &incoming)?;
        if request.handed_off {
            return Ok(RouteOutcome::Worker {
                ticket_id: ticket.id, chat_id: worker_chat, queued_id: request.incoming.message_id,
            });
        }
        let anchor = event.reply_target.thread_id.clone()
            .or_else(|| topic.root_id.clone())
            .or_else(|| event.reply_target.topic_id.as_ref().map(|_| topic.origin_message_id.clone()))
            .or_else(|| event.reply_target.message_id.clone());
        let q = channel_turn_for_worker(&request, &worker_chat, event, anchor.clone());
        deps.doc_host.queue_channel_request(&request, &event.text, store, || {
            let current = store.ticket(&ticket.id)
                .map_err(|error| crate::EngineError::Other(failed("re-read bound ticket", error).to_string()))?
                .ok_or_else(|| crate::EngineError::Other("bound ticket disappeared".into()))?;
            if !target.allows(&current, &worker_chat) {
                return Err(crate::EngineError::Other("worker topic target changed; message not delivered".into()));
            }
            store.record_channel_turn(&q)
                .map_err(|error| crate::EngineError::Other(failed("record Channel turn", error).to_string()))?;
            record_reply_route(store, &request.incoming.message_id, event, anchor.as_deref());
            Ok(())
        }).await.map_err(|error| failed("queue worker message", error))?;
        crate::activity::info("bot", "channel.routed", format!("飞书消息已投递到工单 {} 的执行会话", ticket.id))
            .trace(inbound_trace(event))
            .bot(bot.id.clone())
            .ticket(ticket.id.clone())
            .chat(worker_chat.clone())
            .ok(true)
            .data(serde_json::json!({"route": "worker", "queuedId": request.incoming.message_id}))
            .emit();
        return Ok(RouteOutcome::Worker {
            ticket_id: ticket.id, chat_id: worker_chat, queued_id: request.incoming.message_id,
        });
    }

    let session = ensure_channel_session(deps, &bot)?;
    let defaults = match (binding.default_project.as_deref(), binding.default_branch.as_deref()) {
        (Some(project), Some(branch)) => format!("\n默认项目：{project}\n默认分支：{branch}"),
        (Some(project), None) => format!("\n默认项目：{project}"),
        (None, Some(branch)) => format!("\n默认分支：{branch}"),
        (None, None) => String::new(),
    };
    let header = format!("[Feishu 消息，用户 {}，事件 {}]{}\n", event.sender.id, event.event_id, defaults);
    let queued_id = super::frontdesk::feishu_id_for_event(
        &event.binding_id, &event.sender.id, header.len(), &event.event_id,
    );
    let incoming = super::intake::feishu_incoming(
        deps, &bot, event, &session.chat_id, &queued_id, None,
    );
    ensure_same_destination(existing.as_ref(), &incoming)?;
    let request = store.accept_request(&incoming).map_err(|error| failed("record channel request", error))?;
    ensure_same_destination(Some(&request), &incoming)?;
    if request.handed_off {
        return Ok(RouteOutcome::ChannelSession { chat_id: session.chat_id, queued_id });
    }
    let anchor = event.reply_target.thread_id.clone().or_else(|| Some(external_message_id.clone()));
    deps.doc_host.queue_channel_request(
        &request,
        &format!("{header}{}", event.text),
        store,
        || {
            store.record_channel_turn(&ChannelTurn {
                queued_id: queued_id.clone(), chat_id: session.chat_id.clone(), bot_id: bot.id.clone(),
                binding_id: event.binding_id.clone(), conversation_id: event.reply_target.conversation_id.clone(),
                thread_id: anchor.clone(), topic_id: event.reply_target.topic_id.clone(),
                external_message_id: external_message_id.clone(), sender_id: event.sender.id.clone(),
                created_at: Utc::now(), replied_at: None,
            }).map_err(|error| crate::EngineError::Other(failed("record Channel turn", error).to_string()))?;
            record_reply_route(store, &queued_id, event, anchor.as_deref());
            Ok(())
        },
    ).await.map_err(|error| failed("queue Channel session message", error))?;
    crate::activity::info("bot", "channel.routed", "飞书消息已投递到 BOT 渠道会话")
        .trace(inbound_trace(event))
        .bot(bot.id.clone())
        .chat(session.chat_id.clone())
        .ok(true)
        .data(serde_json::json!({"route": "channel_session", "queuedId": queued_id}))
        .emit();
    Ok(RouteOutcome::ChannelSession { chat_id: session.chat_id, queued_id })
}

fn ensure_same_destination(
    receipt: Option<&nia_bot::intake::Request>,
    proposed: &nia_bot::intake::Incoming,
) -> Result<(), ChannelError> {
    if receipt.is_some_and(|receipt| {
        receipt.incoming.chat_id != proposed.chat_id
            || receipt.incoming.message_id != proposed.message_id
            || receipt.incoming.worker != proposed.worker
    }) {
        return Err(ChannelError::Failed(
            "原工单、会话或消息配置已变化，未把这条飞书消息改投其他会话；请重新发送".into(),
        ));
    }
    Ok(())
}

fn channel_turn_for_worker(
    request: &nia_bot::intake::Request,
    chat_id: &str,
    event: &InboundEvent,
    anchor: Option<String>,
) -> ChannelTurn {
    ChannelTurn {
        queued_id: request.incoming.message_id.clone(),
        chat_id: chat_id.to_owned(),
        bot_id: request.incoming.bot_id.clone(),
        binding_id: event.binding_id.clone(),
        conversation_id: event.reply_target.conversation_id.clone(),
        thread_id: anchor,
        topic_id: event.reply_target.topic_id.clone(),
        external_message_id: event.reply_target.message_id.clone().unwrap_or_else(|| event.event_id.clone()),
        sender_id: event.sender.id.clone(),
        created_at: Utc::now(),
        replied_at: None,
    }
}

/// Shared admission facts for M1 revalidation at plan/materialize time.
pub(crate) fn principal_allowed(binding: &nia_bot::ChannelBinding, event: &InboundEvent) -> bool {
    binding.admits(event)
        || (binding.enabled
            && (binding.admin_users.iter().any(|id| id == &event.sender.id)
                || binding.allowed_users.iter().any(|id| id == &event.sender.id)))
}

pub(crate) fn binding_scopes_project(
    binding: &nia_bot::ChannelBinding,
    project: &nia_bot::ProjectBinding,
) -> bool {
    match binding.default_project.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        None => true,
        Some(wanted) => wanted == project.space_id || wanted.eq_ignore_ascii_case(&project.alias),
    }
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
    let trace = crate::activity::channel_trace(&turn.binding_id, &turn.external_message_id);
    let ticket = store.ticket_for_worker_chat(chat_id).ok().flatten().map(|ticket| ticket.id);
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
            .enqueue_traced_outbox(&outbound, Some(&trace), ticket.as_deref())
            .map_err(|error| {
                crate::activity::error("bot", "channel.reply_failed", "飞书回复未能入队")
                    .trace(&trace)
                    .chat(chat_id)
                    .bot(&turn.bot_id)
                    .ok(false)
                    .error(error.to_string())
                    .emit();
                failed("queue Feishu reply", error)
            })?;
    }
    store
        .mark_channel_turn_replied(&turn.queued_id)
        .map_err(|error| failed("mark Channel turn replied", error))?;
    let chunks = chunk_reply(&reply, REPLY_CHUNK_CHARS).len();
    crate::activity::info(
        "bot",
        "channel.reply",
        format!(
            "BOT 准备回复飞书消息：{}",
            crate::activity::truncate_chars(&reply.split_whitespace().collect::<Vec<_>>().join(" "), 120)
        ),
    )
    .trace(trace)
    .bot(turn.bot_id.clone())
    .chat(chat_id)
    .ok(true)
    .data(serde_json::json!({
        "reply": crate::activity::truncate_chars(&reply, 4000),
        "chunks": chunks,
        "queued": queued,
        "conversationId": turn.conversation_id,
        "bindingId": turn.binding_id,
    }))
    .emit();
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
