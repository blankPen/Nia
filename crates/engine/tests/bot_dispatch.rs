//! A ticket, from the Bot's own agent to a worker session in its own
//! worktree: the engine's half of the §0.3 script, without a screen.
#![cfg(unix)]

#[path = "support/bot_turn.rs"]
mod bot_turn;

use std::sync::Arc;
use std::time::Duration;

use nia_engine::{default_registry, EngineCore, EngineProfile, HarnessId};
use nia_rpc::{agent_service, memory_client};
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

/// The ticket's state, until it is one of `wanted` (or the wait runs out).
async fn status_of(
    rpc: &nia_rpc::RpcClient,
    store: &nia_bot::BotStore,
    ticket_id: &str,
    wanted: &[&str],
) -> Value {
    let mut last = Value::Null;
    for _ in 0..240 {
        let reply: Value = rpc
            .call("GetTicket", json!({ "ticketId": ticket_id }))
            .await
            .unwrap();
        let ticket = reply["ticket"].clone();
        let status = ticket["status"].as_str().unwrap_or_default().to_owned();
        if status != last["status"].as_str().unwrap_or_default() {
            println!("the ticket is {status}: {ticket}");
            last = ticket.clone();
        }
        if wanted.contains(&status.as_str()) {
            return ticket;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    let events = store.events(ticket_id).unwrap_or_default();
    panic!("the ticket never came to {wanted:?}; it is at {last}; its events: {events:?}");
}

#[tokio::test]
async fn a_ticket_gets_a_worker_in_its_own_worktree() {
    let dir = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    git(repo.path(), &["init", "-b", "main"]);
    std::fs::write(repo.path().join("README.md"), "the repo\n").unwrap();
    git(repo.path(), &["add", "."]);
    git(repo.path(), &["commit", "-m", "first"]);

    let core = open(dir.path());
    // The worktrees are the test's own, not the person's.
    let worktrees = dir.path().join("worktrees");
    core.repos
        .set_worktree_settings(nia_proto::WorktreeSettings {
            use_custom_directory: true,
            custom_directory: Some(worktrees.to_string_lossy().to_string()),
        })
        .await
        .unwrap();
    // The project: a space on this device.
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
                "model": "quick",
                "policy": { "maxConcurrentTickets": 3, "runtime": {
                    "reasoning": "low",
                    "worker": {"harness": "mock", "model": "deep", "reasoning": "high"}
                } },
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
    let home = bot["homeChatId"].as_str().expect("a main chat").to_owned();

    let config = || core.workspace.chat(&home).unwrap().unwrap().config.unwrap();
    assert_eq!(config().model.as_deref(), Some("quick"));
    assert_eq!(config().reasoning, Some(nia_proto::ReasoningLevel::Low));
    let mut in_chat = config();
    in_chat.access = nia_proto::AccessMode::Supervised;
    core.workspace.set_chat_config(&home, &in_chat).unwrap();
    // Simulate an old client editing a Bot without knowing about worker settings.
    let saved: Value = person
        .call(
            "UpdateBot",
            json!({
                "botId": bot_id, "model": "quick-v2", "policy": { "maxConcurrentTickets": 2 }
            }),
        )
        .await
        .unwrap();
    assert_eq!(saved["policy"]["runtime"]["worker"]["model"], "deep");
    assert_eq!(config().model.as_deref(), Some("quick-v2"));
    assert_eq!(config().access, nia_proto::AccessMode::Supervised);

    // (The Bot's own agent opens the ticket.)
    let agent = memory_client(agent_service(core.rpc_service(), home.clone()));
    let words = "Keep the tests green. Do not publish.";
    let turn = bot_turn::user_turn(&core, &home, words).await;
    assert!(turn.wire.contains("repo / space-1"));
    let ticket: Value = agent
        .call(
            "CreateTicket",
            json!({
                "botId": bot_id,
                "title": "Keep the tests green",
                "request": "Keep the tests green",
                "branchSlug": "force-green-suite",
                "brief": "The test suite fails on a lost row.",
                "doneMeans": "The suite passes.",
            }),
        )
        .await
        .unwrap();
    drop(turn);
    let ticket_id = ticket["id"].as_str().expect("a ticket").to_owned();

    // It goes to work: a worker session, in a worktree of its own. The ticket
    // is marked running when the dispatch claims it, a moment before the
    // worker session exists, so wait for the session to show up.
    let mut ticket = status_of(&person, core.bot.store(), &ticket_id, &["running", "done"]).await;
    for _ in 0..120 {
        if ticket["workerChatId"].is_string() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        let reply: Value = person
            .call("GetTicket", json!({ "ticketId": ticket_id }))
            .await
            .unwrap();
        ticket = reply["ticket"].clone();
    }
    let worker = ticket["workerChatId"]
        .as_str()
        .expect("a worker session")
        .to_owned();
    let path = ticket["worktree"]["path"].as_str().expect("a worktree").to_owned();
    let branch = ticket["worktree"]["branch"].as_str().expect("a branch").to_owned();
    assert!(
        path.starts_with(worktrees.to_string_lossy().as_ref()),
        "the worktree is not the test's: {path}"
    );
    assert!(branch.starts_with("nia/NIA-"), "{branch}");
    // The Bot's own semantic slug (not a slug of the title) names the branch.
    assert_eq!(branch, "nia/NIA-1-force-green-suite", "{branch}");
    // The worker works in that worktree, nowhere else.
    let chat = core
        .workspace
        .chat(&worker)
        .unwrap()
        .unwrap_or_else(|| panic!("no worker chat {worker}"));
    let worker_config = chat.config.as_ref().unwrap();
    assert_eq!(worker_config.model.as_deref(), Some("deep"));
    assert_eq!(
        worker_config.reasoning,
        Some(nia_proto::ReasoningLevel::High)
    );
    assert_eq!(chat.cwd.as_deref(), Some(path.as_str()), "{chat:?}");
    // The worker got the dispatch packet: it says what to do, where, and
    // what counts as done — without the Bot's persona in it.
    let packet = core
        .doc_host
        .open(&worker)
        .unwrap()
        .doc()
        .read_entries_shared()
        .unwrap()
        .iter()
        .filter_map(|entry| entry.parts.iter().find_map(|part| match part {
            nia_doc::parts::MessagePart::Text { text, .. } => Some(text.clone()),
            _ => None,
        }))
        .find(|text| text.contains("Issue："))
        .expect("the dispatch packet");
    assert!(packet.contains("Keep the tests green"), "{packet}");
    assert!(packet.contains("The suite passes."), "{packet}");
    assert!(packet.contains(&path), "{packet}");
    assert!(packet.starts_with("Issue：NIA-1 · Keep the tests green\n"), "{packet}");
    assert!(packet.contains("目标："), "{packet}");
    assert!(packet.contains("worker.md` 的工作流程完成下述任务"), "{packet}");
    assert!(packet.contains("nia/NIA-1-force-green-suite"), "{packet}");
    assert!(packet.contains("[原话优先]"), "{packet}");
    assert!(
        packet.contains(words) && !packet.contains("<bot_board"),
        "{packet}"
    );

    // It ends: the worker finishes, the ticket is done.
    let ticket = status_of(&person, core.bot.store(), &ticket_id, &["done"]).await;
    assert_eq!(ticket["status"].as_str(), Some("done"), "{ticket}");

    // (And the Bot's main chat heard about it.)
    let entries = core
        .doc_host
        .open(&home)
        .unwrap()
        .doc()
        .read_entries_shared()
        .unwrap();
    let said = entries.iter().any(|entry| {
        entry.parts.iter().any(|part| match part {
            nia_doc::parts::MessagePart::Text { text, .. } => text.contains("NIA-"),
            _ => false,
        })
    });
    assert!(said, "the main chat heard nothing about the ticket");
}
