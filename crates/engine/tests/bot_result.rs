//! A ticket's result, through the RPC the app and the Bot's agent speak:
//! `done` is refused without one, accepted with one, bound to the ticket's
//! completion policy, and still there after the engine is rebuilt.
#![cfg(unix)]

use std::sync::Arc;

use nia_engine::{default_registry, EngineCore, EngineProfile, HarnessId};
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

/// A Bot with one project, paused so no worker starts on its tickets.
async fn paused_bot(rpc: &nia_rpc::RpcClient) -> String {
    let bot: Value = rpc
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
    rpc.call("UpdateBot", json!({ "botId": bot_id, "paused": true }))
        .await
        .unwrap();
    bot_id
}

fn open_repo_space(core: &EngineCore, repo: &std::path::Path) {
    core.workspace
        .create_space(
            "space-1",
            &core.device_id,
            repo.to_string_lossy().as_ref(),
            Some("repo".into()),
            true,
        )
        .unwrap();
}

#[tokio::test]
async fn done_through_rpc_needs_a_result_and_keeps_it_across_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    git(repo.path(), &["init", "-b", "main"]);
    std::fs::write(repo.path().join("README.md"), "the repo\n").unwrap();
    git(repo.path(), &["add", "."]);
    git(repo.path(), &["commit", "-m", "first"]);

    let core = open(dir.path());
    open_repo_space(&core, repo.path());
    let rpc = memory_client(core.rpc_service());
    let bot_id = paused_bot(&rpc).await;

    let ticket: Value = rpc
        .call(
            "CreateTicket",
            json!({
                "botId": bot_id,
                "title": "Keep the tests green",
                "brief": "The suite fails on a lost row.",
                "doneMeans": "The suite passes.",
                "request": "keep the suite green",
            }),
        )
        .await
        .unwrap();
    let ticket_id = ticket["id"].as_str().unwrap().to_owned();
    assert_eq!(ticket["status"], "todo");
    assert!(ticket.get("result").is_none(), "{ticket}");

    // Put it in the worker's hands without a worker (the Bot is paused).
    // Running is derived state, so the RPC refuses to set it by hand; seed
    // it through the ledger instead.
    let running = core
        .bot
        .store()
        .set_ticket_status(
            &ticket_id,
            nia_proto::bot::TicketStatus::Running,
            None,
            "owner",
        )
        .unwrap();
    assert_eq!(running.status, nia_proto::bot::TicketStatus::Running);

    // No result: done is refused, and the ticket does not move.
    let refused = rpc
        .call(
            "UpdateTicket",
            json!({ "ticketId": ticket_id, "status": "done" }),
        )
        .await;
    let error = refused.expect_err("done without a result must be refused");
    assert!(error.to_string().contains("needs a result"), "{error}");
    // The derived view has no worker session to follow, so it projects as
    // queued; the ledger row itself was not moved by the refused call.
    let stored = core.bot.store().ticket(&ticket_id).unwrap().unwrap();
    assert_eq!(stored.status, nia_proto::bot::TicketStatus::Running);

    // With a result: done lands, with the result on the ticket.
    let done: Value = rpc
        .call(
            "UpdateTicket",
            json!({
                "ticketId": ticket_id,
                "status": "done",
                "result": {
                    "summary": "改好了，测试通过",
                    "changedFiles": ["crates/bot/src/store.rs"],
                    "branch": "nia/NIA-1-one",
                    "commands": ["cargo test -p nia-bot"],
                    "checks": ["cargo test -p nia-bot: passed"],
                    "commit": "abc123def",
                },
            }),
        )
        .await
        .unwrap();
    assert_eq!(done["status"], "done", "{done}");
    assert_eq!(done["result"]["summary"], "改好了，测试通过");
    assert_eq!(done["result"]["changedFiles"][0], "crates/bot/src/store.rs");
    assert_eq!(done["result"]["checks"][0], "cargo test -p nia-bot: passed");

    // A rebuilt engine reads the same result off the ledger.
    drop(rpc);
    drop(core);
    let core = open(dir.path());
    let rpc = memory_client(core.rpc_service());
    let fetched: Value = rpc
        .call("GetTicket", json!({ "ticketId": ticket_id }))
        .await
        .unwrap();
    assert_eq!(fetched["ticket"]["status"], "done", "{fetched}");
    assert_eq!(
        fetched["ticket"]["result"]["summary"],
        "改好了，测试通过"
    );
    assert_eq!(
        fetched["ticket"]["result"]["commit"],
        "abc123def"
    );
}

#[tokio::test]
async fn the_completion_policy_travels_through_rpc() {
    let dir = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    git(repo.path(), &["init", "-b", "main"]);
    std::fs::write(repo.path().join("README.md"), "the repo\n").unwrap();
    git(repo.path(), &["add", "."]);
    git(repo.path(), &["commit", "-m", "first"]);

    let core = open(dir.path());
    open_repo_space(&core, repo.path());
    let rpc = memory_client(core.rpc_service());
    let bot_id = paused_bot(&rpc).await;

    let unknown = rpc
        .call(
            "CreateTicket",
            json!({
                "botId": bot_id,
                "title": "x",
                "request": "please",
                "completionPolicy": "rubber-stamp",
            }),
        )
        .await;
    let error = unknown.expect_err("an unknown policy is refused");
    assert!(error.to_string().contains("unknown completion policy"), "{error}");

    // CommandPass: a result with no check cannot close the ticket.
    let ticket: Value = rpc
        .call(
            "CreateTicket",
            json!({
                "botId": bot_id,
                "title": "Needs a check",
                "request": "please",
                "completionPolicy": "command-pass",
            }),
        )
        .await
        .unwrap();
    let ticket_id = ticket["id"].as_str().unwrap().to_owned();
    assert_eq!(ticket["completionPolicy"], "command-pass", "{ticket}");
    core.bot
        .store()
        .set_ticket_status(
            &ticket_id,
            nia_proto::bot::TicketStatus::Running,
            None,
            "owner",
        )
        .unwrap();
    let refused = rpc
        .call(
            "UpdateTicket",
            json!({
                "ticketId": ticket_id,
                "status": "done",
                "result": { "summary": "做完了" },
            }),
        )
        .await;
    let error = refused.expect_err("no check: refused");
    assert!(error.to_string().contains("passing check"), "{error}");
    let done: Value = rpc
        .call(
            "UpdateTicket",
            json!({
                "ticketId": ticket_id,
                "status": "done",
                "result": {
                    "summary": "做完了",
                    "checks": ["cargo test -p nia-bot: passed"],
                },
            }),
        )
        .await
        .unwrap();
    assert_eq!(done["status"], "done", "{done}");

    // HumanReview: the Bot closing its own ticket is refused; a person's is not.
    let ticket: Value = rpc
        .call(
            "CreateTicket",
            json!({
                "botId": bot_id,
                "title": "Needs a person",
                "request": "please",
                "completionPolicy": "human-review",
            }),
        )
        .await
        .unwrap();
    let ticket_id = ticket["id"].as_str().unwrap().to_owned();
    core.bot
        .store()
        .set_ticket_status(
            &ticket_id,
            nia_proto::bot::TicketStatus::Running,
            None,
            "owner",
        )
        .unwrap();
    let refused = rpc
        .call(
            "UpdateTicket",
            json!({
                "ticketId": ticket_id,
                "status": "done",
                "result": { "summary": "做完了" },
            }),
        )
        .await;
    let error = refused.expect_err("human review: the bot may not close it");
    assert!(error.to_string().contains("person"), "{error}");

    // The worker's result is recorded, and the person closes it.
    core.bot
        .store()
        .record_result(
            &ticket_id,
            &nia_proto::bot::TicketResult {
                summary: "做完了".into(),
                ..Default::default()
            },
            "worker",
        )
        .unwrap();
    let closed = core
        .bot
        .store()
        .complete_ticket(
            &ticket_id,
            &nia_proto::bot::TicketResult {
                summary: "做完了".into(),
                ..Default::default()
            },
            "owner",
        )
        .unwrap();
    assert_eq!(closed.status, nia_proto::bot::TicketStatus::Done);
    assert_eq!(
        closed.result.as_ref().map(|result| result.summary.as_str()),
        Some("做完了")
    );
}

#[tokio::test]
async fn a_person_moves_a_ticket_by_hand_through_rpc_and_it_persists() {
    let dir = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    git(repo.path(), &["init", "-b", "main"]);
    std::fs::write(repo.path().join("README.md"), "the repo\n").unwrap();
    git(repo.path(), &["add", "."]);
    git(repo.path(), &["commit", "-m", "first"]);

    let core = open(dir.path());
    open_repo_space(&core, repo.path());
    let rpc = memory_client(core.rpc_service());
    let bot_id = paused_bot(&rpc).await;

    let ticket: Value = rpc
        .call(
            "CreateTicket",
            json!({
                "botId": bot_id,
                "title": "Waiting on a decision",
                "brief": "A question the person answers by hand.",
                "request": "please",
                "completionPolicy": "command-pass",
            }),
        )
        .await
        .unwrap();
    let ticket_id = ticket["id"].as_str().unwrap().to_owned();
    for status in ["running", "waiting"] {
        let error = rpc.call("UpdateTicket", json!({ "ticketId": ticket_id, "status": status }))
            .await.unwrap_err();
        assert!(error.to_string().contains("工单投影"), "{error}");
    }
    let store = core.bot.store();
    let queued = store.ticket(&ticket_id).unwrap().unwrap();
    let running = store.set_current_ticket_status(&queued, nia_bot::TicketStatus::Running, None, "worker")
        .unwrap();
    store.set_current_ticket_status(&running, nia_bot::TicketStatus::Waiting, Some(nia_proto::bot::Need {
        kind: nia_proto::bot::NeedKind::Input,
        note: "which one?".into(),
        question: Some("A or B?".into()),
        ..Default::default()
    }), "worker").unwrap();

    // A person cancels a waiting ticket by hand.
    let cancelled: Value = rpc
        .call(
            "SetTicketStatus",
            json!({ "ticketId": ticket_id, "status": "cancelled" }),
        )
        .await
        .unwrap();
    assert_eq!(cancelled["status"], "cancelled", "{cancelled}");
    assert!(cancelled.get("need").is_none(), "{cancelled}");
    assert!(cancelled["closedAt"].is_string(), "{cancelled}");
    let fetched: Value = rpc
        .call("GetTicket", json!({ "ticketId": ticket_id }))
        .await
        .unwrap();
    let last = fetched["events"].as_array().unwrap().last().cloned().unwrap();
    assert_eq!(last["actor"], "owner", "{last}");
    assert_eq!(last["data"]["from"], "waiting", "{last}");
    assert_eq!(last["data"]["to"], "cancelled", "{last}");
    assert_eq!(last["data"]["manual"], true, "{last}");

    // Reopening to todo clears the close; done by hand carries a result even
    // under a policy that would refuse the Bot without a passing check.
    let reopened: Value = rpc
        .call(
            "SetTicketStatus",
            json!({ "ticketId": ticket_id, "status": "todo" }),
        )
        .await
        .unwrap();
    assert_eq!(reopened["status"], "todo", "{reopened}");
    assert!(reopened.get("closedAt").is_none(), "{reopened}");
    let done: Value = rpc
        .call(
            "SetTicketStatus",
            json!({ "ticketId": ticket_id, "status": "done" }),
        )
        .await
        .unwrap();
    assert_eq!(done["status"], "done", "{done}");
    assert!(
        !done["result"]["summary"].as_str().unwrap_or_default().trim().is_empty(),
        "{done}"
    );
    assert!(done["closedAt"].is_string(), "{done}");

    // Running and waiting belong to a worker; an unknown word is refused.
    for bad in ["running", "waiting", "nonsense"] {
        let refused = rpc
            .call(
                "SetTicketStatus",
                json!({ "ticketId": ticket_id, "status": bad }),
            )
            .await;
        assert!(refused.is_err(), "{bad}: {refused:?}");
    }
    // A missing ticket is said so.
    let missing = rpc
        .call(
            "SetTicketStatus",
            json!({ "ticketId": "NIA-404", "status": "done" }),
        )
        .await;
    assert!(missing.is_err(), "{missing:?}");

    // The move is in the ledger after a restart.
    drop(rpc);
    drop(core);
    let core = open(dir.path());
    let rpc = memory_client(core.rpc_service());
    let fetched: Value = rpc
        .call("GetTicket", json!({ "ticketId": ticket_id }))
        .await
        .unwrap();
    assert_eq!(fetched["ticket"]["status"], "done", "{fetched}");
    assert!(fetched["ticket"]["closedAt"].is_string(), "{fetched}");
}
