//! A Bot through a real engine, with no harness processes: made with a
//! persona, given a main chat whose cwd is its own folder, remembered to,
//! and found again after the engine is rebuilt on the same data dir (the
//! `docs/plans/2026-12-09-phase1-bot-core.md` §0.3 script, the parts that
//! don't need a repository or an agent).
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

#[tokio::test]
async fn a_bot_is_made_kept_and_found_again() {
    let dir = tempfile::tempdir().unwrap();
    let core = open(dir.path());
    let rpc = memory_client(core.rpc_service());

    let bot: Value = rpc
        .call(
            "CreateBot",
            json!({
                "name": "Repo keeper",
                "soul": "Keeps the relay's tests green.",
                "harness": "mock",
                "policy": { "maxConcurrentTickets": 3 },
            }),
        )
        .await
        .unwrap();
    let id = bot["id"].as_str().unwrap().to_owned();
    let folder = bot["folder"].as_str().unwrap().to_owned();
    assert!(id.starts_with("bot_"), "{bot}");
    assert!(!folder.is_empty(), "{bot}");
    // Its main chat, whose cwd is the Bot's own folder.
    let home = bot["homeChatId"].as_str().expect("a main chat").to_owned();

    // Its folder: the persona as it was written, an empty memory, a home.
    // The folder sits under the profile's store root, wherever that is.
    let root = EngineProfile::local(dir.path())
        .unwrap()
        .store_root()
        .join("bots")
        .join(&folder);
    let soul = std::fs::read_to_string(root.join("SOUL.md")).unwrap();
    assert!(soul.contains("Keeps the relay's tests green."), "{soul}");
    assert!(root.join("MEMORY.md").is_file());
    assert!(root.join("home").is_dir());

    // The chat the desktop would open is the Bot's, in that folder.
    let main = core
        .workspace
        .chat(&home)
        .unwrap()
        .unwrap_or_else(|| panic!("no main chat {home}"));
    assert_eq!(
        main.cwd.as_deref().unwrap_or_default(),
        root.to_string_lossy(),
        "{main:?}"
    );

    // A ticket with no project bound says so instead of guessing.
    let refused = rpc
        .call("CreateTicket", json!({ "botId": id, "title": "x" }))
        .await;
    assert!(refused.is_err(), "{refused:?}");

    // Editing the persona writes the file; the next turn reads it.
    rpc.call(
        "UpdateBot",
        json!({ "botId": id, "soul": "# Repo keeper\nWorks in worktrees." }),
    )
    .await
    .unwrap();
    let fetched: Value = rpc.call("GetBot", json!({ "botId": id })).await.unwrap();
    assert!(
        fetched["soulText"]
            .as_str()
            .unwrap_or_default()
            .contains("Works in worktrees."),
        "{fetched}"
    );

    // What it's told to remember is in `MEMORY.md` and comes back.
    rpc.call(
        "BotMemoryRemember",
        json!({ "botId": id, "text": "relay 的测试用 node --test" }),
    )
    .await
    .unwrap();
    let recalled: Value = rpc
        .call(
            "BotMemoryRecall",
            json!({ "botId": id, "query": "relay" }),
        )
        .await
        .unwrap();
    assert!(
        recalled["lines"]
            .as_array()
            .unwrap()
            .iter()
            .any(|l| l.as_str().unwrap_or_default().contains("node --test")),
        "{recalled}"
    );

    // Built again on the same dir: the Bot, its persona and its memory stay.
    drop(rpc);
    drop(core);
    let core = open(dir.path());
    let rpc = memory_client(core.rpc_service());
    let bots: Value = rpc.call("ListBots", json!({})).await.unwrap();
    let listed = bots.as_array().cloned().unwrap_or_default();
    let kept = listed
        .iter()
        .find(|b| b["id"].as_str() == Some(id.as_str()))
        .unwrap_or_else(|| panic!("the Bot {id} is gone: {bots}"));
    assert_eq!(kept["folder"].as_str(), Some(folder.as_str()));
    assert_eq!(kept["name"].as_str(), Some("Repo keeper"));
    let fetched: Value = rpc.call("GetBot", json!({ "botId": id })).await.unwrap();
    assert!(fetched["soulText"]
        .as_str()
        .unwrap_or_default()
        .contains("Works in worktrees."));
}
