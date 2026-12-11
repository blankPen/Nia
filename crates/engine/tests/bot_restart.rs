//! Restart the engine on the same profile: the Bot, its memory and its
//! persona are still there.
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
async fn the_bot_its_memory_and_its_soul_survive_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let (bot_id, home) = {
        let core = open(dir.path());
        let person = memory_client(core.rpc_service());
        let bot: Value = person
            .call(
                "CreateBot",
                json!({
                    "name": "Repo keeper",
                    "soul": "Old soul: mind the relay.",
                    "harness": "mock",
                }),
            )
            .await
            .unwrap();
        let bot_id = bot["id"].as_str().unwrap().to_owned();
        let home = bot["homeChatId"].as_str().unwrap().to_owned();
        person
            .call(
                "BotMemoryRemember",
                json!({ "botId": bot_id, "text": "relay 的 pin 被拒过一次" }),
            )
            .await
            .unwrap();
        person
            .call(
                "UpdateBot",
                json!({ "botId": bot_id, "soul": "New soul: keep the relay green." }),
            )
            .await
            .unwrap();
        // The engine stops here.
        drop(person);
        drop(core);
        (bot_id, home)
    };

    // A new engine on the same profile root.
    let core = open(dir.path());
    let person = memory_client(core.rpc_service());
    let bots: Value = person.call("ListBots", json!({})).await.unwrap();
    let bots = bots.as_array().expect("a list of bots").clone();
    assert_eq!(bots.len(), 1, "{bots:?}");
    assert_eq!(bots[0]["id"].as_str(), Some(bot_id.as_str()));
    let folder = bots[0]["folder"].as_str().expect("a folder").to_owned();

    // Its memory is still on disk.
    let files = nia_bot::BotFiles::new(
        EngineProfile::local(dir.path())
            .unwrap()
            .store_root()
            .join("bots")
            .join(&folder),
    );
    let memory = files.read_memory().unwrap();
    assert!(
        memory.iter().any(|line| line.text.contains("pin 被拒过一次")),
        "{memory:?}"
    );

    // And the main chat runs with the soul as it is now — the old one is
    // gone, the new one is there.
    let persona = core.sessions.bot_persona(&home).expect("a persona");
    assert!(persona.contains("keep the relay green"), "{persona}");
    assert!(persona.contains("pin 被拒过一次"), "{persona}");
    assert!(!persona.contains("Old soul"), "{persona}");

    // The list the app subscribes to is not empty either: a fresh
    // subscriber sees the Bot right away.
    let listed = core.bot.watch_bots().borrow().clone();
    assert_eq!(listed.len(), 1, "{listed:?}");
    assert_eq!(listed[0].id, bot_id);
}
