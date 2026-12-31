//! Ticket projection through the resident session binder: a finished worker
//! waits on the review gate, a direct worker message resumes it with a stale
//! review, a user stop waits for a person, and a retry dispatches again.
#![cfg(unix)]

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use futures::{StreamExt, stream::BoxStream};
use nia_engine::bot::BotDeps;
use nia_engine::{default_registry, EngineCore, EngineProfile, HarnessId};
use nia_harness::{Harness, HarnessError, RunControls};
use nia_proto::{
    AgentEvent, DoneStatus, Model, ReasoningLevel, RunRequest, SteeringMode,
};
use nia_rpc::memory_client;
use serde_json::{Value, json};

fn open(dir: &std::path::Path) -> EngineCore {
    EngineCore::assemble_with_profile(
        EngineProfile::local(dir).unwrap(),
        Arc::new(default_registry()),
        HarnessId::Mock,
        None,
    )
    .unwrap()
}

fn deps(core: &EngineCore) -> BotDeps {
    BotDeps {
        bot: core.bot.clone(),
        workspace: core.workspace.clone(),
        repos: core.repos.clone(),
        doc_host: core.doc_host.clone(),
        sessions: core.sessions.clone(),
        channels: Arc::new(nia_engine::bot::channel_host::from_env()),
        change_requests: core.change_requests.clone(),
    }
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

fn is_worker_prompt(prompt: &str) -> bool {
    prompt.starts_with("Issue：")
        || prompt.starts_with("[Issue 续作]")
        || prompt.starts_with("继续评审")
}

/// A worker that stays in its turn until the test releases it or the person
/// interrupts it. Other prompts (home/notices) fall through to the mock.
struct ControlledHarness {
    original: Arc<dyn Harness>,
    prompts: Arc<Mutex<Vec<String>>>,
    release: Arc<tokio::sync::Notify>,
}

#[async_trait]
impl Harness for ControlledHarness {
    fn id(&self) -> HarnessId {
        HarnessId::Mock
    }
    fn display_name(&self) -> &str {
        "Controlled"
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
        controls: RunControls,
    ) -> Result<BoxStream<'static, Result<AgentEvent, HarnessError>>, HarnessError> {
        if !is_worker_prompt(&request.prompt) {
            return self.original.run(request, controls).await;
        }
        self.prompts.lock().unwrap().push(request.prompt.clone());
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let release = self.release.clone();
        let interrupt = controls.interrupt.clone();
        tokio::spawn(async move {
            let _ = tx.send(Ok(AgentEvent::TextDelta {
                text: "工作中".into(),
            }));
            tokio::select! {
                _ = interrupt.cancelled() => {
                    let _ = tx.send(Ok(AgentEvent::Done {
                        status: DoneStatus::Interrupted,
                        result: None,
                        error: None,
                        session_id: None,
                    }));
                }
                _ = release.notified() => {
                    let _ = tx.send(Ok(AgentEvent::Done {
                        status: DoneStatus::Completed,
                        result: None,
                        error: None,
                        session_id: None,
                    }));
                }
            }
        });
        let stream = futures::stream::unfold(rx, |mut rx| async move {
            rx.recv().await.map(|event| (event, rx))
        });
        Ok(stream.boxed())
    }
}

async fn wait_reply(
    rpc: &nia_rpc::RpcClient,
    store: &nia_bot::BotStore,
    ticket_id: &str,
    what: &str,
    check: impl Fn(&Value) -> bool,
) -> Value {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    let mut last = Value::Null;
    while tokio::time::Instant::now() < deadline {
        let reply: Value = rpc
            .call("GetTicket", json!({ "ticketId": ticket_id }))
            .await
            .unwrap();
        if check(&reply) {
            return reply;
        }
        last = reply;
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let events = store.events(ticket_id).unwrap_or_default();
    panic!("ticket never became {what}; last={last}; events={events:?}");
}

#[tokio::test]
async fn worker_review_stop_retry_and_manual_status_rules() {
    let dir = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    git(repo.path(), &["init", "-b", "main"]);
    std::fs::write(repo.path().join("README.md"), "the repo\n").unwrap();
    git(repo.path(), &["add", "."]);
    git(repo.path(), &["commit", "-m", "first"]);

    let core = open(dir.path());
    let prompts = Arc::new(Mutex::new(Vec::new()));
    let release = Arc::new(tokio::sync::Notify::new());
    core.registry.register(Arc::new(ControlledHarness {
        original: core.registry.resolve(HarnessId::Mock).unwrap(),
        prompts: prompts.clone(),
        release: release.clone(),
    }));
    let worktrees = dir.path().join("worktrees");
    core.repos
        .set_worktree_settings(nia_proto::WorktreeSettings {
            use_custom_directory: true,
            custom_directory: Some(worktrees.to_string_lossy().to_string()),
        })
        .await
        .unwrap();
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
                "name": "Repo keeper",
                "soul": "Keeps the relay's tests green.",
                "harness": "mock",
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
    let botstore = core.bot.store();
    let ticket: Value = person
        .call(
            "CreateTicket",
            json!({
                "botId": bot_id,
                "title": "Review gate",
                "brief": "do the work",
                "doneMeans": "PR merged with CI",
                "request": "please do the work",
                "completionPolicy": "human-review",
            }),
        )
        .await
        .unwrap();
    let ticket_id = ticket["id"].as_str().unwrap().to_owned();

    // 1. Working worker: GetTicket carries the live view, manual running and
    // done are both refused.
    let reply = wait_reply(&person, botstore, &ticket_id, "running", |reply| {
        reply["view"]["status"] == "running"
            && reply["view"]["worker"]["turnInFlight"] == true
    })
    .await;
    let worker = reply["ticket"]["workerChatId"]
        .as_str()
        .expect("worker chat")
        .to_owned();
    let refused = person
        .call(
            "UpdateTicket",
            json!({ "ticketId": ticket_id, "status": "running" }),
        )
        .await
        .expect_err("running is derived, not manual");
    assert!(refused.to_string().contains("投影"), "{refused}");
    let refused = person
        .call(
            "UpdateTicket",
            json!({ "ticketId": ticket_id, "status": "done" }),
        )
        .await
        .expect_err("done while the worker is active must be refused");
    assert!(refused.to_string().contains("worker"), "{refused}");

    // 2. First round ends without PR evidence: waiting on the delivery review
    // gate, with a delivery-sourced Review need.
    release.notify_one();
    let reply = wait_reply(&person, botstore, &ticket_id, "waiting(review)", |reply| {
        reply["view"]["status"] == "waiting"
            && reply["view"]["need"]["kind"] == "review"
            && reply["view"]["need"]["source"] == "delivery"
            && reply["view"]["worker"]["turnInFlight"] == false
    })
    .await;
    assert_eq!(reply["view"]["reviewPending"], false, "{reply}");
    assert_eq!(
        reply["ticket"]["status"], "waiting",
        "compatibility status mirrors the view: {reply}"
    );

    // 3. A direct message in the worker session resumes it without any RPC:
    // running and the old review is marked pending.
    core.doc_host
        .queue_message_with_behavior(&worker, "继续评审", Vec::new(), false)
        .unwrap();
    let reply = wait_reply(&person, botstore, &ticket_id, "running(review_pending)", |reply| {
        reply["view"]["status"] == "running" && reply["view"]["reviewPending"] == true
    })
    .await;
    assert_eq!(reply["view"]["need"], Value::Null, "{reply}");

    // 4. The person stops the worker: waiting(Unblock, policy) and paused;
    // the scheduler must not auto-dispatch it.
    core.sessions.interrupt(&worker).await.unwrap();
    let reply = wait_reply(&person, botstore, &ticket_id, "waiting(unblock)", |reply| {
        reply["view"]["status"] == "waiting"
            && reply["view"]["need"]["kind"] == "unblock"
            && reply["view"]["need"]["source"] == "policy"
            && reply["ticket"]["paused"] == true
    })
    .await;
    assert!(reply["view"]["need"]["note"].as_str().unwrap().contains("停止"), "{reply}");
    let started = nia_engine::bot::scheduler::dispatch_queued(&deps(&core)).await;
    assert!(started.is_empty(), "a stopped ticket must not auto-dispatch: {started:?}");
    let reply = wait_reply(&person, botstore, &ticket_id, "still waiting", |reply| {
        reply["view"]["status"] == "waiting"
    })
    .await;
    assert_eq!(reply["ticket"]["paused"], true, "{reply}");

    // 5. A manual retry clears the pause and dispatches a new round in the
    // same worker session (continuation packet), returning to running.
    let dispatches_before = botstore.dispatches_for_ticket(&ticket_id).unwrap().len();
    person
        .call("RetryTicket", json!({ "ticketId": ticket_id }))
        .await
        .unwrap();
    let reply = wait_reply(&person, botstore, &ticket_id, "running after retry", |reply| {
        reply["view"]["status"] == "running"
            && reply["ticket"]["paused"] == false
            && reply["view"]["worker"]["turnInFlight"] == true
    })
    .await;
    assert_eq!(reply["ticket"]["workerChatId"], worker, "{reply}");
    let dispatches = botstore.dispatches_for_ticket(&ticket_id).unwrap();
    assert_eq!(dispatches.len(), dispatches_before + 1, "{dispatches:?}");
    let prompts = prompts.lock().unwrap().clone();
    assert_eq!(prompts.len(), 3, "{prompts:?}");
    assert!(prompts[0].starts_with("Issue："), "{}", prompts[0]);
    assert!(prompts[1].starts_with("继续评审"), "{}", prompts[1]);
    assert!(prompts[2].starts_with("[Issue 续作]"), "{}", prompts[2]);

    // 6. Ending the resumed round re-evaluates the policy and waits on the
    // review gate again (no stale done).
    release.notify_one();
    wait_reply(&person, botstore, &ticket_id, "waiting(review) again", |reply| {
        reply["view"]["status"] == "waiting"
            && reply["view"]["need"]["kind"] == "review"
            && reply["view"]["need"]["source"] == "delivery"
            && reply["view"]["worker"]["turnInFlight"] == false
    })
    .await;

    // 7. Cancel closes and freezes the ticket; late worker activity cannot
    // reopen it.
    let cancelled: Value = person
        .call("CancelTicket", json!({ "ticketId": ticket_id }))
        .await
        .unwrap();
    assert_eq!(cancelled["status"], "cancelled", "{cancelled}");
    wait_reply(&person, botstore, &ticket_id, "cancelled", |reply| {
        reply["view"]["status"] == "cancelled"
            && reply["view"]["controlStage"] == "closed"
    })
    .await;
    let closed = core.bot.store().ticket(&ticket_id).unwrap().unwrap();
    let frozen = core
        .bot
        .store()
        .apply_projection(
            &ticket_id,
            &nia_bot::TicketProjection {
                status: nia_proto::bot::TicketStatus::Waiting,
                control_stage: nia_proto::bot::ControlStage::Open,
                need: Some(nia_proto::bot::Need {
                    kind: nia_proto::bot::NeedKind::Input,
                    source: nia_proto::bot::NeedSource::Session,
                    note: "late".into(),
                    question: None,
                    options: vec![],
                    responsible: "owner".into(),
                    wake_condition: "x".into(),
                    expires_at: None,
                }),
                paused: false,
                review_pending: false,
            },
            Some(99),
            "binder",
            "late-event",
        )
        .unwrap();
    assert_eq!(frozen.status, nia_proto::bot::TicketStatus::Cancelled);
    assert_eq!(frozen.last_seq, 99);
    assert_eq!(closed.status, nia_proto::bot::TicketStatus::Cancelled);
}

#[tokio::test]
async fn heartbeat_submit_caps_dedupes_and_logs_without_sending_silent_runs() {
    let dir = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    git(repo.path(), &["init", "-b", "main"]);
    std::fs::write(repo.path().join("README.md"), "the repo\n").unwrap();
    git(repo.path(), &["add", "."]);
    git(repo.path(), &["commit", "-m", "first"]);
    let core = open(dir.path());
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
                "name": "Heartbeat keeper",
                "soul": "Summarizes open work.",
                "harness": "mock",
                "policy": { "heartbeat": { "maxSuggestions": 2 } },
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
    let bot_deps = deps(&core);
    let suggestion = |key: &str| nia_proto::bot::HeartbeatSuggestion {
        dedupe_key: key.into(),
        ticket_id: None,
        title: format!("建议 {key}"),
        reason: "原因".into(),
        action: nia_proto::bot::SuggestionAction {
            kind: "custom".into(),
            ticket_id: None,
            label: "查看".into(),
            payload: None,
        },
    };

    // Silent submission: 3 suggestions capped at 2, nothing sent to the home
    // chat or any channel, still logged.
    let reply = nia_engine::bot::heartbeat::submit(
        &bot_deps,
        &bot_id,
        nia_proto::bot::HeartbeatResult {
            silent: true,
            summary: String::new(),
            suggestions: vec![suggestion("k1"), suggestion("k2"), suggestion("k3")],
        },
        0,
    )
    .unwrap();
    assert_eq!(reply["silent"], true);
    assert_eq!(reply["sent"], false);
    assert_eq!(reply["suggestions"], 2);
    assert!(core.bot.store().due_outbox(chrono::Utc::now(), 10).unwrap().is_empty());
    // Silent runs leave the main chat alone (the opening notice queued at
    // creation is not a heartbeat).
    let home = bot["homeChatId"].as_str().unwrap().to_owned();
    let home_queue = || -> Vec<(String, String)> {
        core.doc_host
            .open(&home)
            .unwrap()
            .watch_queue()
            .borrow()
            .iter()
            .map(|row| (row.id.clone(), row.text.clone()))
            .collect()
    };
    assert!(
        home_queue().iter().all(|(_, text)| !text.starts_with("[心跳]")),
        "{:?}",
        home_queue()
    );

    // A repeated key inside the 7-day dedupe window is dropped even after the
    // first suggestion was dismissed; the pending cap also still holds.
    let stored = core.bot.store().suggestions(&bot_id).unwrap();
    assert_eq!(stored.len(), 2);
    core.bot
        .store()
        .set_suggestion_status(&stored[0].id, "dismissed")
        .unwrap();
    let reply = nia_engine::bot::heartbeat::submit(
        &bot_deps,
        &bot_id,
        nia_proto::bot::HeartbeatResult {
            silent: true,
            summary: String::new(),
            suggestions: vec![suggestion("k1")],
        },
        0,
    )
    .unwrap();
    assert_eq!(reply["suggestions"], 0);

    // A report is retained without notifying or waking the Bot's main chat.
    let reply = nia_engine::bot::heartbeat::submit(
        &bot_deps,
        &bot_id,
        nia_proto::bot::HeartbeatResult {
            silent: false,
            summary: "NIA-1 在等审核".into(),
            suggestions: vec![],
        },
        321,
    )
    .unwrap();
    assert_eq!(reply["silent"], false);
    assert_eq!(reply["sent"], false);
    let runs = core.bot.store().heartbeat_runs_since(
        &bot_id,
        chrono::Utc::now() - chrono::Duration::hours(1),
    ).unwrap();
    assert_eq!(runs.len(), 3, "{runs:?}");
    assert_eq!(runs.last().unwrap().tokens, 321);
    assert_eq!(runs.last().unwrap().summary, "NIA-1 在等审核");
    let tips: Vec<(String, String)> = home_queue()
        .into_iter()
        .filter(|(_, text)| text.starts_with("[心跳]"))
        .collect();
    assert!(tips.is_empty(), "{tips:?}");
    // Heartbeat log is append-only under the Bot home folder.
    let stored_bot = core.bot.store().bot(&bot_id).unwrap().unwrap();
    let files = nia_bot::BotFiles::new(core.bot.folder(&stored_bot.folder));
    let log = std::fs::read_to_string(files.heartbeat_log_path()).unwrap();
    assert_eq!(log.lines().count(), 3, "{log}");
}

#[tokio::test]
async fn manual_heartbeat_queues_its_prompt_in_a_separate_session() {
    let dir = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    git(repo.path(), &["init", "-b", "main"]);
    std::fs::write(repo.path().join("README.md"), "the repo\n").unwrap();
    git(repo.path(), &["add", "."]);
    git(repo.path(), &["commit", "-m", "first"]);
    let core = open(dir.path());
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
                "name": "Heartbeat keeper",
                "soul": "Summarizes open work.",
                "harness": "mock",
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
    let bot_deps = deps(&core);

    assert!(nia_engine::bot::heartbeat::trigger_manual(&bot_deps, &bot_id).await.unwrap());

    // The prompt goes to the Bot's own heartbeat session, never the main chat.
    let heartbeat = core
        .bot
        .store()
        .heartbeat_session_for_bot(&bot_id)
        .unwrap()
        .expect("heartbeat session created");
    assert_ne!(heartbeat, home);
    assert!(core.workspace.chat(&heartbeat).unwrap().unwrap().bot_heartbeat);
    let details: Value = person.call("GetBot", json!({ "botId": bot_id })).await.unwrap();
    assert_eq!(details["heartbeatChatId"], heartbeat);
    let home_rows = core.doc_host.open(&home).unwrap().watch_queue().borrow().clone();
    assert!(
        home_rows
            .iter()
            .all(|r| !r.id.starts_with("bot-heartbeat-") && !r.text.contains("定时巡检")),
        "{:?}",
        home_rows.iter().map(|r| &r.text).collect::<Vec<_>>()
    );
    let hb_handle = core.doc_host.open(&heartbeat).unwrap();
    let hb_rows = hb_handle.watch_queue().borrow().clone();
    // The host drains queued prompts immediately when its runtime is wired.
    // So this row may already have become the dedicated session's turn:
    // accept either the still-queued form or the executed transcript form,
    // but never a turn in the Bot's main chat.
    let hb_transcript = hb_handle.watch_messages().borrow().entries.clone();
    let queued = hb_rows.iter().any(|row| {
        row.id.starts_with("bot-heartbeat-") && row.text.contains("定时巡检")
    });
    let executed = hb_transcript.iter().any(|entry| {
        entry.id.starts_with("bot-heartbeat-")
            && entry.parts.iter().any(|part| matches!(
                part,
                nia_doc::MessagePart::Text { text, .. } if text.contains("定时巡检")
            ))
    });
    assert!(
        queued || executed,
        "heartbeat prompt was neither queued nor executed in its own session; queue={hb_rows:?}, transcript={hb_transcript:?}"
    );
    assert!(
        hb_transcript.iter().all(|entry| !entry.id.starts_with("bot-heartbeat-"))
            || executed,
        "heartbeat prompt exists only as a non-executed transcript entry"
    );

    // The session is a Bot chat (hidden from the sidebar) and is reused.
    assert_eq!(
        core.bot.store().bot_for_chat(&heartbeat).unwrap().map(|b| b.id),
        Some(bot_id.clone())
    );
    let stored = core.bot.store().bot(&bot_id).unwrap().unwrap();
    assert_eq!(
        nia_engine::bot::heartbeat::ensure_heartbeat_session(&bot_deps, &stored).unwrap(),
        heartbeat
    );
}
