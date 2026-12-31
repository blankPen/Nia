//! Feishu channel sessions: independent from the Bot home chat, topic-bound
//! worker direct delivery, and replies leaving through the Outbox.
#![cfg(unix)]

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use chrono::Utc;
use futures::{StreamExt, stream::BoxStream};
use nia_bot::{ChannelBinding, ChannelCapabilities, ChannelKind, ChannelMode, ChannelUser, InboundEvent, OutboundMessage, ReplyTarget};
use nia_doc::{MessagePart, MessageRole, SessionMessageEntry};
use nia_engine::bot::channel::{self, RouteOutcome};
use nia_engine::bot::channel_host::{ChannelAdapter, ChannelError, ChannelHost};
use nia_engine::bot::BotDeps;
use nia_engine::{default_registry, EngineCore, EngineProfile, HarnessId};
use nia_harness::{Harness, HarnessError, RunControls};
use nia_proto::{AgentEvent, Model, ReasoningLevel, RunRequest, SteeringMode};
use nia_rpc::{agent_service, memory_client};
use serde_json::{Value, json};
use tokio::sync::mpsc;

fn open(dir: &std::path::Path) -> EngineCore {
    EngineCore::assemble_with_profile(
        EngineProfile::local(dir).unwrap(),
        Arc::new(default_registry()),
        HarnessId::Mock,
        None,
    )
    .unwrap()
}

fn git(dir: &std::path::Path, args: &[&str]) {
    let status = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_AUTHOR_NAME", "Nia")
        .env("GIT_AUTHOR_EMAIL", "nia@example.com")
        .env("GIT_COMMITTER_NAME", "Nia")
        .env("GIT_COMMITTER_EMAIL", "nia@example.com")
        .status()
        .expect("git runs");
    assert!(status.success(), "git {args:?}");
}

/// Keeps every bot/worker turn open and records the wire it was handed.
struct BlockingHarness {
    prompts: Arc<Mutex<Vec<String>>>,
    _tx: mpsc::UnboundedSender<()>,
}

#[async_trait]
impl Harness for BlockingHarness {
    fn id(&self) -> HarnessId {
        HarnessId::Mock
    }
    fn display_name(&self) -> &str {
        "Blocking"
    }
    fn supports_steering(&self) -> bool {
        true
    }
    fn steering_mode(&self) -> SteeringMode {
        SteeringMode::StepBoundary
    }
    fn reasoning_levels(&self) -> &[ReasoningLevel] {
        &[ReasoningLevel::Medium]
    }
    async fn models(&self) -> Result<Vec<Model>, HarnessError> {
        Ok(vec![])
    }
    async fn run(
        &self,
        request: RunRequest,
        _controls: RunControls,
    ) -> Result<BoxStream<'static, Result<AgentEvent, HarnessError>>, HarnessError> {
        self.prompts.lock().unwrap().push(request.prompt);
        Ok(futures::stream::pending::<Result<AgentEvent, HarnessError>>().boxed())
    }
}

#[derive(Default)]
struct RecordingAdapter {
    sent: Arc<Mutex<Vec<OutboundMessage>>>,
}

#[async_trait]
impl ChannelAdapter for RecordingAdapter {
    fn kind(&self) -> ChannelKind {
        ChannelKind::Feishu
    }
    fn capabilities(&self) -> ChannelCapabilities {
        ChannelCapabilities::default()
    }
    async fn start(&self, _binding: ChannelBinding) -> Result<(), ChannelError> {
        Ok(())
    }
    async fn send(&self, message: OutboundMessage) -> Result<(), ChannelError> {
        self.sent.lock().unwrap().push(message);
        Ok(())
    }
    async fn stop(&self, _binding_id: &str) -> Result<(), ChannelError> {
        Ok(())
    }
}

fn deps(core: &EngineCore, sent: Arc<Mutex<Vec<OutboundMessage>>>) -> BotDeps {
    BotDeps {
        bot: core.bot.clone(),
        workspace: core.workspace.clone(),
        repos: core.repos.clone(),
        doc_host: core.doc_host.clone(),
        sessions: core.sessions.clone(),
        channels: Arc::new(ChannelHost::new(vec![Arc::new(RecordingAdapter { sent })])),
        change_requests: core.change_requests.clone(),
    }
}

fn event(event_id: &str, message_id: &str, thread_id: Option<&str>, text: &str) -> InboundEvent {
    InboundEvent {
        event_id: event_id.into(),
        binding_id: "binding".into(),
        channel: ChannelKind::Feishu,
        tenant_id: Some("tenant".into()),
        sender: ChannelUser {
            id: "ou_1".into(),
            display_name: None,
        },
        reply_target: ReplyTarget {
            conversation_id: "oc_1".into(),
            message_id: Some(message_id.into()),
            thread_id: thread_id.map(str::to_owned),
            topic_id: None,
        },
        text: text.into(),
        attachments: Vec::new(),
        direct: false,
        mentioned: true,
        received_at: Utc::now(),
    }
}

fn doc_text(core: &EngineCore, chat_id: &str) -> String {
    let handle = core.doc_host.open(chat_id).unwrap();
    let mut out = String::new();
    if let Ok(entries) = handle.doc().read_entries_shared() {
        for entry in entries {
            for part in &entry.parts {
                if let MessagePart::Text { text, .. } = part {
                    out.push_str(text);
                    out.push('\n');
                }
            }
        }
    }
    if let Ok(queue) = handle.doc().read_queue() {
        for item in queue {
            out.push_str(&item.text);
            out.push('\n');
        }
    }
    out
}

fn entries_text(core: &EngineCore, chat_id: &str) -> String {
    let handle = core.doc_host.open(chat_id).unwrap();
    let mut out = String::new();
    if let Ok(entries) = handle.doc().read_entries_shared() {
        for entry in entries {
            for part in &entry.parts {
                if let MessagePart::Text { text, .. } = part {
                    out.push_str(text);
                    out.push('\n');
                }
            }
        }
    }
    out
}

async fn wait_for(core: &EngineCore, chat_id: &str, needle: &str) -> String {
    for _ in 0..200 {
        let text = entries_text(core, chat_id);
        if text.contains(needle) {
            return text;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("chat {chat_id} never showed {needle}: {}", doc_text(core, chat_id));
}

fn push_assistant(core: &EngineCore, chat_id: &str, id: &str, text: &str) {
    let handle = core.doc_host.open(chat_id).unwrap();
    handle
        .doc()
        .push_message(&SessionMessageEntry {
            id: id.into(),
            role: MessageRole::Assistant,
            parts: vec![MessagePart::Text {
                id: "t0".into(),
                text: text.into(),
            }],
            created_at: Utc::now().timestamp_millis(),
            device_id: core.device_id.clone(),
            status: None,
            continuation_of: None,
            duration_ms: None,
        })
        .unwrap();
}

#[tokio::test]
async fn channel_messages_use_a_separate_session_and_topics_reach_the_worker() {
    let dir = tempfile::tempdir().unwrap();
    nia_engine::activity::init(dir.path());
    let repo = tempfile::tempdir().unwrap();
    git(repo.path(), &["init", "-b", "main"]);
    std::fs::write(repo.path().join("README.md"), "the repo\n").unwrap();
    git(repo.path(), &["add", "."]);
    git(repo.path(), &["commit", "-m", "first"]);

    let core = open(dir.path());
    let prompts = Arc::new(Mutex::new(Vec::new()));
    let (tx, _rx) = mpsc::unbounded_channel();
    core.registry.register(Arc::new(BlockingHarness {
        prompts: prompts.clone(),
        _tx: tx.clone(),
    }));
    // Main and Channel Bot chats run the native front desk; give the test
    // the same blocking harness so turns stay open until we settle them.
    let native_prompts = prompts.clone();
    core.sessions.set_native_frontdesk_factory(Arc::new(
        move |_bot: &nia_proto::Bot, _chat_id: &str, _message_id: &str, _harness: HarnessId| {
            Some(Arc::new(BlockingHarness {
                prompts: native_prompts.clone(),
                _tx: tx.clone(),
            }) as Arc<dyn Harness>)
        },
    ));
    core.workspace
        .create_space(
            "space-1",
            &core.device_id,
            repo.path().to_string_lossy().as_ref(),
            Some("repo".into()),
            true,
        )
        .unwrap();
    let person = memory_client(core.rpc_service());
    let bot: Value = person
        .call(
            "CreateBot",
            json!({
                "name": "渠道助手",
                "soul": "# 渠道助手",
                "harness": "mock",
                "policy": { "maxConcurrentTickets": 3 },
                "projects": [{
                    "spaceId": "space-1",
                    "alias": "repo",
                    "baseBranch": "main",
                    "checkout": "worktree",
                }],
            }),
        )
        .await
        .unwrap();
    let bot_id = bot["id"].as_str().unwrap().to_owned();
    let home = bot["homeChatId"].as_str().unwrap().to_owned();
    let store = core.bot.store();
    let session = store
        .channel_session_for_bot(&bot_id)
        .unwrap()
        .expect("new Bot has a dedicated Channel session");
    assert_ne!(session.chat_id, home);
    let chat = core.workspace.chat(&session.chat_id).unwrap().unwrap();
    assert_eq!(chat.cwd, core.workspace.chat(&home).unwrap().unwrap().cwd);
    assert_eq!(chat.bot_id.as_deref(), Some(bot_id.as_str()));

    let now = Utc::now();
    store
        .upsert_channel_binding(&ChannelBinding {
            id: "binding".into(),
            bot_id: bot_id.clone(),
            channel: ChannelKind::Feishu,
            tenant_id: "tenant".into(),
            conversation_id: "oc_1".into(),
            app_id: None,
            app_secret: None,
            credentials_configured: false,
            mode: ChannelMode::All,
            enabled: true,
            allowed_users: Vec::new(),
            admin_users: Vec::new(),
            default_project: None,
            default_branch: None,
            notify_progress: true,
            notify_delivery: true,
            created_at: now,
            updated_at: now,
        })
        .unwrap();

    let sent = Arc::new(Mutex::new(Vec::new()));
    let deps = deps(&core, sent.clone());

    // 1. A plain Feishu message goes to the Channel session, never home.
    let first = event("evt-1", "om_1", None, "请开单");
    let outcome = channel::route_inbound(&deps, &first).await.unwrap();
    let RouteOutcome::ChannelSession { chat_id, queued_id } = outcome else {
        panic!("plain message must go to the Channel session: {outcome:?}");
    };
    assert_eq!(chat_id, session.chat_id);
    let first_request = store
        .request_for_message(&session.chat_id, &queued_id)
        .unwrap()
        .expect("the Feishu message has a durable intake request");
    assert!(first_request.handed_off);
    assert_eq!(first_request.incoming.text, "请开单");
    // Redelivery of the same Feishu event returns the same receipt and queue
    // id, never a second request or a second row.
    assert_eq!(
        channel::route_inbound(&deps, &first).await.unwrap(),
        RouteOutcome::ChannelSession { chat_id: session.chat_id.clone(), queued_id: queued_id.clone() }
    );
    assert_eq!(
        store.request_for_message(&session.chat_id, &queued_id).unwrap().unwrap().id,
        first_request.id
    );
    let channel_text = wait_for(&core, &session.chat_id, "请开单").await;
    assert!(channel_text.contains("[Feishu 消息"), "{channel_text}");
    // The main chat never sees the Feishu message.
    assert!(!doc_text(&core, &home).contains("请开单"));
    // The Channel chat is recognized by Bot flips and its turn runs.
    for _ in 0..100 {
        if prompts
            .lock()
            .unwrap()
            .iter()
            .any(|prompt| prompt.contains("请开单"))
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        prompts
            .lock()
            .unwrap()
            .iter()
            .any(|prompt| prompt.contains("请开单")),
        "Channel turn prompt should reach the front desk"
    );
    // No ack is pushed eagerly; the real reply is delivered on turn end.
    assert!(store.due_outbox(Utc::now(), 20).unwrap().is_empty());
    let turn = store.channel_turn(&queued_id).unwrap().unwrap();
    assert_eq!(turn.chat_id, session.chat_id);
    assert_eq!(turn.thread_id.as_deref(), Some("om_1"));

    // 2. Creating a ticket from the Channel turn binds that topic to it.
    let agent = memory_client(agent_service(core.rpc_service(), session.chat_id.clone()));
    let ticket: Value = agent
        .call(
            "CreateTicket",
            json!({
                "botId": bot_id,
                "title": "处理飞书需求",
                "request": "请开单",
                "branchSlug": "feishu-ticket",
                "brief": "从飞书渠道开的工单",
                "doneMeans": "完成并回报",
            }),
        )
        .await
        .unwrap();
    let ticket_id = ticket["id"].as_str().unwrap().to_owned();
    let binding = store
        .topic_binding_for_ticket(&ticket_id)
        .unwrap()
        .expect("channel ticket binds its topic");
    assert_eq!(binding.binding_id, "binding");
    assert_eq!(binding.conversation_id, "oc_1");
    assert_eq!(binding.origin_message_id, "om_1");
    assert_eq!(
        store
            .topic_binding_for_keys("binding", "oc_1", &[Some("om_1")])
            .unwrap()
            .unwrap()
            .ticket_id,
        ticket_id
    );

    // 3. A follow-up inside that topic lands straight in the worker chat.
    let worker_chat = "worker-chat-1".to_owned();
    core.workspace
        .create_chat_hosted(
            &worker_chat,
            None,
            Some(&core.device_id),
            None,
            None,
            None,
            None,
            None,
        )
        .unwrap();
    store.set_ticket_dispatch(&ticket_id, &worker_chat, None, 1).unwrap();
    let followup = event("evt-2", "om_2", Some("om_1"), "继续处理");
    let outcome = channel::route_inbound(&deps, &followup).await.unwrap();
    let RouteOutcome::Worker { ticket_id: bound_ticket, chat_id: worker, queued_id: worker_queued } = outcome else {
        panic!("topic follow-up must reach the worker: {outcome:?}");
    };
    assert_eq!(bound_ticket, ticket_id);
    assert_eq!(worker, worker_chat);
    assert_eq!(
        channel::route_inbound(&deps, &followup).await.unwrap(),
        RouteOutcome::Worker {
            ticket_id: ticket_id.clone(),
            chat_id: worker_chat.clone(),
            queued_id: worker_queued.clone(),
        }
    );
    // The worker session picks the queued row up as a real user entry.
    wait_for(&core, &worker_chat, "继续处理").await;
    assert_eq!(doc_text(&core, &worker_chat).matches("继续处理").count(), 1);
    assert!(!doc_text(&core, &session.chat_id).contains("继续处理"));
    let worker_turn = store.channel_turn(&worker_queued).unwrap().unwrap();
    assert_eq!(worker_turn.chat_id, worker_chat);
    assert_eq!(worker_turn.thread_id.as_deref(), Some("om_1"));
    assert_eq!(worker_turn.conversation_id, "oc_1");

    // 4. Replies from both chats leave via Outbox to their Feishu targets.
    push_assistant(&core, &session.chat_id, "assistant-channel", "渠道会话回复");
    assert!(channel::on_turn_end(&deps, &session.chat_id).await.unwrap());
    push_assistant(&core, &worker_chat, "assistant-worker", "worker 话题回复");
    assert!(channel::on_turn_end(&deps, &worker_chat).await.unwrap());
    let sent_messages = sent.lock().unwrap().clone();
    assert_eq!(sent_messages.len(), 2, "{sent_messages:?}");
    let channel_reply = sent_messages
        .iter()
        .find(|message| message.text == "渠道会话回复")
        .expect("channel reply");
    assert_eq!(channel_reply.target.conversation_id, "oc_1");
    assert_eq!(channel_reply.target.thread_id.as_deref(), Some("om_1"));
    assert_eq!(channel_reply.kind, "channel-reply");
    let worker_reply = sent_messages
        .iter()
        .find(|message| message.text == "worker 话题回复")
        .expect("worker reply");
    assert_eq!(worker_reply.target.conversation_id, "oc_1");
    assert_eq!(worker_reply.target.thread_id.as_deref(), Some("om_1"));
    assert!(worker_reply.idempotency_key.contains("assistant-worker"));
    // A second settle does not send the same turn again.
    assert!(!channel::on_turn_end(&deps, &worker_chat).await.unwrap());

    // 5. Ticket reports for a topic-bound worker go to that topic only.
    nia_engine::bot::reporter::report_result(&deps, &ticket_id, &worker_chat, Some("完成"));
    nia_engine::bot::outbox::flush(store, &deps.channels, &deps.doc_host).await;
    let sent_messages = sent.lock().unwrap().clone();
    let updates: Vec<_> = sent_messages
        .iter()
        .filter(|message| message.kind == "ticket-update")
        .collect();
    assert_eq!(updates.len(), 1, "{sent_messages:?}");
    assert_eq!(updates[0].target.conversation_id, "oc_1");
    assert_eq!(updates[0].target.thread_id.as_deref(), Some("om_1"));
    assert!(updates[0].text.contains("[Issue 回报]"), "{}", updates[0].text);

    let inbound = nia_engine::activity::query(dir.path(), &nia_engine::activity::LogQuery {
        action: Some("channel.inbound".into()),
        ..Default::default()
    });
    let trace_of = |id: &str| {
        inbound.events.iter()
            .find(|event| event.data.as_ref().is_some_and(|data| data["eventId"] == id))
            .and_then(|event| event.trace.as_deref())
            .expect("inbound event has a trace")
    };
    let original = nia_engine::activity::trace_events(dir.path(), trace_of("evt-1"), 100);
    let followup = nia_engine::activity::trace_events(dir.path(), trace_of("evt-2"), 100);
    assert_ne!(trace_of("evt-1"), trace_of("evt-2"));
    for chain in [&original.events, &followup.events] {
        for action in ["channel.routed", "queue.accepted", "queue.processed", "channel.reply", "outbox.delivered"] {
            assert!(chain.iter().any(|event| event.action == action), "missing {action}: {chain:?}");
        }
    }
    assert!(original.events.iter().any(|event| event.action == "ticket.created"));
    assert!(followup.events.iter().any(|event| {
        event.action == "outbox.delivered" && event.ticket.as_deref() == Some(ticket_id.as_str())
    }));

    let scoped: Value = agent
        .call("QueryActivityLogs", json!({"chat": worker_chat, "action": "queue.accepted"}))
        .await
        .unwrap();
    let events = scoped["events"].as_array().unwrap();
    assert!(!events.is_empty());
    assert!(events.iter().all(|event| event["chat"] == session.chat_id));
    let viewer: Result<Value, _> = agent.call("GetLogViewerUrl", json!({})).await;
    assert!(viewer.is_err());
}
