//! A Bot's tools, as the Bot's own agent reaches them: the Bot's main chat
//! may use them, another chat's agent may not, and the tools that are the
//! person's (the desktop's) are not for an agent at all.
#![cfg(unix)]

use std::sync::Arc;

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

    // (The Bot's own agent, speaking for that chat.)
    let agent = memory_client(agent_service(core.rpc_service(), home.clone()));

    // Its tools answer: its own Bot, its own tickets.
    let fetched: Value = agent.call("GetBot", json!({ "botId": id })).await.unwrap();
    assert_eq!(fetched["id"].as_str(), Some(id.as_str()), "{fetched}");
    let ticket: Value = agent
        .call(
            "CreateTicket",
            json!({
                "botId": id,
                "title": "Keep the relay's tests green",
                "brief": "The relay's test suite fails on a lost row.",
                "doneMeans": "node --test passes.",
            }),
        )
        .await
        .unwrap();
    let ticket_id = ticket["id"].as_str().expect("a ticket").to_owned();
    let listed: Value = agent.call("ListTickets", json!({})).await.unwrap();
    let tickets = listed.as_array().cloned().unwrap_or_default();
    assert!(
        tickets
            .iter()
            .any(|t| t["id"].as_str() == Some(ticket_id.as_str())),
        "{listed}"
    );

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
