//! A Bot's tools, as the Bot's own agent reaches them: the Bot's main chat
//! may use them, another chat's agent may not, and the tools that are the
//! person's (the desktop's) are not for an agent at all.
#![cfg(unix)]

#[path = "support/bot_turn.rs"]
mod bot_turn;

use std::sync::Arc;

use nia_engine::{default_registry, EngineCore, EngineProfile, HarnessId};
use nia_rpc::{Caller, RpcError, RpcReply, RpcService, agent_service, memory_client, with_caller};

/// What the relay's guard does to a peer's calls: serve them as
/// `Caller::Peer`, in the same task as the engine's `handle` (a task-local
/// set around an in-memory client's `call` would not cross the connection's
/// spawned task).
struct PeerService(Arc<dyn RpcService>);

#[async_trait::async_trait]
impl RpcService for PeerService {
    async fn handle(&self, method: &str, params: Value) -> Result<RpcReply, RpcError> {
        let peer = Caller::Peer {
            device: Some("dev-other".into()),
        };
        with_caller(peer, self.0.handle(method, params)).await
    }
}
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

#[tokio::test]
async fn a_bots_tools_are_for_its_own_agent() {
    let dir = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    for args in [
        &["init", "-b", "main"][..],
        &["add", "."][..],
        &["commit", "-m", "first"][..],
    ] {
        if args[0] == "add" {
            std::fs::write(repo.path().join("README.md"), "the repo\n").unwrap();
        }
        let status = std::process::Command::new("git")
            .args(args)
            .current_dir(repo.path())
            .env("GIT_AUTHOR_NAME", "Nia")
            .env("GIT_AUTHOR_EMAIL", "nia@example.com")
            .env("GIT_COMMITTER_NAME", "Nia")
            .env("GIT_COMMITTER_EMAIL", "nia@example.com")
            .status()
            .expect("git runs");
        assert!(status.success(), "git {args:?}");
    }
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

    // A Bot with a project, so a ticket can be opened.
    let bot: Value = person
        .call(
            "CreateBot",
            json!({
                "name": "Repo keeper",
                "soul": "Keeps the relay's tests green.",
                "harness": "mock",
                "policy": { "maxConcurrentTickets": 3 },
                "projects": [{
                    "spaceId": "space-1",
                    "alias": "nia",
                    "baseBranch": "main",
                    "checkout": "worktree",
                }],
            }),
        )
        .await
        .unwrap();
    let id = bot["id"].as_str().unwrap().to_owned();
    let home = bot["homeChatId"].as_str().expect("a main chat").to_owned();
    let store = core.bot.store();
    let mut paused_bot = store.bot(&id).unwrap().unwrap();
    paused_bot.paused = true;
    store.upsert_bot(&paused_bot).unwrap();

    // (The Bot's own agent, speaking for that chat.)
    let agent = memory_client(agent_service(core.rpc_service(), home.clone()));

    // Its tools answer: its own Bot, its own tickets.
    let fetched: Value = agent.call("GetBot", json!({ "botId": id })).await.unwrap();
    assert_eq!(fetched["id"].as_str(), Some(id.as_str()), "{fetched}");
    // An opening notice or an idle chat cannot authorize new work.
    let create = |request: &str| {
        json!({
            "botId": id, "request": request, "title": "another title", "eventId": "invented",
        })
    };
    assert!(
        agent
            .call("CreateTicket", create("Keep the relay's tests green"))
            .await
            .is_err()
    );
    let words = "Keep the relay's tests green. Do not push.";
    let mut turn = bot_turn::user_turn(&core, &home, words).await;
    assert!(turn.wire.contains("nia / space-1") && turn.wire.contains("todo=0"));
    for quote in ["", "Do push", "nia / space-1", "the"] {
        assert!(agent.call("CreateTicket", create(quote)).await.is_err());
    }
    let ticket: Value = agent
        .call(
            "CreateTicket",
            json!({
                "botId": id,
                "title": "Keep the relay's tests green",
                "request": "relay's tests",
                "brief": "The relay's test suite fails on a lost row.",
                "doneMeans": "node --test passes.",
            }),
        )
        .await
        .unwrap();
    let ticket_id = ticket["id"].as_str().expect("a ticket").to_owned();
    assert_eq!(ticket["request"], words);
    assert_eq!(ticket["reused"], false);
    let mut retry = json!({
        "botId": id,
        "title": "Keep the relay's tests green",
        "brief": "The relay's test suite fails on a lost row.",
        "doneMeans": "node --test passes.",
        "request": "relay's tests",
    });
    retry["project"] = "wrong-repository".into();
    let replay: Value = agent.call("CreateTicket", retry).await.unwrap();
    assert_eq!(replay["id"], ticket_id);
    assert_eq!(replay["request"], words);
    assert_eq!(replay["reused"], true);

    // A second quote from the same message is a separate request: it must
    // open its own ticket instead of reusing the first one, while still
    // storing the whole original message as the worker's request.
    let second: Value = agent
        .call(
            "CreateTicket",
            json!({
                "botId": id,
                "title": "Keep the no-push rule",
                "request": "Do not push.",
                "brief": "Second independent ask in the same message.",
                "doneMeans": "The rule is documented.",
            }),
        )
        .await
        .unwrap();
    let second_id = second["id"].as_str().expect("a second ticket").to_owned();
    assert_ne!(second_id, ticket_id);
    assert_eq!(second["reused"], false);
    assert_eq!(second["request"], words);

    // Two distinct asks that quote the same user words each get their own
    // ticket too, instead of the second one collapsing into the first.
    let first_ask: Value = agent
        .call(
            "CreateTicket",
            json!({
                "botId": id,
                "title": "Fix cargo lock contention",
                "request": "relay's tests",
                "brief": "Parallel workers block on the cargo target lock.",
                "doneMeans": "Two workers verify at once.",
            }),
        )
        .await
        .unwrap();
    let second_ask: Value = agent
        .call(
            "CreateTicket",
            json!({
                "botId": id,
                "title": "Hide placeholder pull request links",
                "request": "relay's tests",
                "brief": "The result must not show the placeholder PR URL.",
                "doneMeans": "No placeholder pull request in result.",
            }),
        )
        .await
        .unwrap();
    assert_eq!(first_ask["reused"], false);
    assert_eq!(second_ask["reused"], false);
    assert_ne!(first_ask["id"], second_ask["id"]);
    assert_eq!(first_ask["request"], words);
    assert_eq!(second_ask["request"], words);
    let verified: Value = agent
        .call(
            "GetTicket",
            json!({
                "ticketId": ticket_id, "userQuote": "relay's tests",
            }),
        )
        .await
        .unwrap();
    assert_eq!(verified["verifiedRequest"], words);
    assert!(
        agent
            .call(
                "UpdateTicket",
                json!({
                    "ticketId": ticket_id, "status": "cancelled", "request": "Do not push.",
                })
            )
            .await
            .is_err()
    );
    let (_, mut events) = core.sessions.subscribe(&home, 0).unwrap();
    for (index, followup) in ["进展如何？", "只看状态"].iter().enumerate() {
        if index == 0 {
            core.sessions.steer(&home, followup, None).await.unwrap();
        } else {
            let mut request = core.sessions.last_request(&home).unwrap();
            request.prompt = followup.to_string();
            core.sessions
                .dispatch(&home, HarnessId::Mock, request, None)
                .await
                .unwrap();
        }
        let wire = turn.next_wire().await;
        assert!(
            wire.starts_with(followup) && wire.contains(&ticket_id),
            "{wire}"
        );
        assert_eq!(wire.matches("<bot_board ").count(), 1);
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while !matches!(
                events.recv().await.unwrap().event,
                nia_proto::AgentEvent::Steered { .. }
            ) {}
        })
        .await
        .unwrap();
        assert!(agent.call("CreateTicket", create(words)).await.is_err());
        assert!(
            agent
                .call(
                    "GetTicket",
                    json!({
                        "ticketId": ticket_id, "userQuote": words,
                    })
                )
                .await
                .is_err()
        );
        let current: Value = agent
            .call(
                "GetTicket",
                json!({
                    "ticketId": ticket_id, "userQuote": followup,
                }),
            )
            .await
            .unwrap();
        assert_eq!(current["verifiedRequest"], *followup);
    }
    let entries = core
        .doc_host
        .open(&home)
        .unwrap()
        .doc()
        .read_entries_shared()
        .unwrap();
    assert!(!format!("{entries:?}").contains("<bot_board"));
    let listed: Value = agent.call("ListTickets", json!({})).await.unwrap();
    let tickets = listed.as_array().cloned().unwrap_or_default();
    assert!(
        tickets
            .iter()
            .any(|t| t["id"].as_str() == Some(ticket_id.as_str())),
        "{listed}"
    );

    // A quote that does not match the live turn is still refused.
    assert!(
        agent
            .call(
                "UpdateTicket",
                json!({ "ticketId": ticket_id, "status": "done", "request": "编的原话" })
            )
            .await
            .is_err()
    );

    // Let the turn finish: a patrol / worker-report notice turn has no user
    // words at all now.
    drop(turn);
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while core
            .sessions
            .session_status(&home)
            .is_some_and(|session| session.status != nia_proto::SessionStatus::Idle)
        {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the home turn settled");
    store
        .set_ticket_status(&ticket_id, nia_bot::TicketStatus::Running, None, "bot")
        .unwrap();
    let need = nia_proto::bot::Need {
        kind: nia_proto::bot::NeedKind::Input,
        source: nia_proto::bot::NeedSource::Policy,
        note: "等确认结果".into(),
        question: None,
        options: Vec::new(),
        responsible: "owner".into(),
        wake_condition: "supervisor patrol".into(),
        expires_at: None,
    };
    store
        .set_ticket_status(&ticket_id, nia_bot::TicketStatus::Waiting, Some(need), "worker")
        .unwrap();

    // No user words this turn: GetTicket hands back the ticket alone.
    let unquoted: Value = agent
        .call(
            "GetTicket",
            json!({ "ticketId": ticket_id, "userQuote": "随便什么" }),
        )
        .await
        .unwrap();
    assert_eq!(unquoted["ticket"]["status"], "waiting");
    assert!(unquoted.get("verifiedRequest").is_none(), "{unquoted}");

    // Cancelling without user words is still refused.
    assert!(
        agent
            .call(
                "UpdateTicket",
                json!({ "ticketId": ticket_id, "status": "cancelled" })
            )
            .await
            .is_err()
    );

    // The Bot closes the waiting ticket without a quote — but done still
    // needs its result evidence.
    let missing = agent
        .call(
            "UpdateTicket",
            json!({ "ticketId": ticket_id, "status": "done" }),
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(missing.contains("needs a result"), "{missing}");
    let closed: Value = agent
        .call(
            "UpdateTicket",
            json!({
                "ticketId": ticket_id,
                "status": "done",
                "result": {
                    "summary": "waiting 单核对证据后完成",
                    "changedFiles": ["crates/bot/src/state.rs"],
                    "checks": ["cargo test -p nia-bot: passed"],
                },
            }),
        )
        .await
        .unwrap();
    assert_eq!(closed["status"], "done", "{closed}");
    assert_eq!(closed["result"]["summary"], "waiting 单核对证据后完成");
    let read = store.ticket(&ticket_id).unwrap().unwrap();
    assert_eq!(read.status, nia_bot::TicketStatus::Done);
    assert!(read.closed_at.is_some());

    let _turn = bot_turn::user_turn(&core, &home, "取消第二张工单").await;
    let cancelled = agent
        .call(
            "UpdateTicket",
            json!({ "ticketId": second_id, "status": "cancelled", "request": "取消第二张工单" }),
        )
        .await
        .unwrap();
    assert_eq!(cancelled["status"], "cancelled", "{cancelled}");

    // (Another chat's agent: none of that Bot is reachable.)
    let other = memory_client(agent_service(
        core.rpc_service(),
        "some-other-chat".to_owned(),
    ));
    assert!(
        other.call("GetBot", json!({ "botId": id })).await.is_err(),
        "another chat's agent read the Bot"
    );
    assert!(
        other.call("CreateTicket", json!({ "botId": id, "title": "x" }))
            .await
            .is_err(),
        "another chat's agent opened a ticket for it"
    );
    assert!(
        other.call("ListTickets", json!({})).await.is_err(),
        "another chat's agent listed its tickets"
    );

    // (And the person's tools are not for an agent at all: the list of Bots
    // is the desktop's.)
    assert!(
        agent.call("ListBots", json!({})).await.is_err(),
        "an agent listed the Bots"
    );
    assert!(
        agent.call("CreateBot", json!({ "name": "Another" })).await.is_err(),
        "an agent made a Bot"
    );
}

/// A paired device (the person's app on another device, forwarded over the
/// relay as `Caller::Peer`) edits this device's tickets: status by hand,
/// title, cancel/retry, archive and delete all land in the ledger here. The
/// Bot's own settings stay out of its reach, and an agent may not reach
/// another device's ledger by naming it.
#[tokio::test]
async fn a_peer_edits_tickets_but_not_the_bot_and_an_agent_cannot_forward() {
    let dir = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    for args in [
        &["init", "-b", "main"][..],
        &["add", "."][..],
        &["commit", "-m", "first"][..],
    ] {
        if args[0] == "add" {
            std::fs::write(repo.path().join("README.md"), "the repo\n").unwrap();
        }
        let status = std::process::Command::new("git")
            .args(args)
            .current_dir(repo.path())
            .env("GIT_AUTHOR_NAME", "Nia")
            .env("GIT_AUTHOR_EMAIL", "nia@example.com")
            .env("GIT_COMMITTER_NAME", "Nia")
            .env("GIT_COMMITTER_EMAIL", "nia@example.com")
            .status()
            .expect("git runs");
        assert!(status.success(), "git {args:?}");
    }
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
                "name": "Repo keeper",
                "soul": "Keeps the relay's tests green.",
                "harness": "mock",
                "policy": { "maxConcurrentTickets": 3 },
                "projects": [{
                    "spaceId": "space-1",
                    "alias": "nia",
                    "baseBranch": "main",
                    "checkout": "worktree",
                }],
            }),
        )
        .await
        .unwrap();
    let bot_id = bot["id"].as_str().unwrap().to_owned();
    let ticket: Value = person
        .call(
            "CreateTicket",
            json!({
                "botId": bot_id,
                "title": "Keep the relay's tests green",
                "request": "Keep the relay's tests green.",
            }),
        )
        .await
        .unwrap();
    let ticket_id = ticket["id"].as_str().expect("a ticket").to_owned();

    let peer_service: Arc<dyn RpcService> = Arc::new(PeerService(core.rpc_service()));
    let as_peer = |method: &'static str, params: Value| {
        let client = memory_client(peer_service.clone());
        async move { client.call(method, params).await }
    };

    let read: Value = as_peer("GetTicket", json!({ "ticketId": ticket_id }))
        .await
        .unwrap();
    assert_eq!(read["ticket"]["id"].as_str(), Some(ticket_id.as_str()));

    let renamed: Value = as_peer(
        "UpdateTicket",
        json!({ "ticketId": ticket_id, "title": "Renamed from the laptop" }),
    )
    .await
    .unwrap();
    assert_eq!(renamed["title"], "Renamed from the laptop", "{renamed}");

    let retried: Value = as_peer("RetryTicket", json!({ "ticketId": ticket_id }))
        .await
        .unwrap();
    assert_eq!(retried["status"], "todo", "{retried}");

    let cancelled: Value = as_peer("CancelTicket", json!({ "ticketId": ticket_id }))
        .await
        .unwrap();
    assert_eq!(cancelled["status"], "cancelled", "{cancelled}");

    let done: Value = as_peer(
        "SetTicketStatus",
        json!({ "ticketId": ticket_id, "status": "done" }),
    )
    .await
    .unwrap();
    assert_eq!(done["status"], "done", "{done}");

    let archived: Value = as_peer("ArchiveTicket", json!({ "ticketId": ticket_id, "archived": true }))
        .await
        .unwrap();
    assert_eq!(archived["archived"], true, "{archived}");

    // (The Bot's settings are still its own device's to change.)
    assert!(
        as_peer("GetBot", json!({ "botId": bot_id })).await.is_err(),
        "a peer read the Bot's settings"
    );
    assert!(
        as_peer("UpdateBot", json!({ "botId": bot_id, "name": "x" }))
            .await
            .is_err(),
        "a peer changed the Bot's settings"
    );

    // (An agent may not route a ticket edit to another device's ledger.)
    let home = bot["homeChatId"].as_str().expect("a main chat").to_owned();
    let agent = memory_client(agent_service(core.rpc_service(), home));
    let forwarded = agent
        .call(
            "UpdateTicket",
            json!({ "ticketId": ticket_id, "title": "x", "targetDeviceId": "dev-other" }),
        )
        .await
        .unwrap_err();
    assert!(
        forwarded.to_string().contains("another device's tickets are the person's to edit from here"),
        "{forwarded}"
    );

    let deleted: Value = as_peer("DeleteTicket", json!({ "ticketId": ticket_id }))
        .await
        .unwrap();
    assert_eq!(deleted["deleted"], true, "{deleted}");
    assert!(
        as_peer("GetTicket", json!({ "ticketId": ticket_id }))
            .await
            .is_err(),
        "the deleted ticket is still there"
    );
}

#[tokio::test]
async fn a_verified_ticket_closes_by_hand_only_with_the_complete_user_words() {
    let dir = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    for args in [
        &["init", "-b", "main"][..],
        &["add", "."][..],
        &["commit", "-m", "first"][..],
    ] {
        if args[0] == "add" {
            std::fs::write(repo.path().join("README.md"), "the repo\n").unwrap();
        }
        let status = std::process::Command::new("git")
            .args(args)
            .current_dir(repo.path())
            .env("GIT_AUTHOR_NAME", "Nia")
            .env("GIT_AUTHOR_EMAIL", "nia@example.com")
            .env("GIT_COMMITTER_NAME", "Nia")
            .env("GIT_COMMITTER_EMAIL", "nia@example.com")
            .status()
            .expect("git runs");
        assert!(status.success(), "git {args:?}");
    }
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
                "name": "Verifier",
                "soul": "Delivers verified pull requests.",
                "harness": "mock",
                "policy": { "maxConcurrentTickets": 3 },
                "projects": [{
                    "spaceId": "space-1",
                    "alias": "nia",
                    "baseBranch": "main",
                    "checkout": "worktree",
                }],
            }),
        )
        .await
        .unwrap();
    let id = bot["id"].as_str().unwrap().to_owned();
    let home = bot["homeChatId"].as_str().expect("a main chat").to_owned();
    let agent = memory_client(agent_service(core.rpc_service(), home.clone()));

    let words = "请把这张工单标为 done";
    let store = core.bot.store();
    let mut bot = store.bot(&id).unwrap().unwrap();
    bot.paused = true;
    store.upsert_bot(&bot).unwrap();
    let _turn = bot_turn::user_turn(&core, &home, words).await;
    let ticket: Value = agent
        .call(
            "CreateTicket",
            json!({
                "botId": id,
                "title": "交付核验 PR",
                "request": words,
                "brief": "交付一个已核验的 PR。",
                "doneMeans": "PR 已通过 CI。",
                "project": "nia",
                "completionPolicy": "verified-pull-request",
            }),
        )
        .await
        .unwrap();
    let ticket_id = ticket["id"].as_str().expect("a ticket").to_owned();
    assert_eq!(ticket["completionPolicy"], "verified-pull-request");

    // Worker 已交付 PR，但旧引擎证据链没记录可核验 PR，工单卡在 waiting。
    let duration = std::time::Duration::from_secs(90);
    bot.paused = false;
    store.upsert_bot(&bot).unwrap();
    let lease = store.claim_ticket(&ticket_id, "fixture", "engine", duration).unwrap().unwrap();
    assert!(store.bind_dispatch_worker(&lease, "settled-worker", Some(&nia_proto::bot::WorktreeRef {
        path: dir.path().join("settled").to_string_lossy().into_owned(),
        branch: "nia/settled".into(),
    }), duration).unwrap());
    store.end_dispatch(&lease.attempt_key, nia_bot::DISPATCH_FINISHED).unwrap();
    bot.paused = true;
    store.upsert_bot(&bot).unwrap();
    let running = store.ticket(&ticket_id).unwrap().unwrap();
    let reported = store
        .record_resident_worker_result(
            &running,
            &nia_proto::bot::TicketResult {
                summary: "worker 交付了 PR".into(),
                pull_request: Some("https://github.com/acme/nia/pull/12".into()),
                ci_passed: true,
                ..Default::default()
            },
        )
        .unwrap();
    assert!(store.record_verified_wait(&reported, "引擎未记录可核验 PR，等人确认", true).unwrap());

    for method in ["CancelTicket", "RetryTicket"] {
        let rpc = core.rpc_service();
        let reply = with_caller(
            Caller::Agent { chat: Some(home.clone()) },
            rpc.handle(method, json!({ "ticketId": ticket_id })),
        ).await;
        let error = reply.err().expect("the engine must reject an agent using an owner command");
        assert!(error.to_string().contains("只能由用户操作"), "{error}");
    }

    // 片段原话不足以人工收口。
    let error = agent
        .call(
            "UpdateTicket",
            json!({ "ticketId": ticket_id, "status": "done", "request": "标为 done" }),
        )
        .await
        .unwrap_err();
    assert!(error.to_string().contains("完整原话"), "{error}");
    assert_eq!(
        store.ticket(&ticket_id).unwrap().unwrap().status,
        nia_proto::bot::TicketStatus::Waiting
    );

    // 本轮完整用户原话授权后，引擎把工单置为 done，沿用现有 PR 证据并标记为人工确认。
    let done: Value = agent
        .call(
            "UpdateTicket",
            json!({
                "ticketId": ticket_id,
                "status": "done",
                "request": words,
                "result": { "summary": "用户确认人工完成" }
            }),
        )
        .await
        .unwrap();
    assert_eq!(done["status"], "done", "{done}");
    assert_eq!(done["result"]["manualConfirmation"], true, "{done}");
    assert_eq!(done["result"]["userInstruction"], words, "{done}");
    assert_eq!(done["result"]["ciPassed"], false, "{done}");
    assert_eq!(done["result"]["merged"], false, "{done}");
    let details: Value = person.call("GetTicket", json!({ "ticketId": ticket_id })).await.unwrap();
    assert_eq!(details["view"]["outcome"]["kind"], "manually-accepted");
    assert_ne!(details["view"]["outcome"]["evidence"]["freshness"], "fresh");
    assert_eq!(
        done["result"]["pullRequest"],
        "https://github.com/acme/nia/pull/12",
        "{done}"
    );
    let closed = store.ticket(&ticket_id).unwrap().unwrap();
    assert_eq!(closed.status, nia_proto::bot::TicketStatus::Done);
    assert!(closed.closed_at.is_some());
}

#[tokio::test]
async fn a_verified_ticket_closes_by_hand_when_the_person_marks_it_done() {
    let dir = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    for args in [
        &["init", "-b", "main"][..],
        &["add", "."][..],
        &["commit", "-m", "first"][..],
    ] {
        if args[0] == "add" {
            std::fs::write(repo.path().join("README.md"), "the repo\n").unwrap();
        }
        let status = std::process::Command::new("git")
            .args(args)
            .current_dir(repo.path())
            .env("GIT_AUTHOR_NAME", "Nia")
            .env("GIT_AUTHOR_EMAIL", "nia@example.com")
            .env("GIT_COMMITTER_NAME", "Nia")
            .env("GIT_COMMITTER_EMAIL", "nia@example.com")
            .status()
            .expect("git runs");
        assert!(status.success(), "git {args:?}");
    }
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
                "name": "Verifier",
                "soul": "Delivers verified pull requests.",
                "harness": "mock",
                "policy": { "maxConcurrentTickets": 3 },
                "projects": [{
                    "spaceId": "space-1",
                    "alias": "nia",
                    "baseBranch": "main",
                    "checkout": "worktree",
                }],
            }),
        )
        .await
        .unwrap();
    let id = bot["id"].as_str().unwrap().to_owned();
    let home = bot["homeChatId"].as_str().expect("a main chat").to_owned();
    let agent = memory_client(agent_service(core.rpc_service(), home));
    let store = core.bot.store();
    let mut bot = store.bot(&id).unwrap().unwrap();
    bot.paused = true;
    store.upsert_bot(&bot).unwrap();

    // 没有 PR 证据的核验型工单不能被人工确认完成。
    let bare: Value = person
        .call(
            "CreateTicket",
            json!({
                "botId": id,
                "title": "没有 PR",
                "request": "交付核验 PR",
                "brief": "还没有交付。",
                "doneMeans": "PR 已通过 CI。",
                "project": "nia",
                "completionPolicy": "verified-pull-request",
            }),
        )
        .await
        .unwrap();
    let bare_id = bare["id"].as_str().expect("a ticket").to_owned();
    let refused = person
        .call(
            "SetTicketStatus",
            json!({ "ticketId": bare_id, "status": "done" }),
        )
        .await
        .unwrap_err();
    assert!(refused.to_string().contains("PR"), "{refused}");

    let ticket: Value = person
        .call(
            "CreateTicket",
            json!({
                "botId": id,
                "title": "交付核验 PR",
                "request": "交付一个已核验的 PR。",
                "brief": "交付一个已核验的 PR。",
                "doneMeans": "PR 已通过 CI。",
                "project": "nia",
                "completionPolicy": "verified-pull-request",
            }),
        )
        .await
        .unwrap();
    let ticket_id = ticket["id"].as_str().expect("a ticket").to_owned();

    // 旧引擎证据链丢了可核验 PR，工单卡在 waiting，但有 worker 留下的 PR。
    let duration = std::time::Duration::from_secs(90);
    bot.paused = false;
    store.upsert_bot(&bot).unwrap();
    let lease = store.claim_ticket(&ticket_id, "fixture", "engine", duration).unwrap().unwrap();
    assert!(store.bind_dispatch_worker(&lease, "settled-worker", Some(&nia_proto::bot::WorktreeRef {
        path: dir.path().join("settled").to_string_lossy().into_owned(),
        branch: "nia/settled".into(),
    }), duration).unwrap());
    store.end_dispatch(&lease.attempt_key, nia_bot::DISPATCH_FINISHED).unwrap();
    bot.paused = true;
    store.upsert_bot(&bot).unwrap();
    let running = store.ticket(&ticket_id).unwrap().unwrap();
    let reported = store
        .record_resident_worker_result(
            &running,
            &nia_proto::bot::TicketResult {
                summary: "worker 交付了 PR".into(),
                pull_request: Some("https://github.com/acme/nia/pull/12".into()),
                ci_passed: true,
                ..Default::default()
            },
        )
        .unwrap();
    assert!(store.record_verified_wait(&reported, "引擎未记录可核验 PR，等人确认", true).unwrap());

    // 改回 todo 和 Bot 自己改状态都不允许。
    let error = person
        .call("SetTicketStatus", json!({ "ticketId": ticket_id, "status": "todo" }))
        .await
        .unwrap_err();
    assert!(error.to_string().contains("手动确认完成或取消"), "{error}");
    let error = agent
        .call("SetTicketStatus", json!({ "ticketId": ticket_id, "status": "done" }))
        .await
        .unwrap_err();
    assert!(error.to_string().contains("only a person"), "{error}");

    // 用户手动切到 done：沿用现有 PR 证据，标记人工确认，不当作 CI 通过或已合并。
    let done: Value = person
        .call("SetTicketStatus", json!({ "ticketId": ticket_id, "status": "done" }))
        .await
        .unwrap();
    assert_eq!(done["status"], "done", "{done}");
    assert_eq!(done["result"]["manualConfirmation"], true, "{done}");
    assert_eq!(done["result"]["ciPassed"], false, "{done}");
    assert_eq!(done["result"]["merged"], false, "{done}");
    assert_eq!(done["result"]["userInstruction"], "用户手动确认完成", "{done}");
    assert_eq!(done["result"]["pullRequest"], "https://github.com/acme/nia/pull/12", "{done}");
    let closed = store.ticket(&ticket_id).unwrap().unwrap();
    assert_eq!(closed.status, nia_proto::bot::TicketStatus::Done);
    assert!(closed.closed_at.is_some());

    // 已经 done 再点一次是幂等的，不会报错。
    let again: Value = person
        .call("SetTicketStatus", json!({ "ticketId": ticket_id, "status": "done" }))
        .await
        .unwrap();
    assert_eq!(again["status"], "done", "{again}");
}
